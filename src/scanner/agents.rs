pub(super) mod apps;
use super::*;
use crate::model::DetectedAgent;
pub use apps::active_agent_cache;
use std::env;

// Normalize OS temp aliases so /tmp and /private/tmp refer to one scan root.
fn temp_roots() -> Vec<PathBuf> {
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
                .then_some(root)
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

fn is_system_temp_root(path: &Path) -> bool {
    path.canonicalize().is_ok_and(|p| temp_roots().contains(&p))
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
        ) || n == ".lock"
            || n.ends_with(".lock")
            || n.ends_with(".xcodeproj")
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
    let Some((stem, ext)) = n.rsplit_once('.') else {
        return false;
    };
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
            "cookie",
            "private_key",
            "private-key",
        ]
        .iter()
        .any(|part| stem.contains(part))
        && matches!(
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

pub(super) fn discover(
    progress: &ScanProgress,
    inventory: &mut Vec<DetectedAgent>,
) -> Vec<Candidate> {
    let mut result = Vec::new();
    if let Some(loc) = apps::Locations::local() {
        let (agents, caches) = apps::app_sources(&loc, progress);
        *inventory = agents;
        result.extend(caches);
        result.extend(home_temps(&loc.home, &loc.codex, &loc.claude, progress));
    }
    let tools: Vec<_> = inventory.iter().map(|a| a.tool).collect();
    result.extend(temp_candidates(&temp_roots(), &tools, progress));
    result
}

pub(super) fn temp_candidates(
    roots: &[PathBuf],
    detected: &[AiToolKind],
    progress: &ScanProgress,
) -> Vec<Candidate> {
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for root in roots {
        if seen.insert(root) {
            result.extend(system_temps(root, detected, progress));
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
    if codex_home.parent().is_some() && !is_system_temp_root(&codex_tmp) {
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
        let txt = |name: &str| name.ends_with(".txt") && output_file(name);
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

    result.extend(gemini_tasks(home, progress));

    result.extend(files_in(
        &claude_home.join("debug"),
        Source::Ai(AiToolKind::Claude, "Claude 调试日志"),
        |n| (n.ends_with(".txt") || n.ends_with(".log")) && output_file(n),
        progress,
    ));
    // Each of these directories stores a remote listing. Namespace and hash filename
    // must both match; configuration, credentials and installed plugins live elsewhere.
    for sub in [
        "remote_plugin_catalog",
        "codex_app_directory",
        "codex_apps_tools",
        "bundled_plugin_exclusions",
    ] {
        result.extend(files_in(
            &codex_home.join("cache").join(sub),
            Source::Ai(AiToolKind::Codex, "远程目录缓存 · 可重新获取"),
            |n| {
                n.strip_suffix(".json").is_some_and(|id| {
                    matches!(id.len(), 16 | 40 | 64) && id.bytes().all(|c| c.is_ascii_hexdigit())
                })
            },
            progress,
        ));
    }
    result.extend(direct_outputs(
        &home.join(".antigravity/tmp"),
        Source::Ai(AiToolKind::Antigravity, "Antigravity 临时输出"),
        progress,
    ));
    result.extend(files_in(
        &home.join(".gemini/antigravity/log"),
        Source::Ai(AiToolKind::Antigravity, "已轮转的命令行日志"),
        |n| {
            n.strip_prefix("cli-")
                .and_then(|n| n.strip_suffix(".log"))
                .and_then(|n| n.split_once('_'))
                .is_some_and(|(d, t)| {
                    d.len() == 8
                        && t.len() == 6
                        && d.bytes().chain(t.bytes()).all(|b| b.is_ascii_digit())
                })
        },
        progress,
    ));
    for (sub, tool) in [
        (
            "Library/Caches/com.openai.codex/fsCachedData",
            AiToolKind::Codex,
        ),
        (
            "Library/Caches/com.google.GeminiMacOS/fsCachedData",
            AiToolKind::Gemini,
        ),
    ] {
        result.extend(files_in(
            &home.join(sub),
            Source::Ai(tool, "网络响应缓存 · 可重新下载"),
            |n| {
                n.len() == 36
                    && n.bytes().enumerate().all(|(i, c)| {
                        if matches!(i, 8 | 13 | 18 | 23) {
                            c == b'-'
                        } else {
                            c.is_ascii_hexdigit()
                        }
                    })
            },
            progress,
        ));
    }
    result
}

fn is_gemini_task_id(name: &str) -> bool {
    name.strip_prefix("c_")
        .is_some_and(|hex| hex.len() >= 8 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn dir_has_entries(dir: &Path) -> bool {
    plain_dir(dir)
        && own_item(dir)
        && fs::read_dir(dir)
            .ok()
            .and_then(|mut entries| entries.next())
            .is_some()
}

fn gemini_task_dirs(tasks_root: &Path, progress: &ScanProgress) -> Vec<PathBuf> {
    let mut result = Vec::new();
    for dir in folders_in(tasks_root, progress) {
        let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if is_gemini_task_id(name) {
            result.push(dir);
        } else if name == "users" {
            // New Gemini App multi-user layout: ~/.gemini/tasks/users/<user_id>/c_<id>
            for user_dir in folders_in(&dir, progress) {
                if user_dir
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with('.'))
                {
                    continue;
                }
                for task_dir in folders_in(&user_dir, progress) {
                    if task_dir
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(is_gemini_task_id)
                    {
                        result.push(task_dir);
                    }
                }
            }
        }
    }
    result
}

fn gemini_tasks(home: &Path, progress: &ScanProgress) -> Vec<Candidate> {
    let tasks_root = home.join(".gemini/tasks");
    if !plain_dir(&tasks_root) || !own_item(&tasks_root) {
        return Vec::new();
    }
    gemini_task_dirs(&tasks_root, progress)
        .into_iter()
        .filter_map(|dir| {
            let has_backup = dir_has_entries(&dir.join("backup"));
            let has_workspace = dir_has_entries(&dir.join("workspace"));
            let category = match (has_backup, has_workspace) {
                (true, true) => "Gemini 任务备份与工作区",
                (true, false) => "Gemini 任务文件备份",
                (false, true) => "Gemini 任务工作区",
                (false, false) => return None,
            };
            Some(Candidate {
                path: dir,
                source: Source::AiTask(AiToolKind::Gemini, category),
            })
        })
        .collect()
}

pub(super) fn task_display_name(tool: AiToolKind, path: &Path) -> String {
    match tool {
        AiToolKind::Gemini => gemini_task_label(path),
        _ => path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
    }
}

fn gemini_task_user_namespace(task_dir: &Path) -> Option<String> {
    let user_dir = task_dir.parent()?;
    let users_dir = user_dir.parent()?;
    if users_dir.file_name()?.to_str()? == "users" {
        Some(user_dir.file_name()?.to_string_lossy().into_owned())
    } else {
        None
    }
}

fn gemini_task_label(task_dir: &Path) -> String {
    let task_id = task_dir
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let id_tag = match gemini_task_user_namespace(task_dir) {
        Some(user) => format!("{user}/{task_id}"),
        None => task_id,
    };
    let title = read_planner_title(&task_dir.join("workspace/artifacts/planner/task.md"));
    let targets = collect_backup_targets(&task_dir.join("backup"));
    let target_summary = match targets.len() {
        0 => None,
        1..=3 => Some(targets.join(", ")),
        _ => Some(format!("{}, {}…", targets[0], targets[1])),
    };
    match (target_summary, title) {
        (Some(targets), Some(title)) => format!("{targets} · {title} ({id_tag})"),
        (Some(targets), None) => format!("{targets} ({id_tag})"),
        (None, Some(title)) => format!("{title} ({id_tag})"),
        (None, None) => id_tag,
    }
}

fn read_planner_title(path: &Path) -> Option<String> {
    if !own_item(path) {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 65_536 {
        return None;
    }
    let content = fs::read_to_string(path).ok()?;
    for raw_line in content.lines().take(12) {
        let mut line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        line = line.trim_start_matches('#').trim_start();
        for prefix in ["- [x] ", "- [X] ", "- [ ] ", "- [/] ", "- ", "* "] {
            if let Some(rest) = line.strip_prefix(prefix) {
                line = rest.trim_start();
                break;
            }
        }
        if !line.is_empty() {
            return Some(truncate_chars(line, 40));
        }
    }
    None
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

fn collect_backup_targets(backup_dir: &Path) -> Vec<String> {
    if !plain_dir(backup_dir) || !own_item(backup_dir) {
        return Vec::new();
    }
    let mut targets = Vec::new();
    descend_backup_targets(backup_dir, 0, true, &mut targets);
    targets
}

fn descend_backup_targets(
    dir: &Path,
    depth: usize,
    can_branch: bool,
    out: &mut Vec<String>,
) {
    if depth > 10 || out.len() >= 4 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut subdirs = Vec::new();
    let mut has_files = false;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name == ".DS_Store" {
            continue;
        }
        let path = entry.path();
        if !own_item(&path) {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            subdirs.push(path);
        } else if ft.is_file() {
            has_files = true;
        }
    }
    if has_files || (subdirs.len() > 1 && !can_branch) || (subdirs.len() > 3 && depth > 0) {
        if depth > 0
            && let Some(name) = dir.file_name().and_then(|n| n.to_str())
            && !out.iter().any(|existing| existing == name)
        {
            out.push(name.to_owned());
        }
        return;
    }
    if subdirs.len() == 1 {
        descend_backup_targets(&subdirs[0], depth + 1, can_branch, out);
    } else if subdirs.len() > 1 {
        subdirs.sort();
        for sub in subdirs.into_iter().take(4) {
            descend_backup_targets(&sub, depth + 1, false, out);
        }
    }
}

fn is_random_temp_suffix(s: &str) -> bool {
    if !(6..=10).contains(&s.len()) || !s.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return false;
    }
    let has_lower = s.bytes().any(|b| b.is_ascii_lowercase());
    let has_upper = s.bytes().any(|b| b.is_ascii_uppercase());
    let has_digit = s.bytes().any(|b| b.is_ascii_digit());
    (has_lower as u8 + has_upper as u8 + has_digit as u8) >= 2
}

fn is_codex_project_temp_dir(dir: &Path, name: &str) -> bool {
    if name.starts_with('.') || !name.contains('-') {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    const EXCLUDED_PREFIXES: &[&str] = &[
        "com.apple.",
        "org.",
        "ssh-",
        "tmux-",
        "launch-",
        "powerlog",
        "claude",
        "codex-arg0",
        "codex-daemon",
        "gemini2acp",
        "rust-analyzer",
        "cargo-",
        "npm-",
        "pnpm-",
        "pip-",
        "go-build",
        "v8-compile-cache",
        "fontconfig",
        "sweeper-fixture-",
        "sweeper-directory-detail-",
        "sweeper-review-test-",
    ];
    if EXCLUDED_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return false;
    }

    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    let mut entry_count = 0usize;
    let mut has_marker = false;
    for entry in entries.take(64) {
        let Ok(entry) = entry else { continue };
        entry_count += 1;
        let Ok(ft) = entry.file_type() else {
            return false;
        };
        if !ft.is_file() && !ft.is_dir() && !ft.is_symlink() {
            return false;
        }
        let fname = entry.file_name();
        let f = fname.to_string_lossy();
        if f == ".lock" || f.ends_with(".lock") {
            return false;
        }
        if matches!(
            f.as_ref(),
            ".git"
                | "Cargo.toml"
                | "package.json"
                | "pyproject.toml"
                | "Package.swift"
                | "go.mod"
                | "CMakeLists.txt"
                | "project.godot"
                | "AGENTS.md"
                | "CLAUDE.md"
                | ".agents"
                | "settings.gradle"
                | "settings.gradle.kts"
                | "build.gradle"
                | "build.gradle.kts"
                | "pom.xml"
                | "Makefile"
                | "target"
                | "build"
                | "dist"
                | "DerivedData"
                | "node_modules"
                | "out"
        ) || f.ends_with(".app")
            || f.ends_with(".dSYM")
            || f.ends_with(".xcresult")
            || f.ends_with(".dmg")
            || f.ends_with(".zip")
            || f.ends_with(".log")
            || f.ends_with(".png")
            || f.ends_with(".ipa")
            || f.ends_with(".apk")
        {
            has_marker = true;
        }
    }
    if entry_count == 0 {
        return false;
    }

    let has_dot_mktemp = name
        .rsplit_once('.')
        .is_some_and(|(stem, suffix)| stem.contains('-') && is_random_temp_suffix(suffix));
    if has_dot_mktemp {
        #[cfg(unix)]
        let private_mode = fs::symlink_metadata(dir).is_ok_and(|m| (m.mode() & 0o777) == 0o700);
        #[cfg(not(unix))]
        let private_mode = false;
        if has_marker || private_mode {
            return true;
        }
    }

    let has_dash_mktemp = name
        .rsplit_once('-')
        .is_some_and(|(stem, suffix)| !stem.is_empty() && is_random_temp_suffix(suffix));
    if has_dash_mktemp && has_marker {
        return true;
    }

    if !has_marker {
        return false;
    }
    let mut segments = lower.split('-');
    let _first = segments.next();
    segments.any(|seg| {
        matches!(
            seg,
            "check"
                | "qa"
                | "smoke"
                | "verify"
                | "validation"
                | "probe"
                | "release"
                | "isolated"
                | "final"
                | "commit"
                | "staged"
                | "rebase"
                | "showcase"
                | "devices"
                | "ios"
                | "macos"
                | "android"
                | "build"
                | "dist"
                | "tmp"
                | "temp"
                | "scratch"
                | "worktree"
                | "wt"
                | "test"
                | "tests"
                | "proof"
                | "preview"
                | "demo"
                | "bench"
                | "icon"
                | "ui"
                | "layout"
                | "plan"
        ) || seg
            .strip_prefix("wave")
            .is_some_and(|rest| rest.bytes().next().is_some_and(|b| b.is_ascii_digit()))
    })
}

pub(super) fn system_temps(
    root: &Path,
    detected: &[AiToolKind],
    progress: &ScanProgress,
) -> Vec<Candidate> {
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
            if !detected.contains(&agent) || !own_item(&path) {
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
        } else if ft.is_dir()
            && detected.contains(&AiToolKind::Codex)
            && own_item(&path)
            && is_codex_project_temp_dir(&path, &n)
        {
            result.push(Candidate {
                path,
                source: Source::AiTmpDir(AiToolKind::Codex, "Codex 临时项目目录 (/tmp)"),
            });
        }
    }
    result
}

pub fn english_agent_reason(reason: &str) -> &str {
    match reason {
        crate::model::AgentEvidence::TASK_OUTPUT => "Task output",
        "应用程序" => "Desktop application",
        "命令行工具" => "CLI executable",
        "本地数据" => "Local agent data",
        "应用数据" => "Application data",
        "应用缓存" => "Application cache",
        "系统临时任务 · 名称匹配" => "System temporary task · name match",
        "Codex 任务临时文件" => "Codex temporary task output",
        "Codex 临时项目目录 (/tmp)" => "Codex temporary project dir (/tmp)",
        "Claude 后台任务输出" => "Claude background task output",
        "Gemini 工具输出" => "Gemini tool output",
        "Gemini 任务备份与工作区" => "Gemini task backup & workspace",
        "Gemini 任务文件备份" => "Gemini task file backup",
        "Gemini 任务工作区" => "Gemini task workspace",
        "Claude 调试日志" => "Claude debug log",
        "Antigravity 临时输出" => "Antigravity temporary output",
        "图形着色器缓存 · 可重新编译" => "GPU shader cache · recompilable",
        "网络资源缓存 · 可重新下载" => "HTTP resource cache · downloadable",
        "网络响应缓存 · 可重新下载" => "HTTP response cache · downloadable",
        "脚本编译缓存 · 可重新生成" => "Compiled script cache · regenerable",
        "远程目录缓存 · 可重新获取" => "Remote catalog cache · downloadable",
        "已轮转的命令行日志" => "Rotated CLI log",
        other => other,
    }
}
