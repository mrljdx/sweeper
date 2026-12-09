use super::*;
use crate::model::ProjectLang;

pub(super) fn discover(
    root: &Path,
    progress: &ScanProgress,
) -> (Vec<ProjectReport>, Vec<Candidate>) {
    let mut reports: Vec<ProjectReport> = Vec::new();
    let mut candidates = Vec::new();
    let mut pending: Vec<(PathBuf, Option<usize>)> = vec![(root.to_owned(), None)];
    let home = dirs::home_dir();
    #[cfg(unix)]
    let root_device = fs::metadata(root)
        .ok()
        .map(|m| std::os::unix::fs::MetadataExt::dev(&m));

    // A user may choose an individual agent worktree as a normal project.
    // Agent state and installed application internals aren't project roots.
    if protected_project_root(root) {
        return (reports, candidates);
    }
    while let Some((dir, parent)) = pending.pop() {
        if progress.cancelled() {
            break;
        }
        if !plain_dir(&dir) {
            continue;
        }
        let entries: Vec<_> = progress
            .entries(&dir)
            .into_iter()
            .filter_map(|entry| {
                let kind = entry.file_type().inspect_err(|_| progress.skipped()).ok()?;
                (!kind.is_symlink() && (kind.is_file() || kind.is_dir())).then(|| {
                    (
                        entry.file_name().to_string_lossy().into_owned(),
                        entry,
                        kind.is_dir(),
                    )
                })
            })
            .collect();
        let names: HashSet<_> = entries
            .iter()
            .filter(|(_, _, is_dir)| !*is_dir)
            .map(|(name, _, _)| name.as_str())
            .collect();
        let has = |n: &str| names.contains(n);
        let has_xcode = entries.iter().any(|(name, _, is_dir)| {
            *is_dir && (name.ends_with(".xcodeproj") || name.ends_with(".xcworkspace"))
        });
        let kotlin_dsl = has("settings.gradle.kts") || has("build.gradle.kts");
        let gradle = kotlin_dsl || has("settings.gradle") || has("build.gradle");
        let kotlin = kotlin_dsl
            || (gradle
                && ["build.gradle", "settings.gradle"].iter().any(|file| {
                    has(file)
                        && read_small_text(&dir.join(file)).is_some_and(|code| {
                            code.contains("org.jetbrains.kotlin")
                                || code.contains("kotlin-android")
                                || code.contains("kotlin-multiplatform")
                        })
                }));
        let maven = has("pom.xml");
        let cargo = has("Cargo.toml");
        let node = has("package.json");
        let swift = has("Package.swift") || has_xcode || has("Podfile");
        let python =
            has("pyproject.toml") || has("requirements.txt") || has("setup.py") || has("setup.cfg");
        let cmake = has("CMakeLists.txt");
        let godot = has("project.godot");
        let lang = if kotlin {
            Some(ProjectLang::KotlinKmp)
        } else if gradle || maven {
            Some(ProjectLang::Java)
        } else if cargo {
            Some(ProjectLang::Rust)
        } else if node {
            Some(ProjectLang::NodeWeb)
        } else if swift {
            Some(ProjectLang::SwiftIos)
        } else if python {
            Some(ProjectLang::Python)
        } else if cmake || godot {
            Some(ProjectLang::Other)
        } else {
            None
        };
        let mut project = parent;
        if let Some(lang) = lang {
            let repository = entries.iter().any(|(name, _, _)| name == ".git");
            if repository || parent.is_none_or(|idx| reports[idx].lang != lang) {
                project = Some(reports.len());
                reports.push(ProjectReport {
                    name: dir
                        .file_name()
                        .unwrap_or(dir.as_os_str())
                        .to_string_lossy()
                        .into_owned(),
                    root_path: dir.clone(),
                    lang,
                    total_bytes: 0,
                    total_files: 0,
                    last_modified: None,
                    days_since_modified: 0,
                    artifacts: Vec::new(),
                });
            }
        }
        progress.files_scanned.fetch_add(
            entries.iter().filter(|(_, _, dir)| !dir).count() as u64,
            Ordering::Relaxed,
        );
        let tracked_scope = project.map(|idx| reports[idx].lang);
        for (name, entry, is_dir) in &entries {
            if progress.cancelled() {
                break;
            }
            let path = entry.path();
            if !is_dir {
                if let Some(idx) = project
                    && let Ok(mt) = entry.metadata().and_then(|m| m.modified())
                {
                    reports[idx].last_modified = reports[idx].last_modified.max(Some(mt));
                }
                continue;
            }
            #[cfg(unix)]
            if !entry
                .metadata()
                .is_ok_and(|m| Some(std::os::unix::fs::MetadataExt::dev(&m)) == root_device)
            {
                continue;
            }
            let artifact = match name.as_str() {
                ".gradle" | ".kotlin" | ".cxx" => gradle && home.as_ref() != Some(&dir),
                "build" => {
                    gradle
                        || (node && explicitly_ignored(&dir, "build"))
                        || (cmake && path.join("CMakeCache.txt").is_file())
                }
                "target" => cargo || maven,
                "node_modules" | ".next" | ".nuxt" | ".turbo" | ".vite" | ".parcel-cache" => node,
                "dist" => node && explicitly_ignored(&dir, "dist"),
                ".build" => has("Package.swift"),
                "Pods" => has("Podfile"),
                "DerivedData" => has_xcode,
                "venv" | ".venv" => path.join("pyvenv.cfg").is_file(),
                "__pycache__" | ".pytest_cache" | ".mypy_cache" | ".ruff_cache" => {
                    tracked_scope == Some(ProjectLang::Python)
                }
                ".godot" => godot,
                n if n.starts_with("cmake-build-") => {
                    cmake && path.join("CMakeCache.txt").is_file()
                }
                _ => false,
            };
            if artifact && let Some(idx) = project {
                // A nested checkout may happen to use a cache-like folder name.
                if [".git", ".hg", ".svn"].iter().all(|marker| {
                    fs::symlink_metadata(path.join(marker))
                        .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
                }) {
                    candidates.push(Candidate {
                        path,
                        source: Source::Project(idx),
                    });
                }
                continue;
            }
            if skip_child(&dir, name, home.as_deref()) {
                continue;
            }
            pending.push((path, project));
        }
    }
    (reports, candidates)
}

fn protected_project_root(root: &Path) -> bool {
    root.ancestors().any(|ancestor| {
        let Some(name) = ancestor.file_name() else {
            return false;
        };
        sensitive_dir(&name.to_string_lossy())
            && !(name == ".codex" && root.starts_with(ancestor.join("worktrees")))
    })
}

fn skip_child(dir: &Path, name: &str, home: Option<&Path>) -> bool {
    skip_discovery(name)
        || (dir.parent().is_none()
            && matches!(
                name,
                "System"
                    | "Library"
                    | "Volumes"
                    | "private"
                    | "dev"
                    | "proc"
                    | "sys"
                    | "usr"
                    | "bin"
                    | "sbin"
                    | "run"
                    | "etc"
            ))
        || (Some(dir) == home && name == "Library")
}

pub(super) fn workspace_agent_files(root: &Path, progress: &ScanProgress) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    if protected_project_root(root)
        || root
            .ancestors()
            .filter_map(|p| p.file_name())
            .any(|n| is_build_folder(&n.to_string_lossy()))
    {
        return candidates;
    }
    let home = dirs::home_dir();
    let global_roots: Vec<_> = home
        .iter()
        .flat_map(|home| GLOBAL_CACHES.iter().map(|(_, _, rel)| home.join(rel)))
        .collect();
    let mut pending = vec![root.to_owned()];
    #[cfg(unix)]
    let root_device = fs::metadata(root)
        .ok()
        .map(|m| std::os::unix::fs::MetadataExt::dev(&m));
    while let Some(folder) = pending.pop() {
        if progress.cancelled() {
            break;
        }
        if global_roots.iter().any(|cache| folder.starts_with(cache)) || !plain_dir(&folder) {
            continue;
        }
        if let Some(source) = folder
            .file_name()
            .and_then(|n| agents::workspace_source(&n.to_string_lossy(), true))
        {
            candidates.extend(agents::direct_outputs(&folder, source, progress));
            continue;
        }
        for entry in progress.entries(&folder) {
            let Some(ft) = entry.file_type().inspect_err(|_| progress.skipped()).ok() else {
                continue;
            };
            if !ft.is_dir() || ft.is_symlink() {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if agents::workspace_source(&name, true).is_none()
                && skip_child(&folder, &name, home.as_deref())
            {
                continue;
            }
            #[cfg(unix)]
            if !entry
                .metadata()
                .is_ok_and(|m| Some(std::os::unix::fs::MetadataExt::dev(&m)) == root_device)
            {
                continue;
            }
            pending.push(entry.path());
        }
    }
    candidates
}

fn is_build_folder(name: &str) -> bool {
    matches!(
        name,
        "Pods"
            | "DerivedData"
            | "target"
            | "build"
            | "dist"
            | "venv"
            | "__pycache__"
            | "node_modules"
            | ".gradle"
            | ".cxx"
            | ".kotlin"
            | ".next"
            | ".nuxt"
            | ".turbo"
            | ".vite"
            | ".parcel-cache"
            | ".build"
            | ".venv"
            | ".pytest_cache"
            | ".mypy_cache"
            | ".ruff_cache"
            | ".godot"
    ) || name.starts_with("cmake-build-")
}

fn sensitive_dir(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".hg"
            | ".svn"
            | ".Trash"
            | ".Trashes"
            | "node_modules"
            | ".codex"
            | ".claude"
            | ".gemini"
            | ".cursor"
            | ".antigravity"
    ) || name.ends_with(".app")
        || name.ends_with(".framework")
        || name.ends_with(".xcarchive")
}

fn skip_discovery(name: &str) -> bool {
    name.starts_with('.')
        || sensitive_dir(name)
        || name.ends_with(".xcodeproj")
        || name.ends_with(".xcworkspace")
        || is_build_folder(name)
}

fn read_small_text(path: &Path) -> Option<String> {
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() < 128 * 1024) {
        return None;
    }
    fs::read_to_string(path).ok()
}

fn explicitly_ignored(dir: &Path, name: &str) -> bool {
    read_small_text(&dir.join(".gitignore")).is_some_and(|text| {
        !text.lines().any(|line| line.starts_with('!'))
            && text
                .lines()
                .any(|line| line.trim().trim_matches('/') == name)
    })
}
