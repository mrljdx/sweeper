mod activity;
mod category;
mod i18n;
mod prefs;
mod results;
mod review;
mod setup;
mod visual;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::Ordering, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::cleaner::{self, CleanupReport, TrashFailure};
use crate::history::{Batch, History, SpaceProbe};
use crate::model::{ScanCategory, ScanSnapshot, format_bytes};
use crate::scanner::{ScanOptions, ScanProgress, scan_all, scan_category};
use cpui::{App, CursorIcon, FileDialogOutcome, IconName as Icon, Options, Ui};
use i18n::Lang;
use prefs::UserPrefs;
use visual::*;

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
enum Tab {
    #[default]
    Setup,
    Projects,
    Ai,
    Global,
    Queue,
    Activity,
    Settings,
}
impl Tab {
    fn label(self, lang: Lang) -> &'static str {
        match self {
            Self::Setup => lang.t("扫描设置", "Scan Setup"),
            Self::Projects => lang.t("项目产物", "Projects"),
            Self::Ai => lang.t("AI 临时文件", "AI Temp"),
            Self::Global => lang.t("开发缓存", "Dev Caches"),
            Self::Queue => lang.t("清理清单", "Review Queue"),
            Self::Activity => lang.t("操作记录", "Activity"),
            Self::Settings => lang.t("偏好设置", "Preferences"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Job {
    Scan,
    Category(ScanCategory),
    Trash,
    Delete,
}

enum Finished {
    Scan(Result<ScanSnapshot, String>),
    Category(ScanCategory, Result<ScanSnapshot, String>),
    Clean(Box<ScanSnapshot>, CleanupReport, Batch, Option<String>),
}

struct Worker {
    kind: Job,
    rx: mpsc::Receiver<Finished>,
    started: Instant,
}

struct Record {
    title: String,
    detail: String,
    time: String,
    warning: bool,
    trash_location: Option<PathBuf>,
    batch_id: Option<String>,
}

#[derive(Default)]
struct SweeperApp {
    tab: Tab,
    prefs: UserPrefs,
    root: Option<PathBuf>,
    options: ScanOptions,
    scope_form: Option<category::ScopeForm>,
    history: History,
    history_warning: Option<String>,
    activity_view: activity::ActivityView,
    batch_filter: Option<String>,
    viewed_batch: Option<String>,
    manual_path: Option<String>,
    scratch_input: Option<String>,
    snapshot: Option<ScanSnapshot>,
    checked_paths: HashSet<PathBuf>,
    browse: results::BrowseState,
    progress: Arc<ScanProgress>,
    worker: Option<Worker>,
    notices: Option<String>,
    records: Vec<Record>,
    failed: HashMap<PathBuf, TrashFailure>,
    detail: Option<(String, String)>,
}

impl SweeperApp {
    pub(super) fn palette(&self) -> Palette {
        Palette::for_mode(self.prefs.theme_mode.is_dark())
    }

    pub(super) fn apply_theme(&self, ui: &mut Ui<'_>) {
        ui.set_appearance(self.prefs.theme_mode.appearance());
        ui.set_theme(self.palette().to_theme());
    }

    fn note(&mut self, title: impl Into<String>, detail: impl Into<String>, warning: bool) {
        let time = std::time::SystemTime::now();
        self.records.push(Record {
            title: title.into(),
            detail: detail.into(),
            time: local_time(time),
            warning,
            trash_location: None,
            batch_id: None,
        });
    }

    fn run_worker(
        &mut self,
        ui: &mut Ui<'_>,
        kind: Job,
        task: impl FnOnce() -> Finished + Send + 'static,
    ) {
        let (tx, rx) = mpsc::channel();
        let waker = ui.waker();
        thread::spawn(move || {
            let event = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task));
            if let Ok(event) = event {
                let _ = tx.send(event);
            }
            drop(tx);
            waker.wake();
        });
        self.worker = Some(Worker {
            kind,
            rx,
            started: Instant::now(),
        });
        self.notices = None;
    }

    fn start_scan(&mut self, ui: &mut Ui<'_>) {
        if self.worker.is_some() {
            return;
        }
        let Some(root) = self.root.clone() else {
            return;
        };
        let mut options = self.options.clone();
        if !options.include_ai {
            options.scratch_dir = None;
        }
        self.progress = Arc::new(ScanProgress::default());
        let progress = self.progress.clone();
        self.tab = Tab::Setup;
        self.run_worker(ui, Job::Scan, move || {
            Finished::Scan(scan_all(&root, options, progress))
        });
    }

    fn start_clean(&mut self, ui: &mut Ui<'_>, job: Job) {
        if self.worker.is_some() || self.checked_paths.is_empty() {
            return;
        }
        if job == Job::Delete
            && !self
                .checked_paths
                .iter()
                .all(|p| self.failed.contains_key(p))
        {
            return;
        }
        let Some(snap) = self.snapshot.take() else {
            return;
        };
        let lang = self.prefs.lang;
        let mut paths: Vec<_> = self.checked_paths.iter().cloned().collect();
        paths.sort();
        let failures: Vec<_> = paths.iter().filter_map(|p| self.failed.remove(p)).collect();
        self.run_worker(ui, job, move || {
            let probe = SpaceProbe::capture(&paths);
            let report = if job == Job::Trash {
                cleaner::move_to_trash(&snap, &paths)
            } else {
                cleaner::delete_failed(&failures)
            };
            let mut batch = Batch::from_report(&snap, &report);
            batch.space_change = probe.change(&report);
            let warning = batch.save().err().map(|e| {
                if lang.is_en() {
                    format!("This batch is only available in this session and could not be saved ({e}).")
                } else {
                    format!("本批记录仅在本次运行可用，无法保存到磁盘（{e}）。")
                }
            });
            Finished::Clean(Box::new(snap), report, batch, warning)
        });
    }

    fn poll(&mut self) {
        let Some(job) = &self.worker else {
            return;
        };
        let result = job.rx.try_recv();
        if matches!(result, Err(mpsc::TryRecvError::Empty)) {
            return;
        }
        self.worker = None;
        let lang = self.prefs.lang;
        match result {
            Ok(Finished::Scan(_) | Finished::Category(_, _))
                if self.progress.cancelled.load(Ordering::Relaxed) =>
            {
                self.notices = Some(lang.t("已取消本次扫描。", "Scan cancelled.").into());
            }
            Ok(Finished::Scan(Ok(snap))) => {
                let count = snap
                    .projects
                    .iter()
                    .map(|p| p.artifacts.len())
                    .sum::<usize>()
                    + snap.ai_temps.len()
                    + snap.global_caches.len();
                let detail = if lang.is_en() {
                    format!(
                        "{}\n{} · {} · {:.1}s · {} skipped",
                        snap.workspace_root.display(),
                        lang.count_items(count),
                        format_bytes(snap.grand_total_bytes()),
                        snap.scan_duration.as_secs_f64(),
                        snap.skipped_paths
                    )
                } else {
                    format!(
                        "{}\n{} 项候选 · {} · {:.1} 秒 · 跳过 {} 处",
                        snap.workspace_root.display(),
                        count,
                        format_bytes(snap.grand_total_bytes()),
                        snap.scan_duration.as_secs_f64(),
                        snap.skipped_paths
                    )
                };
                self.note(lang.t("扫描完成", "Scan Complete"), detail, false);
                self.notices = (snap.skipped_paths > 0).then(|| {
                    if lang.is_en() {
                        format!(
                            "Scan finished with {} paths skipped or unreadable.",
                            snap.skipped_paths
                        )
                    } else {
                        format!(
                            "扫描已完成，{} 处未能完整读取或校验。",
                            snap.skipped_paths
                        )
                    }
                });
                self.checked_paths.clear();
                self.failed.clear();
                self.browse = Default::default();
                self.tab = if !snap.projects.is_empty() {
                    Tab::Projects
                } else if !snap.ai_temps.is_empty() {
                    Tab::Ai
                } else if !snap.global_caches.is_empty() {
                    Tab::Global
                } else {
                    Tab::Projects
                };
                self.snapshot = Some(snap);
            }
            Ok(Finished::Category(category, Ok(snap))) => {
                self.finish_category(category, snap);
            }
            Ok(Finished::Scan(Err(e)) | Finished::Category(_, Err(e))) => {
                self.note(lang.t("扫描失败", "Scan Failed"), &e, true);
                self.notices = Some(e);
            }
            Ok(Finished::Clean(mut snap, mut report, batch, warning)) => {
                let detail_start = self.records.len();
                let batch_id = batch.id.clone();
                let handled = format_bytes(batch.moved.bytes.saturating_add(batch.deleted.bytes));
                self.history.include(batch);
                if let Some(warning) = warning {
                    self.history_warning = Some(warning);
                }
                self.activity_view = Default::default();
                self.batch_filter = None;
                let summary = if lang.is_en() {
                    format!(
                        "Processed {handled} · {} trashed · {} deleted · {} skipped · {} failed",
                        report.moved.len(),
                        report.deleted.len(),
                        report.skipped.len(),
                        report.failed.len() + report.errors.len()
                    )
                } else {
                    format!(
                        "处理占用 {handled} · 已回收 {} 项 · 永久删除 {} 项 · 跳过 {} 项 · 失败 {} 项",
                        report.moved.len(),
                        report.deleted.len(),
                        report.skipped.len(),
                        report.failed.len() + report.errors.len()
                    )
                };
                let mut removed = HashSet::new();
                for (title, paths) in [
                    (lang.t("已移入回收站", "Moved to Trash"), report.moved),
                    (lang.t("已永久删除", "Permanently Deleted"), report.deleted),
                ] {
                    for path in paths {
                        self.note(title, path.display().to_string(), false);
                        if let Some(record) = self.records.last_mut() {
                            record.trash_location = report.trash_locations.remove(&path);
                        }
                        removed.insert(path);
                    }
                }
                for (path, reason) in report.skipped.into_iter().chain(report.errors) {
                    self.note(
                        lang.t("未完成清理", "Cleanup Skipped"),
                        format!("{}\n{reason}", path.display()),
                        true,
                    );
                    removed.insert(path);
                }
                for failure in report.failed {
                    self.note(
                        lang.t("未能移入回收站", "Could Not Move to Trash"),
                        format!("{}\n{}", failure.path.display(), failure.reason),
                        true,
                    );
                    self.failed.insert(failure.path.clone(), failure);
                }
                self.checked_paths.retain(|p| !removed.contains(p));
                snap.exclude(&removed);
                self.snapshot = Some(*snap);
                self.note(lang.t("清理结果", "Cleanup Summary"), &summary, false);
                for record in &mut self.records[detail_start..] {
                    record.batch_id = Some(batch_id.clone());
                }
                self.notices = (!self.checked_paths.is_empty()).then_some(summary);
                self.tab = if self.checked_paths.is_empty() {
                    Tab::Activity
                } else {
                    Tab::Queue
                };
            }
            Err(_) => {
                let msg = lang.t(
                    "后台任务意外结束。请重新扫描以核对文件现状。",
                    "The background task stopped unexpectedly. Please rescan to verify file status.",
                );
                self.note(lang.t("任务中断", "Task Interrupted"), msg, true);
                self.notices = Some(msg.into());
                self.tab = Tab::Setup;
                if self.snapshot.is_none() {
                    self.checked_paths.clear();
                    self.failed.clear();
                }
            }
        }
    }

    fn picker_results(&mut self, ui: &mut Ui<'_>) {
        if self.tab != Tab::Setup || self.worker.is_some() {
            return;
        }
        match ui.file_dialog_outcome("root-folder") {
            Some(FileDialogOutcome::Chosen([p])) => self.set_root(p.clone()),
            Some(FileDialogOutcome::Unavailable) => self.manual_path = Some(String::new()),
            _ => {}
        }
        match ui.file_dialog_outcome("scratch-folder") {
            Some(FileDialogOutcome::Chosen([p])) => self.set_scratch(p),
            Some(FileDialogOutcome::Unavailable) => self.scratch_input = Some(String::new()),
            _ => {}
        }
        if !ui.is_dialog_open("replace-selection") && !ui.dropped_files().is_empty() {
            match ui.dropped_files() {
                [path] if path.is_dir() => self.set_root(path.clone()),
                _ => {
                    self.notices = Some(
                        self.prefs
                            .lang
                            .t("请拖入一个文件夹。", "Please drop a single folder.")
                            .into(),
                    )
                }
            }
        }
    }

    fn set_root(&mut self, path: PathBuf) {
        if path.is_dir() {
            self.root = Some(path);
            self.notices = None;
            self.manual_path = None;
        } else {
            self.notices = Some(
                self.prefs
                    .lang
                    .t(
                        "这个路径不是可读取的文件夹，请重新选择。",
                        "This path is not a readable folder. Please choose another.",
                    )
                    .into(),
            );
        }
    }
    fn set_scratch(&mut self, path: &Path) {
        match crate::scanner::validate_scratch_dir(path) {
            Ok(p) => {
                self.options.scratch_dir = Some(p);
                self.notices = None;
                self.scratch_input = None;
            }
            Err(e) => {
                self.scratch_input = Some(path.display().to_string());
                self.notices = Some(e);
            }
        }
    }

    fn sidebar(&mut self, ui: &mut Ui<'_>) {
        let pal = self.palette();
        let lang = self.prefs.lang;
        let collapsed = self.prefs.sidebar_collapsed;
        let busy = self.worker.is_some();
        let locked = self
            .worker
            .as_ref()
            .is_some_and(|w| !matches!(w.kind, Job::Category(_)));

        if collapsed {
            // Apple 风格精简图标栏（64px），无文字断行/截断风险
            ui.column()
                .w(64)
                .h_fill()
                .bg(pal.sidebar)
                .py(14)
                .px(10)
                .gap(6)
                .items_center()
                .children(|ui| {
                    ui.column().pb(14).pt(4).center().children(|ui| {
                        mark(ui, 34);
                    });
                    for (tab, icon, disabled) in [
                        (Tab::Setup, Icon::FolderOpen, busy),
                        (Tab::Projects, Icon::Folders, locked),
                        (Tab::Ai, Icon::Sparkle, locked),
                        (Tab::Global, Icon::Database, locked),
                    ] {
                        rail_item(ui, &mut self.tab, tab, icon, tab.label(lang), disabled, pal);
                    }
                    ui.column().w_fill().py(6).children(|ui| ui.separator());
                    for (tab, icon, disabled) in [
                        (Tab::Queue, Icon::ClipboardCheck, busy),
                        (Tab::Activity, Icon::History, locked),
                    ] {
                        rail_item(ui, &mut self.tab, tab, icon, tab.label(lang), disabled, pal);
                    }
                    ui.spacer();
                    rail_item(
                        ui,
                        &mut self.tab,
                        Tab::Settings,
                        Icon::Settings,
                        Tab::Settings.label(lang),
                        false,
                        pal,
                    );
                    ui.column()
                        .pt(4)
                        .center()
                        .children(|ui| {
                            ui.icon(Icon::ShieldCheck)
                                .size(17)
                                .text_color(pal.accent)
                                .tooltip(lang.t("回收站优先", "Trash First"));
                        });
                });
            return;
        }

        // 展开态侧边栏（224px）
        ui.column()
            .w(224)
            .h_fill()
            .bg(pal.sidebar)
            .p(14)
            .gap(4)
            .children(|ui| {
                ui.row()
                    .items_center()
                    .px(6)
                    .pt(8)
                    .pb(20)
                    .gap(10)
                    .children(|ui| {
                        mark(ui, 36);
                        ui.text("Sweeper")
                            .text_size(21)
                            .font_bold()
                            .text_color(pal.ink);
                    });

                ui.sidebar_label(lang.t("工作台", "WORKSPACE"));
                ui.sidebar_item(&mut self.tab, Tab::Setup, Tab::Setup.label(lang))
                    .icon(Icon::FolderOpen)
                    .disabled(busy);

                ui.column()
                    .pt(14)
                    .children(|ui| ui.sidebar_label(lang.t("分类扫描", "CATEGORIES")));
                for (tab, icon) in [
                    (Tab::Projects, Icon::Folders),
                    (Tab::Ai, Icon::Sparkle),
                    (Tab::Global, Icon::Database),
                ] {
                    let item = ui
                        .sidebar_item(&mut self.tab, tab, tab.label(lang))
                        .icon(icon)
                        .disabled(locked);
                    if let Some(s) = &self.snapshot
                        && tab.category().is_some_and(|c| s.has_category(c))
                    {
                        let bytes = match tab {
                            Tab::Projects => s.total_project_bytes,
                            Tab::Ai => s.total_ai_bytes,
                            _ => s.total_global_bytes,
                        };
                        item.badge(format_bytes(bytes));
                    }
                }

                ui.column().pt(12).pb(8).children(|ui| ui.separator());
                ui.sidebar_item(&mut self.tab, Tab::Queue, Tab::Queue.label(lang))
                    .icon(Icon::ClipboardCheck)
                    .badge(self.checked_paths.len())
                    .disabled(busy);
                ui.sidebar_item(&mut self.tab, Tab::Activity, Tab::Activity.label(lang))
                    .icon(Icon::History)
                    .disabled(locked);

                ui.spacer();

                if let Some(s) = &self.snapshot {
                    ui.column()
                        .p(12)
                        .w_fill()
                        .gap(6)
                        .bg(pal.surface)
                        .border(1, pal.line)
                        .rounded(10)
                        .children(|ui| {
                            ui.text(lang.t("当前候选总占用", "Total Candidates"))
                                .text_size(12)
                                .text_color(pal.muted);
                            ui.text(format_bytes(s.grand_total_bytes()))
                                .text_size(19)
                                .font_semibold()
                                .text_color(pal.ink);
                            let bytes = [
                                s.total_project_bytes,
                                s.total_ai_bytes,
                                s.total_global_bytes,
                            ];
                            let total = s.grand_total_bytes();
                            ui.canvas(cpui::Sizing::FILL, 4).paint(|p| {
                                let w = p.size().0;
                                p.rounded(cpui::Rect::new(0., 0., w, 4.), 2., pal.line);
                                if total > 0 {
                                    let mut x = 0.;
                                    for (b, color) in
                                        bytes.into_iter().zip([pal.accent, pal.blue, pal.ochre])
                                    {
                                        if b > 0 {
                                            let width = w * (b as f64 / total as f64) as f32;
                                            p.rounded(
                                                cpui::Rect::new(x, 0., (width - 1.).max(0.), 4.),
                                                2.,
                                                color,
                                            );
                                            x += width;
                                        }
                                    }
                                }
                            });
                        });
                }

                ui.column().pt(6).gap(2).w_fill().children(|ui| {
                    ui.sidebar_item(&mut self.tab, Tab::Settings, Tab::Settings.label(lang))
                        .icon(Icon::Settings);
                    ui.row().items_center().px(8).py(6).gap(8).children(|ui| {
                        ui.icon(Icon::ShieldCheck).size(15).text_color(pal.accent);
                        ui.text(lang.t("回收站优先", "Trash First"))
                            .text_size(12)
                            .text_color(pal.accent)
                            .font_medium();
                    });
                });
            });
    }
}

fn rail_item(
    ui: &mut Ui<'_>,
    current: &mut Tab,
    target: Tab,
    icon: Icon,
    label: &str,
    disabled: bool,
    pal: Palette,
) {
    let active = *current == target;
    let (_, resp) = ui
        .row()
        .size(42, 36)
        .rounded(9)
        .center()
        .bg(if active { pal.accent_tint } else { pal.sidebar })
        .hover(|s| {
            if !disabled && !active {
                s.bg(pal.surface)
            } else {
                s
            }
        })
        .children_with_response(|ui| {
            ui.icon(icon)
                .size(18)
                .text_color(if active { pal.accent } else { pal.muted })
                .tooltip(label);
        });
    if !disabled {
        if resp.hovered() {
            ui.set_cursor(CursorIcon::Pointer);
        }
        if resp.clicked() {
            *current = target;
        }
    }
}

impl App for SweeperApp {
    fn close_requested(&mut self, _window: cpui::Window) -> bool {
        if self
            .worker
            .as_ref()
            .is_some_and(|w| matches!(w.kind, Job::Trash | Job::Delete))
        {
            self.notices = Some(
                self.prefs
                    .lang
                    .t(
                        "正在完成清理并保存记录，完成后即可关闭窗口。",
                        "Finishing cleanup and saving records. You can close once complete.",
                    )
                    .into(),
            );
            return false;
        }
        self.progress.cancelled.store(true, Ordering::Relaxed);
        true
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.poll();
        self.picker_results(ui);
        let pal = self.palette();
        let lang = self.prefs.lang;

        ui.row().fill().gap(0).children(|ui| {
            let current_tab = self.tab;
            self.sidebar(ui);
            if current_tab != self.tab {
                self.notices = None;
            }
            ui.column().w(1).h_fill().bg(pal.line).children(|_| {});
            ui.column().fill().gap(0).bg(pal.paper).children(|ui| {
                // 顶部 Apple 风格标题与面包屑工具栏
                ui.row()
                    .h(48)
                    .w_fill()
                    .items_center()
                    .px(18)
                    .gap(10)
                    .bg(pal.surface)
                    .children(|ui| {
                        // 侧边栏收起/展开切换按钮
                        let (_, toggle_resp) = ui
                            .row()
                            .size(30, 28)
                            .rounded(7)
                            .center()
                            .hover(|s| s.bg(pal.paper))
                            .children_with_response(|ui| {
                                sidebar_toggle_icon(ui, self.prefs.sidebar_collapsed, pal.muted);
                            });
                        if toggle_resp.hovered() {
                            ui.set_cursor(CursorIcon::Pointer);
                        }
                        if toggle_resp.clicked() {
                            self.prefs.sidebar_collapsed = !self.prefs.sidebar_collapsed;
                            self.prefs.save();
                        }

                        ui.column().size(1, 16).bg(pal.line).children(|_| {});

                        ui.icon(Icon::HardDrive).size(15).text_color(pal.muted);
                        ui.text(lang.t("本机", "This Mac"))
                            .text_sm()
                            .text_color(pal.muted);
                        ui.icon(Icon::ChevronRight).size(12).text_color(pal.muted);
                        ui.text(self.tab.label(lang))
                            .text_sm()
                            .font_semibold()
                            .text_color(pal.ink);

                        if let Some(Worker {
                            kind: Job::Category(active),
                            ..
                        }) = &self.worker
                            && self.tab.category() != Some(*active)
                        {
                            ui.spacer();
                            ui.spinner();
                            let cat_label = category::info(*active, lang, pal).1;
                            ui.text(if lang.is_en() {
                                format!("Scanning {cat_label}...")
                            } else {
                                format!("正在扫描 {cat_label}")
                            })
                            .text_sm()
                            .text_color(pal.accent);
                        } else if let Some(category) = self.tab.category()
                            && let Some(p) = self
                                .snapshot
                                .as_ref()
                                .and_then(|s| s.metrics(category))
                                .and_then(|m| m.scratch_dir.as_ref().or(m.workspace.as_ref()))
                        {
                            ui.spacer();
                            ui.text(p.display())
                                .mono()
                                .text_sm()
                                .text_color(pal.muted)
                                .truncate()
                                .tooltip(p.display());
                        }
                    });
                ui.separator();
                if let Some(message) = self.notices.clone() {
                    ui.row()
                        .w_fill()
                        .px(22)
                        .py(6)
                        .items_center()
                        .gap(10)
                        .bg(pal.accent_tint)
                        .children(|ui| {
                            ui.icon(Icon::Info).size(16).text_color(pal.accent);
                            ui.column().w_fill().children(|ui| {
                                ui.text(message).text_sm().text_color(pal.ink);
                            });
                            if ui
                                .button(lang.t("关闭通知", "Dismiss"))
                                .icon(Icon::Close)
                                .icon_only()
                                .tooltip(lang.t("关闭通知", "Dismiss"))
                                .small()
                                .ghost()
                                .clicked()
                            {
                                self.notices = None;
                            }
                        });
                }
                if self
                    .worker
                    .as_ref()
                    .is_some_and(|w| !matches!(w.kind, Job::Category(_)))
                {
                    self.busy_view(ui);
                    return;
                }
                match self.tab {
                    Tab::Setup => self.setup(ui),
                    Tab::Projects | Tab::Ai | Tab::Global => self.browse_view(ui),
                    Tab::Queue => self.queue(ui),
                    Tab::Activity => self.activity(ui),
                    Tab::Settings => self.preferences(ui),
                }
            });
        });
        self.dialogs(ui);
        self.scope_dialog(ui);
    }
}

fn local_parts(time: std::time::SystemTime) -> Option<(i32, i32, i32, i32, i32, i32)> {
    #[cfg(unix)]
    {
        let seconds = time
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs()
            .try_into()
            .ok()?;
        let mut result = std::mem::MaybeUninit::<libc::tm>::uninit();
        if !unsafe { libc::localtime_r(&seconds, result.as_mut_ptr()) }.is_null() {
            let t = unsafe { result.assume_init() };
            return Some((
                t.tm_year + 1900,
                t.tm_mon + 1,
                t.tm_mday,
                t.tm_hour,
                t.tm_min,
                t.tm_sec,
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = time;
    None
}

fn local_time(time: std::time::SystemTime) -> String {
    if let Some((_, _, _, h, m, s)) = local_parts(time) {
        return format!("{h:02}:{m:02}:{s:02}");
    }
    let s = time
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format!("{:02}:{:02} UTC", s / 3600 % 24, s / 60 % 60)
}

fn local_date_time(time: std::time::SystemTime) -> String {
    if let Some((y, mo, d, h, m, _)) = local_parts(time) {
        return format!("{y}-{mo:02}-{d:02}  {h:02}:{m:02}");
    }
    format!(
        "{}  {}",
        crate::model::format_date_ymd(Some(time)),
        local_time(time)
    )
}

pub fn run_gui() -> Result<(), cpui::Error> {
    let prefs = UserPrefs::load();
    let pal = Palette::for_mode(prefs.theme_mode.is_dark());
    let options = Options::new("Sweeper")
        .size(1180, 760)
        .min_size(820, 600)
        .theme(pal.to_theme())
        .appearance(prefs.theme_mode.appearance())
        .locale(prefs.lang.cpui_locale());
    let mut app = SweeperApp {
        prefs,
        ..Default::default()
    };
    match History::load() {
        Ok(history) => {
            app.history = history;
        }
        Err(e) => {
            app.history_warning = Some(if prefs.lang.is_en() {
                format!("History is temporarily unavailable ({e}).")
            } else {
                format!("历史记录暂时无法读取（{e}）。")
            });
        }
    }
    cpui::run(options, app)
}
