use super::*;
use std::env;
use std::path::Component;

// Keep the OS spelling as well as its canonical path. On macOS /tmp and
// /var/folders are aliases, but a symlink supplied inside a temp directory
// must never authorize a different folder.
fn temp_roots() -> Vec<(PathBuf, PathBuf)> {
    let mut aliases = vec![env::temp_dir()];
    #[cfg(unix)]
    aliases.push(PathBuf::from("/tmp"));
    #[cfg(target_os = "macos")]
    if let Some(root) = darwin_user_temp_dir() {
        aliases.push(root);
    }
    let home = dirs::home_dir().and_then(|p| p.canonicalize().ok());
    aliases
        .into_iter()
        .filter_map(|alias| {
            if !alias.is_absolute() {
                return None;
            }
            let root = alias.canonicalize().ok()?;
            (root.parent().is_some() && Some(&root) != home.as_ref() && root.is_dir())
                .then_some((alias, root))
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn darwin_user_temp_dir() -> Option<PathBuf> {
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStrExt;
    let mut buffer = [0u8; libc::PATH_MAX as usize];
    // SAFETY: confstr receives a writable buffer of the specified length.
    let len = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_TEMP_DIR,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
        )
    };
    let path = CStr::from_bytes_with_nul(buffer.get(..len)?).ok()?;
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(path.to_bytes())))
}

fn known_root<'a>(path: &Path, roots: &'a [(PathBuf, PathBuf)]) -> Option<&'a Path> {
    roots
        .iter()
        .find(|(alias, root)| path == alias || path == root)
        .map(|(_, root)| root.as_path())
}

pub(super) fn is_system_temp_root(path: &Path) -> bool {
    known_root(path, &temp_roots()).is_some()
}

pub fn validate_scratch_dir(path: &Path) -> Result<PathBuf, String> {
    validate_scratch_in(path, &temp_roots())
}

pub(super) fn validate_scratch_in(
    path: &Path,
    roots: &[(PathBuf, PathBuf)],
) -> Result<PathBuf, String> {
    let invalid = "请选择系统临时目录，或其中专用于任务输出的子文件夹";
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(invalid.into());
    }
    if let Some(root) = known_root(path, roots) {
        fs::read_dir(root)
            .map_err(|e| format!("无法读取系统临时目录 {}（{e}）", root.display()))?;
        return Ok(root.to_owned());
    }
    for (alias, root) in roots {
        let Ok(rel) = path
            .strip_prefix(alias)
            .or_else(|_| path.strip_prefix(root))
        else {
            continue;
        };
        let mut target = root.clone();
        for part in rel.components() {
            target.push(part);
            let meta = fs::symlink_metadata(&target)
                .map_err(|e| format!("无法打开任务目录 {}（{e}）", target.display()))?;
            if meta.is_symlink() {
                return Err("请选择实际的任务文件夹，路径中不能包含符号链接".into());
            }
            if !meta.is_dir() {
                return Err("所选路径必须是一个文件夹".into());
            }
            if !plain_dir(&target) || !own_item(&target) {
                return Err("任务子目录必须可访问并属于当前用户".into());
            }
            if !scratch_only_dir(&target)? {
                return Err("该位置包含项目或版本库，请选择单独存放任务输出的临时目录".into());
            }
        }
        return Ok(target);
    }
    Err(invalid.into())
}

fn scratch_only_dir(dir: &Path) -> Result<bool, String> {
    let entries =
        fs::read_dir(dir).map_err(|e| format!("无法读取任务目录 {}（{e}）", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("无法检查任务目录 {}（{e}）", dir.display()))?;
        let name = entry.file_name();
        let n = name.to_string_lossy();
        if matches!(
            n.as_ref(),
            ".git"
                | ".hg"
                | ".svn"
                | "Cargo.toml"
                | "package.json"
                | "pom.xml"
                | "settings.gradle"
                | "settings.gradle.kts"
                | "build.gradle"
                | "build.gradle.kts"
                | "Package.swift"
                | "Podfile"
                | "pyproject.toml"
                | "setup.py"
                | "requirements.txt"
                | "CMakeLists.txt"
                | "project.godot"
                | ".env"
                | "credentials.json"
                | "auth.json"
        ) || n.ends_with(".xcodeproj")
            || n.ends_with(".xcworkspace")
        {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(unix)]
fn own_item(path: &Path) -> bool {
    // SAFETY: geteuid takes no arguments and has no memory preconditions.
    let uid = unsafe { libc::geteuid() };
    fs::symlink_metadata(path).is_ok_and(|m| m.uid() == uid && !m.is_symlink())
}
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

#[cfg(not(unix))]
fn own_item(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| !m.is_symlink())
}

fn tool(name: &str) -> Option<AiToolKind> {
    Some(match name {
        "codex" => AiToolKind::Codex,
        "claude" => AiToolKind::Claude,
        "gemini" => AiToolKind::Gemini,
        "antigravity" => AiToolKind::Antigravity,
        "cursor" => AiToolKind::Cursor,
        "windsurf" => AiToolKind::Windsurf,
        _ => return None,
    })
}

fn output_file(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let stem = n.split('.').next().unwrap_or_default();
    !n.starts_with('.')
        && ![
            "credential",
            "password",
            "secret",
            "token",
            "auth",
            "backup",
            "history",
            "session",
        ]
        .iter()
        .any(|part| stem.contains(part))
        && n.rsplit_once('.').is_some_and(|(_, ext)| {
            matches!(
                ext,
                "sh" | "zsh"
                    | "bash"
                    | "py"
                    | "js"
                    | "mjs"
                    | "cjs"
                    | "ts"
                    | "ps1"
                    | "swift"
                    | "log"
                    | "out"
                    | "output"
                    | "txt"
                    | "json"
                    | "png"
                    | "jpg"
                    | "jpeg"
                    | "tmp"
            )
        })
}

fn named_task(name: &str, is_dir: bool) -> Option<AiToolKind> {
    let name = name.to_ascii_lowercase();
    let name = name.strip_prefix('.').unwrap_or(&name);
    let (prefix, rest) = name.split_once('-')?;
    let purpose = rest.split(['-', '_', '.']).next()?;
    if !matches!(
        purpose,
        "tmp" | "temp" | "verify" | "validation" | "probe" | "smoke" | "qa" | "scratch"
    ) {
        return None;
    }
    (is_dir || output_file(name))
        .then(|| tool(prefix))
        .flatten()
}

pub(super) fn workspace_source(name: &str, is_dir: bool) -> Option<Source> {
    // Ordinary project scripts may be checked-in tools, even when their name mentions an agent.
    is_dir
        .then(|| named_task(name, true))
        .flatten()
        .map(|tool| Source::Ai(tool, "项目内任务目录 · 名称匹配"))
}

pub(super) fn direct_outputs(
    dir: &Path,
    source: Source,
    progress: &ScanProgress,
) -> Vec<Candidate> {
    if !plain_dir(dir) || !own_item(dir) || !scratch_only_dir(dir).unwrap_or(false) {
        return Vec::new();
    }
    files_in(dir, source, output_file, progress)
}

fn files_in(
    dir: &Path,
    source: Source,
    matches: impl Fn(&str) -> bool,
    progress: &ScanProgress,
) -> Vec<Candidate> {
    if !plain_dir(dir) || !own_item(dir) {
        return Vec::new();
    }
    progress
        .entries(dir)
        .into_iter()
        .filter_map(|e| {
            let path = e.path();
            if !e.file_type().is_ok_and(|t| t.is_file())
                || !own_item(&path)
                || !matches(&e.file_name().to_string_lossy())
                || !fs::symlink_metadata(&path)
                    .and_then(|m| m.modified())
                    .is_ok_and(|t| days_since(t) >= 1)
            {
                return None;
            }
            Some(Candidate { path, source })
        })
        .collect()
}

fn folders_in(dir: &Path, progress: &ScanProgress) -> Vec<PathBuf> {
    if !plain_dir(dir) {
        return Vec::new();
    }
    progress
        .entries(dir)
        .into_iter()
        .filter_map(|entry| {
            let path = entry.path();
            (entry.file_type().is_ok_and(|t| t.is_dir()) && own_item(&path)).then_some(path)
        })
        .collect()
}

pub(super) fn discover(scratch: Option<&Path>, progress: &ScanProgress) -> Vec<Candidate> {
    let mut result = temp_candidates(scratch, &temp_roots(), progress);
    if let Some(home) = dirs::home_dir() {
        let codex_home = env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".codex"));
        let claude_home = env::var_os("CLAUDE_CONFIG_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".claude"));
        result.extend(home_temps(&home, &codex_home, &claude_home, progress));
    }
    result
}

// Shared roots always use Agent-specific names and known output locations. Only
// a dedicated, validated child opts in to reviewing files with arbitrary names.
pub(super) fn temp_candidates(
    scratch: Option<&Path>,
    roots: &[(PathBuf, PathBuf)],
    progress: &ScanProgress,
) -> Vec<Candidate> {
    let mut result = Vec::new();
    if let Some(dir) = scratch
        && known_root(dir, roots).is_none()
        && roots.iter().any(|(_, root)| dir.starts_with(root))
    {
        result.extend(direct_outputs(
            dir,
            Source::Ai(AiToolKind::OtherAi, "指定任务目录"),
            progress,
        ));
    }
    let mut seen = HashSet::new();
    for (_, root) in roots {
        if seen.insert(root) {
            result.extend(system_temps(root, progress));
        }
    }
    result
}

pub(super) fn home_temps(
    home: &Path,
    codex_home: &Path,
    claude_home: &Path,
    progress: &ScanProgress,
) -> Vec<Candidate> {
    let mut result = Vec::new();
    let codex_tmp = codex_home.join("tmp");
    // A malformed CODEX_HOME must never turn the shared system temp root into
    // a trusted Codex namespace.
    if codex_home.parent().is_some()
        && !codex_tmp
            .canonicalize()
            .is_ok_and(|p| is_system_temp_root(&p))
    {
        result.extend(direct_outputs(
            &codex_tmp,
            Source::Ai(AiToolKind::Codex, "Codex 任务临时文件"),
            progress,
        ));
        // arg0[-platform] holds live helper executables. Recursing through all of
        // CODEX_HOME/tmp would also capture those process-lifetime helpers.
        for dir in folders_in(&codex_tmp, progress) {
            if dir
                .file_name()
                .is_some_and(|n| !n.to_string_lossy().starts_with("arg0"))
            {
                result.extend(direct_outputs(
                    &dir,
                    Source::Ai(AiToolKind::Codex, "Codex 任务临时文件"),
                    progress,
                ));
            }
        }
    }

    for project in folders_in(&home.join(".gemini/tmp"), progress) {
        let outputs = project.join("tool-outputs");
        let source = Source::Ai(AiToolKind::Gemini, "Gemini 工具输出");
        let txt = |name: &str| name.ends_with(".txt");
        result.extend(files_in(&outputs, source, txt, progress));
        for dir in folders_in(&outputs, progress) {
            if dir
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("session-"))
            {
                result.extend(files_in(&dir, source, txt, progress));
            }
        }
    }

    result.extend(files_in(
        &claude_home.join("debug"),
        Source::Ai(AiToolKind::Claude, "Claude 调试日志"),
        |n| n.ends_with(".txt") || n.ends_with(".log"),
        progress,
    ));
    for (sub, kind, category) in [
        (
            ".antigravity/tmp",
            AiToolKind::Antigravity,
            "Antigravity 临时输出",
        ),
        (
            "Library/Caches/com.openai.codex/fsCachedData",
            AiToolKind::Codex,
            "Codex 网络缓存",
        ),
    ] {
        let dir = home.join(sub);
        let source = Source::Ai(kind, category);
        if kind == AiToolKind::Codex {
            result.extend(files_in(&dir, source, |_| true, progress));
        } else {
            result.extend(direct_outputs(&dir, source, progress));
        }
    }
    result
}

pub(super) fn system_temps(root: &Path, progress: &ScanProgress) -> Vec<Candidate> {
    let mut result = Vec::new();
    for e in progress.entries(root) {
        let Ok(ft) = e.file_type() else { continue };
        let name = e.file_name();
        let n = name.to_string_lossy();
        if ft.is_symlink() || (!ft.is_file() && !ft.is_dir()) {
            continue;
        }
        let path = e.path();
        if let Some(agent) = named_task(&n, ft.is_dir()) {
            if !own_item(&path) {
                continue;
            }
            let source = Source::Ai(agent, "系统临时任务 · 名称匹配");
            if ft.is_dir() {
                result.extend(direct_outputs(&path, source, progress));
            } else {
                result.push(Candidate { path, source });
            }
        } else if ft.is_dir()
            && (n == "claude"
                || n.strip_prefix("claude-")
                    .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())))
            && own_item(&path)
        {
            for project in folders_in(&path, progress) {
                result.extend(files_in(
                    &project.join("tasks"),
                    Source::Ai(AiToolKind::Claude, "Claude 后台任务输出"),
                    |n| n.ends_with(".output"),
                    progress,
                ));
            }
        }
    }
    result
}
