mod agents;
mod projects;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Instant, SystemTime};

use rayon::prelude::*;

use crate::cleaner::PathStamp;
use crate::model::{
    AiTempEntry, AiToolKind, ArtifactEntry, GlobalCacheEntry, ProjectReport, ScanSnapshot,
};

pub use crate::model::ScanCategory;
use crate::model::ScanMetrics;
use agents::is_system_temp_root;
pub use agents::validate_scratch_dir;

#[derive(Clone, Default)]
pub struct ScanOptions {
    pub include_ai: bool,
    pub include_global: bool,
    pub scratch_dir: Option<PathBuf>,
}

#[derive(Default)]
pub struct ScanProgress {
    pub files_scanned: AtomicU64,
    pub bytes_found: AtomicU64,
    pub cancelled: AtomicBool,
    skipped: AtomicU64,
}

impl ScanProgress {
    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    fn skipped(&self) {
        self.skipped.fetch_add(1, Ordering::Relaxed);
    }

    // Optional roots may be absent when an agent or toolchain isn't installed.
    fn entries(&self, dir: &Path) -> Vec<fs::DirEntry> {
        if self.cancelled() {
            return Vec::new();
        }
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(err) => {
                if err.kind() != io::ErrorKind::NotFound {
                    self.skipped();
                }
                return Vec::new();
            }
        };
        entries
            .take_while(|_| !self.cancelled())
            .filter_map(|entry| entry.inspect_err(|_| self.skipped()).ok())
            .collect()
    }
}

#[derive(Clone, Copy)]
enum Source {
    Project(usize),
    Ai(AiToolKind, &'static str),
    Global(&'static str, &'static str),
}

struct Candidate {
    path: PathBuf,
    source: Source,
}

pub fn scan_all(
    root: &Path,
    options: ScanOptions,
    progress: Arc<ScanProgress>,
) -> Result<ScanSnapshot, String> {
    let scratch = options
        .scratch_dir
        .as_deref()
        .filter(|_| options.include_ai)
        .map(validate_scratch_dir)
        .transpose()?;
    let mut combined = ScanSnapshot::default();
    for category in ScanCategory::ALL {
        if (category == ScanCategory::Ai && !options.include_ai)
            || (category == ScanCategory::Global && !options.include_global)
        {
            continue;
        }
        let fresh = scan_category(
            category,
            Some(root),
            scratch.as_deref(),
            Arc::clone(&progress),
        )?;
        combined.replace_category(category, fresh);
    }
    Ok(combined)
}

pub fn scan_category(
    category: ScanCategory,
    workspace: Option<&Path>,
    scratch_dir: Option<&Path>,
    progress: Arc<ScanProgress>,
) -> Result<ScanSnapshot, String> {
    scan_one(
        category,
        workspace,
        scratch_dir,
        progress,
        |kind, scratch, progress| match kind {
            ScanCategory::Ai => agents::discover(scratch, progress),
            ScanCategory::Global => global_candidates(),
            ScanCategory::Projects => unreachable!("project discovery uses the chosen folder"),
        },
    )
}

fn scan_one(
    category: ScanCategory,
    workspace: Option<&Path>,
    scratch_dir: Option<&Path>,
    progress: Arc<ScanProgress>,
    discover_external: impl FnOnce(ScanCategory, Option<&Path>, &ScanProgress) -> Vec<Candidate>,
) -> Result<ScanSnapshot, String> {
    if progress.cancelled() {
        return Err("扫描已取消".into());
    }
    let started = Instant::now();
    let initial_files = progress.files_scanned.load(Ordering::Relaxed);
    let initial_skipped = progress.skipped.load(Ordering::Relaxed);
    let root = workspace
        .filter(|_| category != ScanCategory::Global)
        .map(|path| {
            let root = path
                .canonicalize()
                .map_err(|e| format!("无法打开所选文件夹 {}（{e}）", path.display()))?;
            fs::read_dir(&root)
                .map_err(|e| format!("无法读取所选文件夹 {}（{e}）", root.display()))?;
            Ok::<_, String>(root)
        })
        .transpose()?;
    let scratch = scratch_dir
        .filter(|_| category == ScanCategory::Ai)
        .map(validate_scratch_dir)
        .transpose()?;
    let (mut projects, mut candidates) = match category {
        ScanCategory::Projects => {
            projects::discover(root.as_deref().ok_or("请选择项目文件夹")?, &progress)
        }
        ScanCategory::Ai => {
            let mut files = discover_external(category, scratch.as_deref(), &progress);
            if let Some(root) = root.as_deref().filter(|p| !is_system_temp_root(p)) {
                files.extend(projects::workspace_agent_files(root, &progress));
            }
            (Vec::new(), files)
        }
        ScanCategory::Global => (Vec::new(), discover_external(category, None, &progress)),
    };

    // A real path can occur under multiple enabled scopes (e.g. a workspace inside /tmp).
    // Keep only disjoint candidates, and never enqueue the chosen folder or an ancestor.
    candidates.sort_by(|a, b| a.path.cmp(&b.path));
    let mut retained = HashSet::new();
    candidates.retain(|c| {
        if root.as_ref().is_some_and(|p| p.starts_with(&c.path))
            || scratch.as_ref().is_some_and(|p| p.starts_with(&c.path))
            || c.path
                .ancestors()
                .any(|ancestor| retained.contains(ancestor))
        {
            return false;
        }
        retained.insert(c.path.clone())
    });
    let measurements: Vec<_> = candidates
        .into_par_iter()
        .filter_map(|c| {
            if progress.cancelled() {
                return None;
            }
            let result = PathStamp::inspect(&c.path, &|files, bytes| {
                if files > 0 {
                    progress.files_scanned.fetch_add(files, Ordering::Relaxed);
                    progress.bytes_found.fetch_add(bytes, Ordering::Relaxed);
                }
                !progress.cancelled()
            });
            match result {
                Ok((stamp, bytes, files)) if files > 0 => Some((c, stamp, bytes, files)),
                Ok(_) => None,
                Err(_) => {
                    progress.skipped();
                    None
                }
            }
        })
        .collect();

    if progress.cancelled() {
        return Err("扫描已取消".into());
    }
    let mut snap = ScanSnapshot {
        workspace_root: root.clone().unwrap_or_default(),
        ..Default::default()
    };
    for (candidate, stamp, size_bytes, file_count) in measurements {
        let path = candidate.path;
        let modified = stamp.latest_modified();
        match candidate.source {
            Source::Project(idx) => {
                let project = &mut projects[idx];
                let relative_label = path
                    .strip_prefix(&project.root_path)
                    .unwrap_or(&path)
                    .display()
                    .to_string();
                project.last_modified = project.last_modified.max(Some(modified));
                project.total_bytes = project.total_bytes.saturating_add(size_bytes);
                project.total_files = project.total_files.saturating_add(file_count);
                project.artifacts.push(ArtifactEntry {
                    path,
                    relative_label,
                    size_bytes,
                    file_count,
                    stamp,
                });
            }
            Source::Ai(tool, category) => {
                let days_since_modified = days_since(modified);
                if days_since_modified >= 1 {
                    snap.ai_temps.push(AiTempEntry {
                        name: path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into(),
                        is_dir: path.is_dir(),
                        path,
                        tool,
                        category: category.into(),
                        size_bytes,
                        file_count,
                        days_since_modified,
                        stamp,
                    });
                }
            }
            Source::Global(name, ecosystem) => snap.global_caches.push(GlobalCacheEntry {
                name: name.into(),
                ecosystem: ecosystem.into(),
                path,
                size_bytes,
                file_count,
                stamp,
            }),
        }
    }
    projects.retain(|p| !p.artifacts.is_empty());
    for p in &mut projects {
        p.days_since_modified = p.last_modified.map(days_since).unwrap_or(0);
        p.artifacts.sort_by(|a, b| {
            b.size_bytes
                .cmp(&a.size_bytes)
                .then_with(|| a.path.cmp(&b.path))
        });
    }
    projects.sort_by(|a, b| {
        b.total_bytes
            .cmp(&a.total_bytes)
            .then_with(|| a.root_path.cmp(&b.root_path))
    });
    snap.projects = projects;
    snap.ai_temps.sort_by(|a, b| {
        b.size_bytes
            .cmp(&a.size_bytes)
            .then_with(|| a.path.cmp(&b.path))
    });
    snap.global_caches.sort_by(|a, b| {
        b.size_bytes
            .cmp(&a.size_bytes)
            .then_with(|| a.path.cmp(&b.path))
    });
    snap.total_project_bytes = snap.projects.iter().map(|p| p.total_bytes).sum();
    snap.total_ai_bytes = snap.ai_temps.iter().map(|a| a.size_bytes).sum();
    snap.total_global_bytes = snap.global_caches.iter().map(|g| g.size_bytes).sum();
    snap.total_files_scanned = progress
        .files_scanned
        .load(Ordering::Relaxed)
        .saturating_sub(initial_files);
    snap.skipped_paths = progress
        .skipped
        .load(Ordering::Relaxed)
        .saturating_sub(initial_skipped);
    snap.scan_duration = started.elapsed();
    snap.category_metrics[category as usize] = Some(ScanMetrics {
        files_scanned: snap.total_files_scanned,
        skipped_paths: snap.skipped_paths,
        duration: snap.scan_duration,
        finished_at: SystemTime::now(),
        workspace: root,
        scratch_dir: scratch,
    });
    Ok(snap)
}

fn days_since(t: SystemTime) -> u64 {
    SystemTime::now()
        .duration_since(t)
        .unwrap_or_default()
        .as_secs()
        / 86_400
}

// Optional roots must already be canonical. Only the OS temp root itself can be
// an alias (notably /tmp -> /private/tmp on macOS); children can't follow one.
fn plain_dir(path: &Path) -> bool {
    path.is_absolute()
        && path.canonicalize().is_ok_and(|p| p == path)
        && fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !m.is_symlink())
}

fn global_candidates() -> Vec<Candidate> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    GLOBAL_CACHES
        .iter()
        .copied()
        .filter_map(|(name, eco, rel)| {
            let path = home.join(rel);
            plain_dir(&path).then_some(Candidate {
                path,
                source: Source::Global(name, eco),
            })
        })
        .collect()
}

const GLOBAL_CACHES: &[(&str, &str, &str)] = &[
    (
        "Xcode DerivedData",
        "Swift/iOS",
        "Library/Developer/Xcode/DerivedData",
    ),
    ("Gradle 构建缓存", "Gradle", ".gradle/caches/build-cache-1"),
    (
        "Gradle 依赖下载",
        "Gradle",
        ".gradle/caches/modules-2/files-2.1",
    ),
    ("Gradle Wrapper 发行包", "Gradle", ".gradle/wrapper/dists"),
    ("Kotlin/Native 编译缓存", "Kotlin/KMP", ".konan/cache"),
    (
        "Kotlin/Native 依赖下载缓存",
        "Kotlin/KMP",
        ".konan/dependencies/cache",
    ),
    ("Cargo 压缩包", "Rust", ".cargo/registry/cache"),
    ("Cargo 依赖源码缓存", "Rust", ".cargo/registry/src"),
    ("Rustup 下载", "Rust", ".rustup/downloads"),
    ("CocoaPods 下载", "Swift/iOS", "Library/Caches/CocoaPods"),
    (
        "Homebrew 下载",
        "macOS",
        "Library/Caches/Homebrew/downloads",
    ),
    ("npm 内容缓存", "Node/Web", ".npm/_cacache"),
    ("pnpm 内容存储", "Node/Web", "Library/pnpm/store"),
];
