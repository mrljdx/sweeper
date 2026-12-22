mod agents;
pub mod global;
mod projects;
pub mod workspace_index;
#[cfg(test)]
mod tests;

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

use rayon::prelude::*;

use crate::cleaner::PathStamp;
use crate::model::{
    AiTempEntry, AiToolKind, ArtifactEntry, GlobalCacheEntry, ProjectReport, ScanSnapshot,
};

pub use crate::model::ScanCategory;
use crate::model::ScanMetrics;
pub use agents::{active_agent_cache, english_agent_reason};

#[derive(Clone, Default)]
pub struct ScanOptions {
    pub include_ai: bool,
    pub include_global: bool,
    pub workspace_roots: Vec<PathBuf>,
    pub project_idle_days: u64,
}

impl ScanOptions {
    pub fn effective_idle_days(&self) -> u64 {
        if self.project_idle_days == 0 {
            14
        } else {
            self.project_idle_days
        }
    }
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
    AiTmpDir(AiToolKind, &'static str),
    AiTask(AiToolKind, &'static str),
    Global(&'static str, &'static str, bool),
}

impl Source {
    fn inspect_only(self) -> bool {
        matches!(self, Self::Global(name, _, custom) if custom || global::rule_for(name).is_none_or(|r| r.inspect_only))
    }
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
    scan_all_optional(Some(root), options, progress)
}

fn collect_workspace_roots(primary: Option<&Path>, extra: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for candidate in primary.into_iter().chain(extra.iter().map(PathBuf::as_path)) {
        let canon = candidate.canonicalize().unwrap_or_else(|_| candidate.to_path_buf());
        if seen.insert(canon.clone()) {
            out.push(canon);
        }
    }
    out
}

pub fn scan_all_optional(
    root: Option<&Path>,
    options: ScanOptions,
    progress: Arc<ScanProgress>,
) -> Result<ScanSnapshot, String> {
    let all_roots = collect_workspace_roots(root, &options.workspace_roots);
    let mut combined = ScanSnapshot {
        project_idle_days: options.effective_idle_days(),
        ..Default::default()
    };
    let ws_index = if options.include_global && !all_roots.is_empty() {
        Some(workspace_index::WorkspaceReferenceIndex::build(
            &all_roots,
            &progress.cancelled,
        ))
    } else if options.include_global {
        Some(workspace_index::WorkspaceReferenceIndex::build(
            &[],
            &progress.cancelled,
        ))
    } else {
        None
    };
    for category in ScanCategory::ALL {
        if (category == ScanCategory::Projects && root.is_none() && options.workspace_roots.is_empty())
            || (category == ScanCategory::Ai && !options.include_ai)
            || (category == ScanCategory::Global && !options.include_global)
        {
            continue;
        }
        let fresh = scan_category_with_context(
            category,
            root,
            &options.workspace_roots,
            options.effective_idle_days(),
            ws_index.as_ref(),
            Arc::clone(&progress),
        )?;
        combined.replace_category(category, fresh);
    }
    Ok(combined)
}

#[cfg(test)]
pub fn scan_category(
    category: ScanCategory,
    workspace: Option<&Path>,
    progress: Arc<ScanProgress>,
) -> Result<ScanSnapshot, String> {
    scan_category_with_context(category, workspace, &[], 14, None, progress)
}

pub fn scan_category_with_options(
    category: ScanCategory,
    workspace: Option<&Path>,
    options: &ScanOptions,
    progress: Arc<ScanProgress>,
) -> Result<ScanSnapshot, String> {
    let all_roots = collect_workspace_roots(workspace, &options.workspace_roots);
    let ws_index = (category == ScanCategory::Global)
        .then(|| workspace_index::WorkspaceReferenceIndex::build(&all_roots, &progress.cancelled));
    scan_category_with_context(
        category,
        workspace,
        &options.workspace_roots,
        options.effective_idle_days(),
        ws_index.as_ref(),
        progress,
    )
}

fn scan_category_with_context(
    category: ScanCategory,
    workspace: Option<&Path>,
    extra_workspaces: &[PathBuf],
    project_idle_days: u64,
    ws_index: Option<&workspace_index::WorkspaceReferenceIndex>,
    progress: Arc<ScanProgress>,
) -> Result<ScanSnapshot, String> {
    let mut snap = scan_one_multi(
        category,
        workspace,
        extra_workspaces,
        project_idle_days,
        progress,
        |kind, progress, inventory| match kind {
            ScanCategory::Ai => agents::discover(progress, &mut inventory.detected_agents),
            ScanCategory::Global => global::candidates(progress, &mut inventory.detected_dev_tools),
            ScanCategory::Projects => unreachable!("project discovery uses the chosen folder"),
        },
    )?;
    if category == ScanCategory::Global && !snap.global_caches.is_empty() {
        if let Some(index) = ws_index {
            global::classifier::classify_global_caches(&mut snap.global_caches, index);
        } else {
            let fallback_roots = collect_workspace_roots(workspace, extra_workspaces);
            let cancel = AtomicBool::new(false);
            let index = workspace_index::WorkspaceReferenceIndex::build(&fallback_roots, &cancel);
            global::classifier::classify_global_caches(&mut snap.global_caches, &index);
        }
    }
    Ok(snap)
}

#[cfg(test)]
fn scan_one(
    category: ScanCategory,
    workspace: Option<&Path>,
    progress: Arc<ScanProgress>,
    discover_external: impl FnOnce(ScanCategory, &ScanProgress, &mut ScanSnapshot) -> Vec<Candidate>,
) -> Result<ScanSnapshot, String> {
    scan_one_multi(category, workspace, &[], 14, progress, discover_external)
}

fn scan_one_multi(
    category: ScanCategory,
    workspace: Option<&Path>,
    extra_workspaces: &[PathBuf],
    project_idle_days: u64,
    progress: Arc<ScanProgress>,
    discover_external: impl FnOnce(ScanCategory, &ScanProgress, &mut ScanSnapshot) -> Vec<Candidate>,
) -> Result<ScanSnapshot, String> {
    if progress.cancelled() {
        return Err("扫描已取消".into());
    }
    let started = Instant::now();
    let initial_files = progress.files_scanned.load(Ordering::Relaxed);
    let initial_skipped = progress.skipped.load(Ordering::Relaxed);
    let root = workspace
        .filter(|_| category == ScanCategory::Projects)
        .map(|path| {
            let root = path
                .canonicalize()
                .map_err(|e| format!("无法打开所选文件夹 {}（{e}）", path.display()))?;
            fs::read_dir(&root)
                .map_err(|e| format!("无法读取所选文件夹 {}（{e}）", root.display()))?;
            Ok::<_, String>(root)
        })
        .transpose()?;
    let mut extra_canon = Vec::new();
    if category == ScanCategory::Projects {
        for extra in extra_workspaces {
            if let Ok(canon) = extra.canonicalize()
                && fs::read_dir(&canon).is_ok()
                && root.as_ref() != Some(&canon)
                && !extra_canon.contains(&canon)
            {
                extra_canon.push(canon);
            }
        }
    }
    let mut snap = ScanSnapshot {
        workspace_root: root.clone().unwrap_or_default(),
        project_idle_days,
        ..Default::default()
    };
    let (mut projects, mut candidates) = match category {
        ScanCategory::Projects => {
            let primary = root.as_deref().ok_or("请选择项目文件夹")?;
            let (mut all_projects, mut all_candidates) = projects::discover(primary, &progress);
            let mut seen_roots: HashSet<PathBuf> = all_projects
                .iter()
                .map(|p| p.root_path.clone())
                .collect();
            for extra in &extra_canon {
                if progress.cancelled() {
                    break;
                }
                let (extra_projects, extra_candidates) = projects::discover(extra, &progress);
                let mut idx_map = Vec::with_capacity(extra_projects.len());
                for proj in extra_projects {
                    if seen_roots.insert(proj.root_path.clone()) {
                        let new_idx = all_projects.len();
                        all_projects.push(proj);
                        idx_map.push(Some(new_idx));
                    } else {
                        idx_map.push(None);
                    }
                }
                for cand in extra_candidates {
                    if let Source::Project(old_idx) = cand.source
                        && let Some(new_idx) = idx_map.get(old_idx).copied().flatten()
                    {
                        all_candidates.push(Candidate {
                            path: cand.path,
                            source: Source::Project(new_idx),
                        });
                    }
                }
            }
            (all_projects, all_candidates)
        }
        ScanCategory::Ai | ScanCategory::Global => (
            Vec::new(),
            discover_external(category, &progress, &mut snap),
        ),
    };

    // A real path can occur under multiple enabled scopes (e.g. a workspace inside /tmp).
    // Keep only disjoint candidates, and never enqueue the chosen folder or an ancestor.
    candidates.sort_by(|a, b| a.path.cmp(&b.path));
    let protected: BTreeSet<_> = candidates
        .iter()
        .filter(|c| c.source.inspect_only())
        .map(|c| c.path.clone())
        .collect();
    let mut retained = HashSet::new();
    candidates.retain(|c| {
        if (!c.source.inspect_only() && crate::model::overlaps_path(&protected, &c.path))
            || root.as_ref().is_some_and(|p| p.starts_with(&c.path))
            || c.path
                .ancestors()
                .any(|ancestor| retained.contains(ancestor))
        {
            return false;
        }
        retained.insert(c.path.clone())
    });
    let mut incomplete = Mutex::new(HashSet::new());
    let measurements: Vec<_> = candidates
        .into_par_iter()
        .filter_map(|c| {
            if progress.cancelled() {
                return None;
            }
            let on_files = |files, bytes| {
                if files > 0 {
                    progress.files_scanned.fetch_add(files, Ordering::Relaxed);
                    progress.bytes_found.fetch_add(bytes, Ordering::Relaxed);
                }
                !progress.cancelled()
            };
            let result = if matches!(c.source, Source::AiTask(_, _) | Source::AiTmpDir(_, _)) {
                PathStamp::inspect_backup(&c.path, &on_files)
            } else {
                PathStamp::inspect(&c.path, &on_files)
            };
            match result {
                Ok((stamp, bytes, files)) if files > 0 => Some((c, stamp, bytes, files)),
                Ok(_) => None,
                Err(_) => {
                    if let Source::Global(name, _, _) = c.source
                        && let Some(rule) = global::rule_for(name)
                    {
                        incomplete
                            .lock()
                            .unwrap()
                            .insert((rule.language, rule.tool));
                    }
                    progress.skipped();
                    None
                }
            }
        })
        .collect();

    if progress.cancelled() {
        return Err("扫描已取消".into());
    }
    for tool in &mut snap.detected_dev_tools {
        tool.unavailable |= incomplete
            .get_mut()
            .unwrap()
            .contains(&(tool.language, tool.tool));
    }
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
            Source::Ai(tool, category) | Source::AiTmpDir(tool, category) => {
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
                        // Heuristic /tmp project dirs allow VCS metadata, so require manual review.
                        needs_manual_review: matches!(candidate.source, Source::AiTmpDir(_, _)),
                        stamp,
                    });
                }
            }
            Source::AiTask(tool, category) => {
                let days_since_modified = days_since(modified);
                snap.ai_temps.push(AiTempEntry {
                    name: agents::task_display_name(tool, &path),
                    is_dir: path.is_dir(),
                    path,
                    tool,
                    category: category.into(),
                    size_bytes,
                    file_count,
                    days_since_modified,
                    needs_manual_review: true,
                    stamp,
                });
            }
            Source::Global(name, ecosystem, custom_location) => {
                let days_since_modified = days_since(modified);
                snap.global_caches.push(GlobalCacheEntry {
                    name: name.into(),
                    ecosystem: ecosystem.into(),
                    custom_location,
                    path,
                    size_bytes,
                    file_count,
                    days_since_modified,
                    impact: crate::model::CleanupImpactMeta::default(),
                    stamp,
                })
            }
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
    });
    snap.refresh_agent_evidence();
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
