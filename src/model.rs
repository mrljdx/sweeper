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
        }
    }
}

/// Read-only evidence that an agent is installed or left local data on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentEvidence {
    pub kind: &'static str,
    pub path: PathBuf,
}

impl AgentEvidence {
    pub(crate) const TASK_OUTPUT: &'static str = "任务产物";
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedAgent {
    pub tool: AiToolKind,
    pub evidence: Vec<AgentEvidence>,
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
    pub needs_manual_review: bool,
}

/// 四级冷热与清理代价分层模型
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CleanupTier {
    /// 受保护只读资源（硬链接库、本地独有仓库、自定义路径），禁止直接删除
    Tier0Protected,
    /// 零副作用冷缓存（无工程引用/过期历史版本/日志/临时文件），唯一允许默认自动勾选
    #[default]
    Tier1SafeCold,
    /// 活跃热缓存或当前工程依赖（可手动清理，绝不默认勾选，删后拖慢编译或需重下）
    Tier2ActiveHotCache,
    /// 高风险项（默认不勾选，需用户显式二次确认）
    Tier3HighRisk,
}

/// 清理代价类型
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum CleanupImpactKind {
    #[default]
    ZeroSideEffect,
    RebuildSlowdown,
    NetworkRedownload,
    ProtectedResource,
}

/// 缓存项分级与可解释决策依据
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CleanupImpactMeta {
    pub tier: CleanupTier,
    pub impact_kind: CleanupImpactKind,
    pub evidence_zh: String,
    pub evidence_en: String,
}

impl CleanupImpactMeta {
    pub fn evidence(&self, english: bool) -> &str {
        if english {
            &self.evidence_en
        } else {
            &self.evidence_zh
        }
    }
}

/// 全局开发缓存条目
#[derive(Debug, Clone)]
pub struct GlobalCacheEntry {
    pub stamp: crate::cleaner::PathStamp,
    pub name: String,
    pub ecosystem: String,
    pub custom_location: bool,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub file_count: u64,
    pub days_since_modified: u64,
    pub impact: CleanupImpactMeta,
}

impl GlobalCacheEntry {
    pub fn inspect_only(&self) -> bool {
        self.custom_location
            || self.impact.tier == CleanupTier::Tier0Protected
            || crate::scanner::global::rule_for(&self.name).is_none_or(|r| r.inspect_only)
    }

    /// 仅 Tier1SafeCold 且非受保护项允许在扫描完成后默认自动勾选
    pub fn is_auto_selectable(&self) -> bool {
        !self.inspect_only() && self.impact.tier == CleanupTier::Tier1SafeCold
    }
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
    pub skipped_paths: u64,
}

impl ScanMetrics {
    fn chosen_roots(&self) -> impl Iterator<Item = &Path> {
        self.workspace.as_deref().into_iter()
    }
}

/// 完整扫描快照
#[derive(Debug, Clone, Default)]
pub struct ScanSnapshot {
    pub(crate) category_metrics: [Option<ScanMetrics>; 3],
    pub workspace_root: PathBuf,
    pub project_idle_days: u64,
    pub projects: Vec<ProjectReport>,
    pub ai_temps: Vec<AiTempEntry>,
    pub detected_agents: Vec<DetectedAgent>,
    pub global_caches: Vec<GlobalCacheEntry>,
    pub detected_dev_tools: Vec<crate::scanner::global::DetectedTool>,
    pub total_project_bytes: u64,
    pub total_ai_bytes: u64,
    pub total_global_bytes: u64,
    pub total_files_scanned: u64,
    pub scan_duration: Duration,
    pub skipped_paths: u64,
}

pub(crate) fn overlaps_path(set: &BTreeSet<PathBuf>, path: &Path) -> bool {
    path.ancestors().any(|p| set.contains(p))
        || set
            .range(path.to_owned()..)
            .next()
            .is_some_and(|p| p.starts_with(path))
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
        self.category_entries(category, false)
    }

    fn category_entries(
        &self,
        category: ScanCategory,
        include_read_only: bool,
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
                    .filter(move |entry| include_read_only || !entry.inspect_only())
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
        // Read-only stores take precedence if another category previously discovered
        // build products inside them (for example an unpacked Dart package).
        let protected: BTreeSet<_> = fresh
            .global_caches
            .iter()
            .filter(|e| e.inspect_only())
            .map(|e| e.path.clone())
            .collect();
        let mut removed: HashSet<PathBuf> = ancestors;
        if !protected.is_empty() {
            for kind in [ScanCategory::Projects, ScanCategory::Ai] {
                removed.extend(
                    self.entries_in(kind)
                        .filter(|(p, _)| overlaps_path(&protected, p))
                        .map(|(p, _)| p.to_owned()),
                );
            }
        }
        // A workspace selected inside a read-only store cannot remove the protection.
        for entry in self.global_caches.iter().filter(|e| e.inspect_only()) {
            removed.remove(&entry.path);
        }
        self.exclude(&removed);
        let existing: BTreeSet<_> = ScanCategory::ALL
            .into_iter()
            .filter(|&kind| kind != category)
            .flat_map(|kind| self.category_entries(kind, true).map(|(p, _)| p.to_owned()))
            .collect();
        let overlaps: HashSet<_> = fresh
            .category_entries(category, true)
            .filter_map(|(path, _)| {
                let overlaps_existing = overlaps_path(&existing, path);
                let protects_root = self
                    .category_metrics
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != category as usize)
                    .filter_map(|(_, m)| m.as_ref())
                    .flat_map(ScanMetrics::chosen_roots)
                    .any(|p| p.starts_with(path));
                (overlaps_existing || (protects_root && !protected.contains(path)))
                    .then(|| path.to_owned())
            })
            .collect();
        fresh.exclude(&overlaps);
        match category {
            ScanCategory::Projects => self.projects = fresh.projects,
            ScanCategory::Ai => {
                self.ai_temps = fresh.ai_temps;
                self.detected_agents = fresh.detected_agents;
            }
            ScanCategory::Global => {
                self.global_caches = fresh.global_caches;
                self.detected_dev_tools = fresh.detected_dev_tools;
            }
        }
        let slot = category as usize;
        self.category_metrics[slot] = fresh.category_metrics[slot].take();
        if fresh.project_idle_days > 0 {
            self.project_idle_days = fresh.project_idle_days;
        }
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

    /// Installation/data markers remain valid without candidates. An orphaned task
    /// directory identifies only its output, and only while a verified candidate remains.
    pub(crate) fn refresh_agent_evidence(&mut self) {
        self.detected_agents.retain_mut(|agent| {
            agent
                .evidence
                .retain(|e| e.kind != AgentEvidence::TASK_OUTPUT);
            !agent.evidence.is_empty()
        });
        let independent: HashSet<_> = self.detected_agents.iter().map(|a| a.tool).collect();
        let mut seen = HashSet::new();
        for item in &self.ai_temps {
            if independent.contains(&item.tool) {
                continue;
            }
            let path = if item.is_dir {
                item.path.as_path()
            } else {
                item.path.parent().unwrap_or(&item.path)
            };
            if !seen.insert((item.tool, path)) {
                continue;
            }
            let evidence = AgentEvidence {
                kind: AgentEvidence::TASK_OUTPUT,
                path: path.to_owned(),
            };
            if let Some(agent) = self
                .detected_agents
                .iter_mut()
                .find(|a| a.tool == item.tool)
            {
                agent.evidence.push(evidence);
            } else {
                self.detected_agents.push(DetectedAgent {
                    tool: item.tool,
                    evidence: vec![evidence],
                });
            }
        }
    }

    fn recount(&mut self) {
        self.refresh_agent_evidence();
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

    /// Total bytes across all cleanable entries (excluding read-only inspect-only global caches).
    pub fn cleanable_total_bytes(&self) -> u64 {
        let cleanable_global: u64 = self
            .global_caches
            .iter()
            .filter(|g| !g.inspect_only())
            .map(|g| g.size_bytes)
            .sum();
        self.total_project_bytes
            .saturating_add(self.total_ai_bytes)
            .saturating_add(cleanable_global)
    }

    pub fn effective_project_idle_days(&self) -> u64 {
        if self.project_idle_days == 0 {
            14
        } else {
            self.project_idle_days
        }
    }

    /// Returns `(count, bytes)` for read-only (`inspect_only`) global caches.
    pub fn inspect_only_global_stats(&self) -> (usize, u64) {
        self.global_caches
            .iter()
            .filter(|g| g.inspect_only())
            .fold((0, 0u64), |(n, b), g| (n + 1, b.saturating_add(g.size_bytes)))
    }

    /// Smart safe selection: ONLY pre-selects Tier1SafeCold zero-side-effect caches and idle
    /// project artifacts while leaving Tier2ActiveHotCache, active builds, and manual-review AI
    /// items unchecked for user confirmation.
    pub fn safe_default_paths(&self) -> HashSet<PathBuf> {
        let mut paths = HashSet::new();
        for category in ScanCategory::ALL {
            paths.extend(self.safe_default_paths_for(category));
        }
        paths
    }

    pub fn safe_default_paths_for(&self, category: ScanCategory) -> HashSet<PathBuf> {
        let mut paths = HashSet::new();
        let idle_days = self.effective_project_idle_days();
        match category {
            ScanCategory::Projects => {
                for project in &self.projects {
                    if project.last_modified.is_some() && project.days_since_modified >= idle_days {
                        for artifact in &project.artifacts {
                            paths.insert(artifact.path.clone());
                        }
                    }
                }
            }
            ScanCategory::Ai => {
                for item in &self.ai_temps {
                    if !item.needs_manual_review {
                        paths.insert(item.path.clone());
                    }
                }
            }
            ScanCategory::Global => {
                for cache in &self.global_caches {
                    if cache.is_auto_selectable() {
                        paths.insert(cache.path.clone());
                    }
                }
            }
        }
        paths
    }

    /// Returns `(manual_count, manual_bytes)` for selectable items in a category that are
    /// intentionally left unchecked by default for user review.
    pub fn manual_review_stats(&self, category: ScanCategory) -> (usize, u64) {
        let idle_days = self.effective_project_idle_days();
        match category {
            ScanCategory::Projects => self
                .projects
                .iter()
                .filter(|p| p.last_modified.is_none() || p.days_since_modified < idle_days)
                .flat_map(|p| &p.artifacts)
                .fold((0, 0u64), |(n, b), a| (n + 1, b.saturating_add(a.size_bytes))),
            ScanCategory::Ai => self
                .ai_temps
                .iter()
                .filter(|a| a.needs_manual_review)
                .fold((0, 0u64), |(n, b), a| (n + 1, b.saturating_add(a.size_bytes))),
            ScanCategory::Global => self
                .global_caches
                .iter()
                .filter(|g| !g.inspect_only() && !g.is_auto_selectable())
                .fold((0, 0u64), |(n, b), g| (n + 1, b.saturating_add(g.size_bytes))),
        }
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
