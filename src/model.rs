use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 支持自动识别的工程语言/生态分类
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProjectLang {
    KotlinKmp,
    Java,
    Rust,
    NodeWeb,
    SwiftIos,
    Python,
    Other,
}

impl ProjectLang {
    pub fn label(self) -> &'static str {
        match self {
            Self::KotlinKmp => "Kotlin/KMP",
            Self::Java => "Java",
            Self::Rust => "Rust",
            Self::NodeWeb => "Node/Web",
            Self::SwiftIos => "Swift/iOS",
            Self::Python => "Python",
            Self::Other => "其他",
        }
    }
}

/// AI 工具来源分类
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AiToolKind {
    Codex,
    Antigravity,
    Gemini,
    Claude,
    Cursor,
    Windsurf,
    OtherAi,
}

impl AiToolKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity",
            Self::Gemini => "Gemini",
            Self::Claude => "Claude",
            Self::Cursor => "Cursor",
            Self::Windsurf => "Windsurf",
            Self::OtherAi => "指定任务",
        }
    }
}

/// 单个可清理的项目构建/缓存目录
#[derive(Debug, Clone)]
pub struct ArtifactEntry {
    pub stamp: crate::cleaner::PathStamp,
    pub path: PathBuf,
    pub relative_label: String,
    pub size_bytes: u64,
    pub file_count: u64,
}

/// 单个多语言项目的扫描结果
#[derive(Debug, Clone)]
pub struct ProjectReport {
    pub name: String,
    pub root_path: PathBuf,
    pub lang: ProjectLang,
    pub total_bytes: u64,
    pub total_files: u64,
    pub last_modified: Option<SystemTime>,
    pub days_since_modified: u64,
    pub artifacts: Vec<ArtifactEntry>,
}

/// 单个 AI 工具产生的临时文件或目录
#[derive(Debug, Clone)]
pub struct AiTempEntry {
    pub stamp: crate::cleaner::PathStamp,
    pub name: String,
    pub path: PathBuf,
    pub tool: AiToolKind,
    pub category: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub file_count: u64,
    pub days_since_modified: u64,
}

/// 全局开发缓存条目
#[derive(Debug, Clone)]
pub struct GlobalCacheEntry {
    pub stamp: crate::cleaner::PathStamp,
    pub name: String,
    pub ecosystem: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub file_count: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScanCategory {
    Projects,
    Ai,
    Global,
}

impl ScanCategory {
    pub const ALL: [Self; 3] = [Self::Projects, Self::Ai, Self::Global];
}

#[derive(Clone, Debug)]
pub struct ScanMetrics {
    pub files_scanned: u64,
    pub duration: Duration,
    pub finished_at: SystemTime,
    pub workspace: Option<PathBuf>,
    pub scratch_dir: Option<PathBuf>,
    pub skipped_paths: u64,
}

impl ScanMetrics {
    fn chosen_roots(&self) -> impl Iterator<Item = &Path> {
        self.workspace
            .as_deref()
            .into_iter()
            .chain(self.scratch_dir.as_deref())
    }
}

/// 完整扫描快照
#[derive(Debug, Clone, Default)]
pub struct ScanSnapshot {
    pub(crate) category_metrics: [Option<ScanMetrics>; 3],
    pub workspace_root: PathBuf,
    pub projects: Vec<ProjectReport>,
    pub ai_temps: Vec<AiTempEntry>,
    pub global_caches: Vec<GlobalCacheEntry>,
    pub total_project_bytes: u64,
    pub total_ai_bytes: u64,
    pub total_global_bytes: u64,
    pub total_files_scanned: u64,
    pub scan_duration: Duration,
    pub skipped_paths: u64,
}

impl ScanSnapshot {
    pub fn metrics(&self, category: ScanCategory) -> Option<&ScanMetrics> {
        self.category_metrics[category as usize].as_ref()
    }

    pub fn has_category(&self, category: ScanCategory) -> bool {
        self.metrics(category).is_some()
    }

    pub fn entries_in(
        &self,
        category: ScanCategory,
    ) -> impl Iterator<Item = (&Path, &crate::cleaner::PathStamp)> {
        let projects = (category == ScanCategory::Projects).then_some(&self.projects);
        let ai = (category == ScanCategory::Ai).then_some(&self.ai_temps);
        let global = (category == ScanCategory::Global).then_some(&self.global_caches);
        projects
            .into_iter()
            .flatten()
            .flat_map(|p| &p.artifacts)
            .map(|a| (a.path.as_path(), &a.stamp))
            .chain(
                ai.into_iter()
                    .flatten()
                    .map(|a| (a.path.as_path(), &a.stamp)),
            )
            .chain(
                global
                    .into_iter()
                    .flatten()
                    .map(|a| (a.path.as_path(), &a.stamp)),
            )
    }

    /// Preserve previously reviewed paths in the other categories. Related paths in the
    /// incoming category are omitted so a partial refresh can't widen a reviewed selection.
    pub fn replace_category(&mut self, category: ScanCategory, mut fresh: Self) {
        // If the newly chosen workspace sits inside an older global-cache candidate,
        // the wider path is protected. Its children can then be reviewed independently.
        let ancestors = fresh
            .metrics(category)
            .into_iter()
            .flat_map(ScanMetrics::chosen_roots)
            .flat_map(|root| root.ancestors().map(Path::to_owned))
            .collect();
        self.exclude(&ancestors);
        let existing: BTreeSet<_> = ScanCategory::ALL
            .into_iter()
            .filter(|&kind| kind != category)
            .flat_map(|kind| self.entries_in(kind).map(|(p, _)| p.to_owned()))
            .collect();
        let overlaps: HashSet<_> = fresh
            .entries_in(category)
            .filter_map(|(path, _)| {
                let covered = path.ancestors().any(|p| existing.contains(p));
                let covers = existing
                    .range(path.to_owned()..)
                    .next()
                    .is_some_and(|p| p.starts_with(path));
                let protects_root = self
                    .category_metrics
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != category as usize)
                    .filter_map(|(_, m)| m.as_ref())
                    .flat_map(ScanMetrics::chosen_roots)
                    .any(|p| p.starts_with(path));
                (covered || covers || protects_root).then(|| path.to_owned())
            })
            .collect();
        fresh.exclude(&overlaps);
        match category {
            ScanCategory::Projects => self.projects = fresh.projects,
            ScanCategory::Ai => self.ai_temps = fresh.ai_temps,
            ScanCategory::Global => self.global_caches = fresh.global_caches,
        }
        let slot = category as usize;
        self.category_metrics[slot] = fresh.category_metrics[slot].take();
        self.workspace_root = [ScanCategory::Projects, ScanCategory::Ai]
            .into_iter()
            .find_map(|kind| self.metrics(kind)?.workspace.clone())
            .unwrap_or_default();
        self.recount();
        self.total_files_scanned = self
            .category_metrics
            .iter()
            .flatten()
            .map(|s| s.files_scanned)
            .sum();
        self.skipped_paths = self
            .category_metrics
            .iter()
            .flatten()
            .map(|s| s.skipped_paths)
            .sum();
        self.scan_duration = self
            .category_metrics
            .iter()
            .flatten()
            .map(|s| s.duration)
            .sum();
    }

    pub fn exclude(&mut self, paths: &HashSet<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        for p in &mut self.projects {
            p.artifacts.retain(|a| !paths.contains(&a.path));
        }
        self.ai_temps.retain(|a| !paths.contains(&a.path));
        self.global_caches.retain(|g| !paths.contains(&g.path));
        self.recount();
    }

    fn recount(&mut self) {
        self.projects.retain(|p| !p.artifacts.is_empty());
        for p in &mut self.projects {
            p.total_bytes = p.artifacts.iter().map(|a| a.size_bytes).sum();
            p.total_files = p.artifacts.iter().map(|a| a.file_count).sum();
        }
        self.projects.sort_by(|a, b| {
            b.total_bytes
                .cmp(&a.total_bytes)
                .then_with(|| a.root_path.cmp(&b.root_path))
        });
        self.total_project_bytes = self.projects.iter().map(|p| p.total_bytes).sum();
        self.total_ai_bytes = self.ai_temps.iter().map(|a| a.size_bytes).sum();
        self.total_global_bytes = self.global_caches.iter().map(|g| g.size_bytes).sum();
    }

    pub fn grand_total_bytes(&self) -> u64 {
        self.total_project_bytes
            .saturating_add(self.total_ai_bytes)
            .saturating_add(self.total_global_bytes)
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;

    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}

pub fn format_days_ago(days: u64) -> String {
    match days {
        0 => "今天".to_string(),
        1 => "昨天".to_string(),
        d => format!("{} 天前", d),
    }
}

/// 将 SystemTime 格式化为 YYYY-MM-DD（零外部依赖）
pub fn format_date_ymd(time: Option<SystemTime>) -> String {
    let Some(t) = time else {
        return "未知".to_string();
    };
    let Ok(dur) = t.duration_since(UNIX_EPOCH) else {
        return "未知".to_string();
    };
    let days = (dur.as_secs() / 86_400) as i64;
    let (y, m, d) = civil_from_days(days);
    format!("{:04}-{:02}-{:02}", y, m, d)
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}
