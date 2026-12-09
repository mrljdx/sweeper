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
        "Claude 后台任务输出" => "Claude background task output",
        "Gemini 工具输出" => "Gemini tool output",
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
