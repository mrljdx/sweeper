mod activity;
mod category;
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
use cpui::{App, FileDialogOutcome, IconName as Icon, Options, Ui};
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
}
impl Tab {
    fn label(self) -> &'static str {
        match self {
            Self::Setup => "扫描设置",
            Self::Projects => "项目产物",
            Self::Ai => "AI 临时文件",
            Self::Global => "开发缓存",
            Self::Queue => "清理清单",
            Self::Activity => "操作记录",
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
            let warning = batch
                .save()
                .err()
                .map(|e| format!("本批记录仅在本次运行可用，无法保存到磁盘（{e}）。"));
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
        match result {
            Ok(Finished::Scan(_) | Finished::Category(_, _))
                if self.progress.cancelled.load(Ordering::Relaxed) =>
            {
                self.notices = Some("已取消本次扫描。".into());
            }
            Ok(Finished::Scan(Ok(snap))) => {
                let count = snap
                    .projects
                    .iter()
                    .map(|p| p.artifacts.len())
                    .sum::<usize>()
                    + snap.ai_temps.len()
                    + snap.global_caches.len();
                self.note(
                    "扫描完成",
                    format!(
                        "{}\n{} 项候选 · {} · {:.1} 秒 · 跳过 {} 处",
                        snap.workspace_root.display(),
                        count,
                        format_bytes(snap.grand_total_bytes()),
                        snap.scan_duration.as_secs_f64(),
                        snap.skipped_paths
                    ),
                    false,
                );
                self.notices = (snap.skipped_paths > 0)
                    .then(|| format!("扫描已完成，{} 处未能完整读取或校验。", snap.skipped_paths));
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
                self.note("扫描失败", &e, true);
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
                let summary = format!(
                    "处理占用 {handled} · 已回收 {} 项 · 永久删除 {} 项 · 跳过 {} 项 · 失败 {} 项",
                    report.moved.len(),
                    report.deleted.len(),
                    report.skipped.len(),
                    report.failed.len() + report.errors.len()
                );
                let mut removed = HashSet::new();
                for (title, paths) in [
                    ("已移入回收站", report.moved),
                    ("已永久删除", report.deleted),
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
                    self.note("未完成清理", format!("{}\n{reason}", path.display()), true);
                    // Changed or inaccessible paths require a new scan before another attempt.
                    removed.insert(path);
                }
                for failure in report.failed {
                    self.note(
                        "未能移入回收站",
                        format!("{}\n{}", failure.path.display(), failure.reason),
                        true,
                    );
                    self.failed.insert(failure.path.clone(), failure);
                }
                self.checked_paths.retain(|p| !removed.contains(p));
                snap.exclude(&removed);
                self.snapshot = Some(*snap);
                self.note("清理结果", &summary, false);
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
                let msg = "后台任务意外结束。请重新扫描以核对文件现状。";
                self.note("任务中断", msg, true);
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
                _ => self.notices = Some("请拖入一个文件夹。".into()),
            }
        }
    }

    fn set_root(&mut self, path: PathBuf) {
        if path.is_dir() {
            self.root = Some(path);
            self.notices = None;
            self.manual_path = None;
        } else {
            self.notices = Some("这个路径不是可读取的文件夹，请重新选择。".into());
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

    fn sidebar(&mut self, ui: &mut Ui<'_>, compact: bool) {
        let width = if compact { 164 } else { 204 };
        ui.column()
            .w(width)
            .h_fill()
            .bg(SURFACE)
            .p(14)
            .gap(6)
            .children(|ui| {
                ui.row()
                    .items_center()
                    .px(6)
                    .pt(10)
                    .pb(28)
                    .gap(if compact { 8 } else { 10 })
                    .children(|ui| {
                        mark(ui);
                        ui.text("Sweeper")
                            .text_size(if compact { 20 } else { 23 })
                            .font_bold();
                    });
                let busy = self.worker.is_some();
                let locked = self
                    .worker
                    .as_ref()
                    .is_some_and(|w| !matches!(w.kind, Job::Category(_)));
                ui.sidebar_label("工作台");
                ui.sidebar_item(&mut self.tab, Tab::Setup, Tab::Setup.label())
                    .icon(Icon::Settings)
                    .disabled(busy);
                ui.column()
                    .pt(16)
                    .children(|ui| ui.sidebar_label("分类扫描"));
                for (tab, icon) in [
                    (Tab::Projects, Icon::Folders),
                    (Tab::Ai, Icon::Sparkle),
                    (Tab::Global, Icon::Database),
                ] {
                    let item = ui
                        .sidebar_item(&mut self.tab, tab, tab.label())
                        .icon(icon)
                        .disabled(locked);
                    if !compact
                        && let Some(s) = &self.snapshot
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
                ui.column().pt(14).pb(10).children(|ui| ui.separator());
                ui.sidebar_item(&mut self.tab, Tab::Queue, Tab::Queue.label())
                    .icon(Icon::ClipboardCheck)
                    .badge(self.checked_paths.len())
                    .disabled(busy);
                ui.sidebar_item(&mut self.tab, Tab::Activity, Tab::Activity.label())
                    .icon(Icon::History)
                    .disabled(locked);
                ui.spacer();
                if let Some(s) = &self.snapshot {
                    ui.column()
                        .p(10)
                        .w_fill()
                        .gap(6)
                        .bg(PAPER)
                        .rounded(10)
                        .children(|ui| {
                            ui.text("当前候选总占用").text_sm().muted();
                            ui.text(format_bytes(s.grand_total_bytes()))
                                .text_size(20)
                                .font_semibold();
                            let bytes = [
                                s.total_project_bytes,
                                s.total_ai_bytes,
                                s.total_global_bytes,
                            ];
                            ui.canvas(cpui::Sizing::FILL, 4).paint(|p| {
                                let w = p.size().0;
                                p.rounded(cpui::Rect::new(0., 0., w, 4.), 2., LINE);
                                let mut x = 0.;
                                for (b, color) in bytes.into_iter().zip([GREEN, BLUE, OCHRE]) {
                                    if b > 0 {
                                        let width =
                                            w * (b as f64 / s.grand_total_bytes() as f64) as f32;
                                        p.rounded(
                                            cpui::Rect::new(x, 0., (width - 1.).max(0.), 4.),
                                            2.,
                                            color,
                                        );
                                        x += width;
                                    }
                                }
                            });
                        });
                }
                ui.row().items_center().p(8).gap(8).children(|ui| {
                    ui.icon(Icon::ShieldCheck).size(17).text_color(GREEN);
                    ui.text("回收站优先")
                        .text_size(12)
                        .text_color(GREEN)
                        .font_medium();
                });
            });
    }
}

impl App for SweeperApp {
    fn close_requested(&mut self, _window: cpui::Window) -> bool {
        if self
            .worker
            .as_ref()
            .is_some_and(|w| matches!(w.kind, Job::Trash | Job::Delete))
        {
            self.notices = Some("正在完成清理并保存记录，完成后即可关闭窗口。".into());
            return false;
        }
        self.progress.cancelled.store(true, Ordering::Relaxed);
        true
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.poll();
        self.picker_results(ui);
        let compact = ui.available_width() < 1060.;
        ui.row().fill().gap(0).children(|ui| {
            let current_tab = self.tab;
            self.sidebar(ui, compact);
            if current_tab != self.tab {
                self.notices = None;
            }
            ui.column().w(1).h_fill().bg(LINE).children(|_| {});
            ui.column().fill().gap(0).bg(PAPER).children(|ui| {
                ui.row()
                    .h(48)
                    .w_fill()
                    .items_center()
                    .px(26)
                    .gap(10)
                    .bg(SURFACE)
                    .children(|ui| {
                        ui.icon(Icon::HardDrive).size(15).text_color(MUTED);
                        ui.text("本机").text_sm().muted();
                        ui.icon(Icon::ChevronRight).size(12).text_color(MUTED);
                        ui.text(self.tab.label()).text_sm().font_semibold();
                        if let Some(Worker {
                            kind: Job::Category(active),
                            ..
                        }) = &self.worker
                            && self.tab.category() != Some(*active)
                        {
                            ui.spacer();
                            ui.spinner();
                            ui.text(format!("正在扫描{}", category::info(*active).1))
                                .text_sm()
                                .text_color(GREEN);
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
                                .muted()
                                .truncate()
                                .tooltip(p.display());
                        }
                    });
                ui.separator();
                if let Some(message) = self.notices.clone() {
                    ui.row()
                        .w_fill()
                        .px(22)
                        .py(5)
                        .items_center()
                        .gap(10)
                        .bg(PALE)
                        .children(|ui| {
                            ui.icon(Icon::Info).size(16).text_color(GREEN);
                            ui.column().w_fill().children(|ui| {
                                ui.text(message).text_sm();
                            });
                            if ui
                                .button("关闭通知")
                                .icon(Icon::Close)
                                .icon_only()
                                .tooltip("关闭通知")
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
    let options = Options::new("Sweeper")
        .size(1160, 760)
        .min_size(800, 600)
        .theme(theme())
        .appearance(cpui::Appearance::Light)
        .locale(cpui::Locale::zh_cn());
    let mut app = SweeperApp::default();
    match History::load() {
        Ok(history) => {
            app.history = history;
        }
        Err(e) => app.history_warning = Some(format!("历史记录暂时无法读取（{e}）。")),
    }
    cpui::run(options, app)
}
