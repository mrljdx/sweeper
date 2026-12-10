//! Positive evidence for a product is independent of whether any of its output is stale.
use super::*;
use crate::model::{AgentEvidence, DetectedAgent};
use std::ffi::OsStr;

struct Product {
    tool: AiToolKind,
    cli: &'static str,
    apps: &'static [&'static str],
    profiles: &'static [&'static str],
    homes: &'static [&'static str],
}

const PRODUCTS: &[Product] = &[
    Product {
        tool: AiToolKind::Codex,
        cli: "codex",
        apps: &["Codex.app"],
        profiles: &["Codex", "com.openai.codex"],
        homes: &[],
    },
    Product {
        tool: AiToolKind::Claude,
        cli: "claude",
        apps: &["Claude.app"],
        profiles: &["Claude", "Claude-3p", "com.anthropic.claudefordesktop"],
        homes: &[],
    },
    Product {
        tool: AiToolKind::Gemini,
        cli: "gemini",
        apps: &["Gemini.app"],
        profiles: &["com.google.GeminiMacOS"],
        homes: &[],
    },
    Product {
        tool: AiToolKind::Cursor,
        cli: "cursor",
        apps: &["Cursor.app"],
        profiles: &["Cursor"],
        homes: &[".cursor"],
    },
    Product {
        tool: AiToolKind::Windsurf,
        cli: "windsurf",
        apps: &["Windsurf.app"],
        profiles: &["Windsurf"],
        homes: &[".windsurf", ".codeium/windsurf"],
    },
    Product {
        tool: AiToolKind::Antigravity,
        cli: "antigravity",
        apps: &["Antigravity.app", "Antigravity IDE.app"],
        profiles: &["Antigravity", "Antigravity IDE"],
        homes: &[
            ".antigravity",
            ".gemini/antigravity",
            ".gemini/antigravity-ide",
            ".gemini/antigravity-cli",
        ],
    },
];

pub(in crate::scanner) struct Locations {
    pub home: PathBuf,
    pub codex: PathBuf,
    pub claude: PathBuf,
    pub app_dirs: Vec<PathBuf>,
    pub bin_dirs: Vec<PathBuf>,
    pub profiles: PathBuf,
    pub caches: PathBuf,
}

impl Locations {
    pub(super) fn local() -> Option<Self> {
        let home = dirs::home_dir()?;
        let tool_home = |key, fallback| {
            env::var_os(key)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute() && !home.starts_with(p) && !is_system_temp_root(p))
                .unwrap_or_else(|| home.join(fallback))
        };
        let mut bin_dirs: Vec<_> = env::var_os("PATH")
            .map(|p| env::split_paths(&p).filter(|p| p.is_absolute()).collect())
            .unwrap_or_default();
        bin_dirs.extend([home.join(".local/bin"), home.join(".cargo/bin")]);
        #[cfg(unix)]
        bin_dirs.extend([
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ]);
        let app_dirs = if cfg!(target_os = "macos") {
            vec![PathBuf::from("/Applications"), home.join("Applications")]
        } else {
            Vec::new()
        };
        Some(Self {
            codex: tool_home("CODEX_HOME", ".codex"),
            claude: tool_home("CLAUDE_CONFIG_DIR", ".claude"),
            profiles: dirs::config_dir()?,
            caches: dirs::cache_dir()?,
            home,
            app_dirs,
            bin_dirs,
        })
    }
}

fn executable(path: &Path) -> bool {
    // A symlinked launcher may identify an installation. It is never a candidate.
    fs::metadata(path).is_ok_and(|m| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            m.is_file() && m.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        {
            m.is_file()
        }
    })
}

pub(in crate::scanner) fn app_sources(
    loc: &Locations,
    progress: &ScanProgress,
) -> (Vec<DetectedAgent>, Vec<Candidate>) {
    let mut detected = Vec::new();
    let mut files = Vec::new();
    for spec in PRODUCTS {
        if progress.cancelled() {
            break;
        }
        let mut evidence = Vec::new();
        let mut record = |path: PathBuf, kind| {
            if !evidence.iter().any(|e: &AgentEvidence| e.path == path) {
                evidence.push(AgentEvidence { path, kind });
            }
        };
        for dir in &loc.app_dirs {
            for name in spec.apps {
                let path = dir.join(name);
                if plain_dir(&path)
                    && fs::symlink_metadata(path.join("Contents/Info.plist"))
                        .is_ok_and(|m| m.is_file())
                {
                    record(path, "应用程序");
                }
            }
        }
        let launchers = if cfg!(windows) {
            vec![format!("{}.exe", spec.cli), format!("{}.cmd", spec.cli)]
        } else {
            vec![spec.cli.to_string()]
        };
        if let Some(cli) = loc
            .bin_dirs
            .iter()
            .flat_map(|dir| launchers.iter().map(move |name| dir.join(name)))
            .find(|p| executable(p))
        {
            record(cli, "命令行工具");
        }
        let mut homes: Vec<_> = spec.homes.iter().map(|p| loc.home.join(p)).collect();
        match spec.tool {
            AiToolKind::Codex => homes.push(loc.codex.clone()),
            AiToolKind::Claude => homes.push(loc.claude.clone()),
            AiToolKind::Gemini => {
                // Antigravity also uses ~/.gemini. Its folder alone doesn't prove Gemini CLI use.
                let gemini = loc.home.join(".gemini");
                if [
                    "tmp",
                    "tasks",
                    "settings.json",
                    "google_accounts.json",
                    "projects.json",
                    "oauth_creds.json",
                ]
                .iter()
                .any(|p| fs::symlink_metadata(gemini.join(p)).is_ok_and(|m| !m.is_symlink()))
                {
                    homes.push(gemini);
                }
            }
            _ => {}
        }
        for home in homes {
            if plain_dir(&home) && own_item(&home) {
                record(home, "本地数据");
            }
        }
        for name in spec.profiles {
            let path = loc.profiles.join(name);
            if plain_dir(&path) && own_item(&path) {
                record(path.clone(), "应用数据");
                files.extend(profile_caches(&path, spec.tool, progress));
            }
            let cache = loc.caches.join(name);
            if plain_dir(&cache) && own_item(&cache) {
                record(cache, "应用缓存");
            }
        }
        if !evidence.is_empty() {
            detected.push(DetectedAgent {
                tool: spec.tool,
                evidence,
            });
        }
    }
    (detected, files)
}

const BLOCK_CACHES: &[&str] = &[
    "GPUCache",
    "ShaderCache",
    "GrShaderCache",
    "DawnGraphiteCache",
    "DawnWebGPUCache",
];
const GPU_REASON: &str = "图形着色器缓存 · 可重新编译";
const HTTP_REASON: &str = "网络资源缓存 · 可重新下载";
const CODE_REASON: &str = "脚本编译缓存 · 可重新生成";

fn profile_busy(profile: &Path) -> bool {
    [
        "SingletonLock",
        "SingletonCookie",
        "SingletonSocket",
        "lockfile",
    ]
    .iter()
    .any(|marker| {
        !fs::symlink_metadata(profile.join(marker))
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
    })
}

pub fn active_agent_cache(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(OsStr::to_str) else {
        return false;
    };
    let Some(parent) = path.parent() else {
        return false;
    };
    let profile = if BLOCK_CACHES.contains(&name) {
        Some(parent)
    } else if (name == "Cache_Data" && parent.ends_with("Cache"))
        || (matches!(name, "js" | "wasm") && parent.ends_with("Code Cache"))
    {
        parent.parent()
    } else {
        None
    };
    profile.is_some_and(|profile| {
        PRODUCTS
            .iter()
            .any(|product| product.profiles.iter().any(|name| profile.ends_with(name)))
            && profile_busy(profile)
    })
}

fn profile_caches(profile: &Path, tool: AiToolKind, progress: &ScanProgress) -> Vec<Candidate> {
    if profile_busy(profile) {
        return Vec::new();
    }
    [
        ("Cache/Cache_Data", HTTP_REASON),
        ("Code Cache/js", CODE_REASON),
        ("Code Cache/wasm", CODE_REASON),
    ]
    .into_iter()
    .chain(BLOCK_CACHES.iter().map(|name| (*name, GPU_REASON)))
    .filter_map(|(rel, reason)| {
        let path = profile.join(rel);
        recognized_store(&path, progress).then_some(Candidate {
            path,
            source: Source::Ai(tool, reason),
        })
    })
    .collect()
}

fn hex(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_hexdigit())
}

// A Chromium cache is a unit with an index and data streams. Do not move a
// single stream, include unrelated files, or traverse arbitrary profile trees.
fn recognized_store(path: &Path, progress: &ScanProgress) -> bool {
    if !plain_dir(path) || !own_item(path) {
        return false;
    }
    let Ok(dir_meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !dir_meta.modified().is_ok_and(|t| days_since(t) >= 1) {
        return false;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return false;
    };
    let mut indexed = false;
    let mut data = false;
    for result in entries {
        if progress.cancelled() {
            return false;
        }
        let Ok(entry) = result else { return false };
        let Ok(kind) = entry.file_type() else {
            return false;
        };
        let p = entry.path();
        if !own_item(&p) {
            return false;
        }
        let raw = entry.file_name();
        let Some(n) = raw.to_str() else { return false };
        if kind.is_dir() && n == "index-dir" {
            let Ok(mut index) = fs::read_dir(&p) else {
                return false;
            };
            let mut found = false;
            if !index.all(|f| {
                f.is_ok_and(|f| {
                    let ok = f.file_name() == "the-real-index"
                        && f.file_type().is_ok_and(|t| t.is_file())
                        && own_item(&f.path());
                    found |= ok;
                    ok
                })
            }) || !found
            {
                return false;
            }
            indexed = true;
        } else if kind.is_file() && n == "index" {
            indexed = true;
        } else if kind.is_file()
            && (matches!(n, "data_0" | "data_1" | "data_2" | "data_3")
                || n.strip_prefix("f_")
                    .is_some_and(|id| id.len() == 6 && hex(id))
                || n.rsplit_once('_').is_some_and(|(id, stream)| {
                    id.len() == 16 && hex(id) && matches!(stream, "0" | "1" | "s")
                }))
        {
            data = true;
        } else {
            return false;
        }
    }
    indexed && data
}
