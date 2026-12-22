mod activity;
mod ai;
mod category;
mod dev_cache;
mod guard;
mod i18n;
mod prefs;
mod results;
mod review;
mod setup;
mod visual;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::cleaner::{self, CleanupReport, TrashFailure};
use crate::history::{Batch, History, SpaceProbe};
use crate::model::{ScanCategory, ScanSnapshot, format_bytes};
use crate::scanner::{ScanOptions, ScanProgress, scan_all_optional, scan_category_with_options};
use cpui::{App, AppControl, Attention, FileDialogOutcome, IconName as Icon, Options, Ui, Window};
use i18n::Lang;
use prefs::UserPrefs;
use visual::*;

const MAIN_WINDOW: Window = Window::MAIN;

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
enum Tab {
    #[default]
    Setup,
    Projects,
    Ai,
    Global,
    Queue,
    Activity,
    Guard,
    Settings,
}
impl Tab {
    fn label(self, lang: Lang) -> &'static str {
        match self {
            Self::Setup => lang.t("扫描中心", "Scan Center"),
            Self::Projects => lang.t("项目产物", "Projects"),
            Self::Ai => lang.t("AI 缓存", "AI Caches"),
            Self::Global => lang.t("开发缓存", "Dev Caches"),
            Self::Queue => lang.t("待清理", "Review Queue"),
            Self::Activity => lang.t("操作记录", "Activity"),
            Self::Guard => lang.t("实时防护", "Real-time Guard"),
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

struct ScanSummary {
    tab: Tab,
    candidates: usize,
    bytes: u64,
}

impl ScanSummary {
    fn new(snapshot: &ScanSnapshot, categories: &[ScanCategory], tab: Tab) -> Self {
        let (candidates, bytes) = categories
            .iter()
            .flat_map(|&kind| snapshot.entries_in(kind))
            .fold((0, 0u64), |(count, bytes), (_, stamp)| {
                (count + 1, bytes.saturating_add(stamp.size_bytes()))
            });
        Self { tab, candidates, bytes }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum WindowAction {
    None,
    OpenAndFocus,
    Focus,
    Quit,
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
    startup_scan_pending: bool,
    scope_form: Option<category::ScopeForm>,
    history: History,
    history_warning: Option<String>,
    activity_view: activity::ActivityView,
    session_filter: activity::SessionFilter,
    queue_filter: review::QueueFilter,
    queue_query: String,
    batch_filter: Option<String>,
    viewed_batch: Option<String>,
    manual_path: Option<String>,
    auto_scanned_page: Option<ScanCategory>,
    ai_view: ai::AiView,
    last_source: Option<Tab>,
    snapshot: Option<ScanSnapshot>,
    checked_paths: HashSet<PathBuf>,
    browse: results::BrowseState,
    progress: Arc<ScanProgress>,
    worker: Option<Worker>,
    running_in_background: bool,
    quit_requested: bool,
    reopen_requested: Arc<AtomicBool>,
    window_focused: bool,
    attention_pending: bool,
    notifications_prepared: bool,
    notified_tab: Option<Tab>,
    notices: Option<String>,
    records: Vec<Record>,
    failed: HashMap<PathBuf, TrashFailure>,
    detail: Option<(String, String)>,
    gemini_sounds: Vec<crate::gemini_guard::SystemSound>,
    guard: guard::GuardRuntime,
}

impl SweeperApp {
    fn window_options(&self) -> Options {
        Options::new("Sweeper")
            .size(1180, 760)
            .min_size(820, 600)
            .theme(self.palette().to_theme())
            .appearance(self.prefs.theme_mode.appearance())
            .locale(self.prefs.lang.cpui_locale())
    }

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
        self.notified_tab = None;
        self.notices = None;
    }

    pub(super) fn start_scan(&mut self, ui: &mut Ui<'_>) {
        if self.worker.is_some() {
            return;
        }
        let root = self.root.clone();
        if root.is_none() && !self.options.include_ai && !self.options.include_global {
            return;
        }
        let mut options = self.options.clone();
        options.workspace_roots = self.prefs.extra_workspaces.clone();
        options.project_idle_days = self.prefs.project_idle_days;
        self.progress = Arc::new(ScanProgress::default());
        let progress = self.progress.clone();
        self.tab = Tab::Setup;
        self.run_worker(ui, Job::Scan, move || {
            Finished::Scan(scan_all_optional(root.as_deref(), options, progress))
        });
    }

    fn start_clean(&mut self, ui: &mut Ui<'_>, job: Job) {
        if self.worker.is_some() || self.checked_paths.is_empty() {
            return;
        }
        if job == Job::Delete && !self.all_selected_failed() {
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
                    format!(
                        "This batch is only available in this session and could not be saved ({e})."
                    )
                } else {
                    format!("本批记录仅在本次运行可用，无法保存到磁盘（{e}）。")
                }
            });
            Finished::Clean(Box::new(snap), report, batch, warning)
        });
    }

    fn poll(&mut self) -> Option<ScanSummary> {
        let job = self.worker.as_ref()?;
        let result = job.rx.try_recv();
        if matches!(result, Err(mpsc::TryRecvError::Empty)) {
            return None;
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
                let scope_label = if snap.workspace_root.as_os_str().is_empty() {
                    lang.t("本机开发与 AI 缓存", "Local Dev & AI Caches").to_owned()
                } else {
                    snap.workspace_root.display().to_string()
                };
                let detail = if lang.is_en() {
                    format!(
                        "{scope_label}\n{} · {} · {:.1}s · {} skipped",
                        lang.count_items(count),
                        format_bytes(snap.grand_total_bytes()),
                        snap.scan_duration.as_secs_f64(),
                        snap.skipped_paths
                    )
                } else {
                    format!(
                        "{scope_label}\n{} 个条目 · {} · {:.1} 秒 · 跳过 {} 处",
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
                        format!("扫描已完成，{} 处未能完整读取或校验。", snap.skipped_paths)
                    }
                });
                self.checked_paths = snap.safe_default_paths();
                self.failed.clear();
                self.browse = Default::default();
                self.ai_view = Default::default();
                self.tab = Tab::Setup;
                let summary = ScanSummary::new(&snap, &ScanCategory::ALL, self.tab);
                self.snapshot = Some(snap);
                return Some(summary);
            }
            Ok(Finished::Category(category, Ok(snap))) => {
                self.finish_category(category, snap);
                return self.snapshot.as_ref().map(|snapshot| {
                    ScanSummary::new(snapshot, &[category], Tab::from(category))
                });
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
        None
    }

    fn announce_scan(&mut self, summary: ScanSummary, window_open: bool, waker: cpui::Waker) {
        self.tab = summary.tab;
        self.notified_tab = Some(summary.tab);
        self.attention_pending = window_open;
        crate::notify::scan_complete(
            self.prefs.lang.is_en(),
            summary.candidates,
            summary.bytes,
            Arc::clone(&self.reopen_requested),
            waker,
        );
    }

    fn main_window_focused(&self) -> bool {
        // A worker wake can arrive before cpui draws the frame for a focus change.
        #[cfg(target_os = "macos")]
        if let Some(main) = objc2::MainThreadMarker::new() {
            let app = objc2_app_kit::NSApplication::sharedApplication(main);
            return app.isActive() && app.keyWindow().is_some();
        }
        self.window_focused
    }

    fn window_action(&mut self, closed: bool, dock_reopened: bool) -> WindowAction {
        let notification_clicked = self.reopen_requested.swap(false, Ordering::AcqRel);
        if closed && self.quit_requested && self.worker.is_none() {
            return WindowAction::Quit;
        }
        // run_in_background starts without a window. After a scan close, only
        // an explicit activation should create another one.
        if !(dock_reopened || notification_clicked || (closed && !self.running_in_background)) {
            return WindowAction::None;
        }
        if let Some(Job::Category(category)) = self.worker.as_ref().map(|w| w.kind) {
            self.tab = Tab::from(category);
        } else if let Some(tab) = self.notified_tab.take() {
            self.tab = tab;
        }
        self.running_in_background = false;
        if closed { WindowAction::OpenAndFocus } else { WindowAction::Focus }
    }

    fn picker_results(&mut self, ui: &mut Ui<'_>) {
        if self.tab != Tab::Setup || self.worker.is_some() {
            return;
        }
        let mut changed = false;
        match ui.file_dialog_outcome("root-folder") {
            Some(FileDialogOutcome::Chosen([p])) => changed = self.set_root(p.clone()),
            Some(FileDialogOutcome::Unavailable) => self.manual_path = Some(String::new()),
            _ => {}
        }
        if let Some(FileDialogOutcome::Chosen([p])) = ui.file_dialog_outcome("add-extra-workspace")
            && p.is_dir()
        {
            if self.root.is_none() {
                changed = self.set_root(p.clone());
            } else if self.root.as_ref() != Some(p) && !self.prefs.extra_workspaces.contains(p) {
                self.prefs.extra_workspaces.push(p.clone());
                self.save_preferences();
                changed = true;
            }
        }
        if !ui.is_dialog_open("replace-selection") && !ui.dropped_files().is_empty() {
            match ui.dropped_files() {
                [path] if path.is_dir() => changed = self.set_root(path.clone()),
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
        if changed {
            self.start_scan(ui);
        }
    }

    pub(super) fn set_root(&mut self, path: PathBuf) -> bool {
        if path.is_dir() {
            self.root = Some(path.clone());
            if self.prefs.last_workspace.as_ref() != Some(&path) {
                self.prefs.last_workspace = Some(path);
                self.save_preferences();
            }
            self.notices = None;
            self.manual_path = None;
            true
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
            false
        }
    }
    fn sidebar(&mut self, ui: &mut Ui<'_>) {
        let pal = self.palette();
        let lang = self.prefs.lang;
        let compact = self.prefs.sidebar_collapsed;
        ui.column()
            .w(if compact { 60 } else { 210 })
            .h_fill()
            .bg(pal.sidebar)
            .px(if compact { 9 } else { 12 })
            .py(14)
            .gap(4)
            .children(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .px(if compact { 4 } else { 6 })
                    .pb(14)
                    .gap(9)
                    .children(|ui| {
                        mark(ui, 34);
                        if !compact {
                            ui.text("Sweeper")
                                .text_size(21)
                                .font_bold()
                                .text_color(pal.ink);
                        }
                    });
                self.nav_item(ui, Tab::Setup, Icon::HardDrive);
                for (group, items) in [
                    (
                        lang.t("扫描来源", "Scan sources"),
                        &[
                            (Tab::Projects, Icon::Folders),
                            (Tab::Global, Icon::Database),
                            (Tab::Ai, Icon::Sparkle),
                        ][..],
                    ),
                    (
                        lang.t("清理管理", "Cleanup"),
                        &[
                            (Tab::Queue, Icon::ClipboardCheck),
                            (Tab::Activity, Icon::History),
                        ][..],
                    ),
                    (
                        lang.t("后台守护", "Background Guard"),
                        &[(Tab::Guard, Icon::ShieldCheck)][..],
                    ),
                ] {
                    ui.column()
                        .w_fill()
                        .pt(if compact { 6 } else { 10 })
                        .pb(2)
                        .children(|ui| {
                            if compact {
                                ui.separator();
                            } else {
                                ui.sidebar_label(group);
                            }
                        });
                    for &(tab, icon) in items {
                        self.nav_item(ui, tab, icon);
                    }
                }
                ui.spacer();
                if !compact && let Some(s) = &self.snapshot {
                    ui.column()
                        .p(11)
                        .w_fill()
                        .gap(6)
                        .bg(pal.surface)
                        .border(1, pal.line)
                        .rounded(9)
                        .children(|ui| {
                            ui.text(lang.t("已识别文件占用", "Measured disk usage"))
                                .text_size(12)
                                .text_color(pal.muted);
                            let total = s.grand_total_bytes();
                            ui.text(format_bytes(total))
                                .text_size(19)
                                .font_semibold()
                                .text_color(pal.ink);
                            ui.canvas(cpui::Sizing::FILL, 4).paint(|p| {
                                let w = p.size().0;
                                p.rounded(cpui::Rect::new(0., 0., w, 4.), 2., pal.line);
                                if total > 0 {
                                    let mut x = 0.;
                                    for (bytes, color) in [
                                        (s.total_project_bytes, pal.accent),
                                        (s.total_global_bytes, pal.ochre),
                                        (s.total_ai_bytes, pal.blue),
                                    ] {
                                        let width = w * (bytes as f64 / total as f64) as f32;
                                        if width > 1. {
                                            p.rounded(
                                                cpui::Rect::new(x, 0., width - 1., 4.),
                                                2.,
                                                color,
                                            );
                                        }
                                        x += width;
                                    }
                                }
                            });
                        });
                }
                ui.column().w_fill().py(5).children(|ui| ui.separator());
                self.nav_item(ui, Tab::Settings, Icon::Settings);
            });
    }

    fn nav_item(&mut self, ui: &mut Ui<'_>, tab: Tab, icon: Icon) {
        let label = tab.label(self.prefs.lang);
        let disabled = self.worker.as_ref().is_some_and(|w| {
            !matches!(w.kind, Job::Category(_)) || matches!(tab, Tab::Setup | Tab::Queue)
        });
        if self.prefs.sidebar_collapsed {
            let item = ui
                .button(label)
                .icon(icon)
                .icon_only()
                .tooltip(label)
                .aria_label(label)
                .disabled(disabled);
            let selected = self.tab == tab;
            if (if selected {
                item.outline()
            } else {
                item.ghost()
            })
            .clicked()
            {
                self.tab = tab;
            }
            return;
        }
        let guard_badge =
            (tab == Tab::Guard).then(|| self.guard_sidebar_badge(self.prefs.lang).0);
        let item = ui
            .sidebar_item(&mut self.tab, tab, label)
            .icon(icon)
            .disabled(disabled);
        if tab == Tab::Queue && !self.checked_paths.is_empty() {
            item.badge(self.checked_paths.len());
        } else if let Some(badge) = guard_badge {
            item.badge(badge);
        } else if let Some(s) = &self.snapshot
            && tab.category().is_some_and(|c| s.has_category(c))
        {
            let bytes = match tab {
                Tab::Projects => s.total_project_bytes,
                Tab::Global => s.total_global_bytes,
                _ => s.total_ai_bytes,
            };
            item.badge(format_bytes(bytes));
        }
    }
}

impl App for SweeperApp {
    fn close_requested(&mut self, _window: Window) -> bool {
        match self.worker.as_ref().map(|w| w.kind) {
            Some(Job::Trash | Job::Delete) => {
                self.notices = Some(
                    self.prefs.lang.t(
                        "正在完成清理并保存记录，完成后即可关闭窗口。",
                        "Finishing cleanup and saving records. You can close once complete.",
                    )
                    .into(),
                );
                false
            }
            Some(Job::Scan | Job::Category(_)) => {
                self.running_in_background = true;
                true
            }
            None => {
                self.quit_requested = true;
                true
            }
        }
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        if !self.notifications_prepared {
            self.notifications_prepared = true;
            crate::notify::prepare(Arc::clone(&self.reopen_requested), app.waker());
        }
        self.poll_guard();
        let closed = app.windows().is_empty();
        if let Some(summary) = self.poll() && (closed || !self.main_window_focused()) {
            self.announce_scan(summary, !closed, app.waker());
        }
        match self.window_action(closed, app.reopened()) {
            WindowAction::OpenAndFocus => {
                app.open_window(MAIN_WINDOW, self.window_options());
                app.focus_window(MAIN_WINDOW);
                crate::notify::activate_app();
            }
            WindowAction::Focus => {
                app.focus_window(MAIN_WINDOW);
                crate::notify::activate_app();
            }
            WindowAction::Quit => app.quit(),
            WindowAction::None => {}
        }
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        let prev_focused = self.window_focused;
        self.window_focused = ui.window_focused();
        let gained_focus = !prev_focused && self.window_focused;
        self.poll_guard();
        self.maybe_probe_guard_on_startup_or_focus(ui, gained_focus);
        if let Some(summary) = self.poll() && !self.window_focused {
            self.announce_scan(summary, true, ui.waker());
        }
        if std::mem::take(&mut self.attention_pending) && !self.window_focused {
            ui.request_attention(Attention::Informational);
        }
        self.picker_results(ui);
        if std::mem::take(&mut self.startup_scan_pending) && self.worker.is_none() {
            self.start_scan(ui);
        }
        let pal = self.palette();
        let lang = self.prefs.lang;

        ui.row().fill().gap(0).children(|ui| {
            let current_tab = self.tab;
            self.sidebar(ui);
            if current_tab != self.tab {
                self.notices = None;
            }
            self.discover_visible_source(ui);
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
                        let toggle = if self.prefs.sidebar_collapsed {
                            lang.t("展开侧栏", "Expand sidebar")
                        } else {
                            lang.t("收起侧栏", "Collapse sidebar")
                        };
                        if ui
                            .button(toggle)
                            .small()
                            .ghost()
                            .icon(Icon::Sidebar)
                            .icon_only()
                            .tooltip(toggle)
                            .clicked()
                        {
                            self.prefs.sidebar_collapsed = !self.prefs.sidebar_collapsed;
                            self.save_preferences();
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
                                .and_then(|m| m.workspace.as_ref())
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
                    .is_some_and(|w| match w.kind {
                        Job::Category(category) => self.tab.category() == Some(category),
                        _ => true,
                    })
                {
                    self.busy_view(ui);
                    return;
                }
                match self.tab {
                    Tab::Setup => self.setup(ui),
                    Tab::Projects | Tab::Ai | Tab::Global => self.browse_view(ui),
                    Tab::Queue => self.queue(ui),
                    Tab::Activity => self.activity(ui),
                    Tab::Guard => self.guard_center(ui),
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
    let lang = prefs.lang;
    let auto_scan = prefs.auto_scan_on_launch;
    let root = prefs.resolved_workspace();
    let extra_workspaces = prefs.extra_workspaces.clone();
    let project_idle_days = prefs.project_idle_days;
    let mut app = SweeperApp {
        prefs,
        root,
        options: ScanOptions {
            include_ai: true,
            include_global: true,
            workspace_roots: extra_workspaces,
            project_idle_days,
        },
        startup_scan_pending: auto_scan,
        gemini_sounds: crate::gemini_guard::sounds::list_system_sounds(),
        ..Default::default()
    };
    match History::load() {
        Ok(history) => {
            app.history = history;
        }
        Err(e) => {
            app.history_warning = Some(if lang.is_en() {
                format!("History is temporarily unavailable ({e}).")
            } else {
                format!("历史记录暂时无法读取（{e}）。")
            });
        }
    }
    cpui::run_in_background(app.window_options(), app)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_worker(kind: Job) -> Worker {
        let (_tx, rx) = mpsc::channel();
        Worker {
            kind,
            rx,
            started: Instant::now(),
        }
    }

    #[test]
    fn initial_launch_opens_main_window_and_idle_close_quits() {
        let mut app = SweeperApp::default();
        assert_eq!(app.window_action(true, false), WindowAction::OpenAndFocus);
        assert!(app.close_requested(MAIN_WINDOW));
        assert!(app.quit_requested);
        assert_eq!(app.window_action(true, false), WindowAction::Quit);
    }

    #[test]
    fn closing_during_scan_continues_in_background_and_reopens_to_results() {
        let mut app = SweeperApp {
            worker: Some(dummy_worker(Job::Scan)),
            ..Default::default()
        };
        assert!(app.close_requested(MAIN_WINDOW));
        assert!(!app.progress.cancelled.load(Ordering::Relaxed));
        assert!(app.running_in_background);
        assert!(!app.quit_requested);
        assert_eq!(app.window_action(true, false), WindowAction::None);

        // Scan completes in background: process stays alive waiting for user to reopen.
        app.worker = None;
        app.notified_tab = Some(Tab::Projects);
        assert_eq!(app.window_action(true, false), WindowAction::None);

        // Reopening from Dock opens main window directly on the results tab.
        assert_eq!(app.window_action(true, true), WindowAction::OpenAndFocus);
        assert!(!app.running_in_background);
        assert!(matches!(app.tab, Tab::Projects));

        // Closing again while idle exits cleanly.
        assert!(app.close_requested(MAIN_WINDOW));
        assert_eq!(app.window_action(true, false), WindowAction::Quit);
    }

    #[test]
    fn closing_during_cleanup_is_blocked_with_notice() {
        let mut app = SweeperApp {
            worker: Some(dummy_worker(Job::Trash)),
            ..Default::default()
        };
        assert!(!app.close_requested(MAIN_WINDOW));
        assert!(app.notices.is_some());
        assert!(!app.running_in_background);
        assert!(!app.quit_requested);
    }
}
