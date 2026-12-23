use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

static GUARD_OP_MUTEX: Mutex<()> = Mutex::new(());

use cpui::{Color, IconName as Icon, Ui};

#[cfg(not(test))]
use crate::gemini_guard::{backup, events, launchd::DaemonKind};
use crate::gemini_guard::{
    BackupStats, DaemonHealthState, GeminiNotifyConfig, GeminiTaskInfo, GeminiTaskSlot, GuardEvent,
    GuardEventAction, TaskBackupStatus, WatchedRootSummary,
    launchd::{self, BACKUP_LABEL, NOTIFY_LABEL},
    notify::{NotifyEvent, in_quiet_hours_now, is_valid_quiet_hours},
    sounds::{list_system_sounds, preview_sound},
};
use crate::model::format_bytes;

use super::i18n::Lang;
use super::prefs::{prettify_home_path, reveal_in_finder};
use super::visual::{Palette, tile};
use super::{SweeperApp, local_date_time, local_time};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum GuardDetailTab {
    #[default]
    Sessions,
    Events,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum SessionFilter {
    #[default]
    All,
    Locked,
    Whitelisted,
}

#[derive(Clone, Debug, Default)]
pub(super) struct GuardSnapshot {
    pub(super) backup_health: DaemonHealthState,
    pub(super) notify_health: DaemonHealthState,
    pub(super) backup_stats: BackupStats,
    pub(super) tasks: Vec<GeminiTaskInfo>,
    pub(super) watched_roots: Vec<WatchedRootSummary>,
    pub(super) events: Vec<GuardEvent>,
    pub(super) reclaimed_total: u64,
    pub(super) intercept_count: usize,
    pub(super) helper_version: String,
    pub(super) probed_once: bool,
}

impl GuardSnapshot {
    pub(super) fn any_anomaly(&self) -> bool {
        self.backup_health.is_anomalous() || self.notify_health.is_anomalous()
    }

    pub(super) fn any_btm_disabled(&self) -> bool {
        self.backup_health.is_btm_disabled() || self.notify_health.is_btm_disabled()
    }

    pub(super) fn any_unloaded_or_tampered(&self) -> bool {
        matches!(self.backup_health, DaemonHealthState::UnloadedOrTampered { .. })
            || matches!(self.notify_health, DaemonHealthState::UnloadedOrTampered { .. })
    }

    pub(super) fn any_syncing(&self) -> bool {
        matches!(self.backup_health, DaemonHealthState::UpgradeSyncing)
            || matches!(self.notify_health, DaemonHealthState::UpgradeSyncing)
    }
}

pub(super) struct GuardUpdate {
    pub(super) snapshot: GuardSnapshot,
    pub(super) adopted_backup_intent: Option<bool>,
    pub(super) adopted_notify_intent: Option<bool>,
    pub(super) notice: Option<String>,
}

#[derive(Default)]
pub(super) struct GuardRuntime {
    pub(super) snapshot: GuardSnapshot,
    pub(super) busy: bool,
    rx: Option<mpsc::Receiver<GuardUpdate>>,
    pub(super) last_probe: Option<Instant>,
    pub(super) retry_probe_at: Option<Instant>,
    pub(super) active_tab: GuardDetailTab,
    pub(super) session_filter: SessionFilter,
    pub(super) session_query: String,
}

#[cfg(not(test))]
fn build_snapshot(
    backup_intent: Option<bool>,
    notify_intent: Option<bool>,
    whitelist: &BTreeSet<String>,
) -> GuardSnapshot {
    let tasks_dir = backup::default_tasks_dir();
    let backup_health = launchd::probe_health(
        DaemonKind::BackupResident,
        BACKUP_LABEL,
        backup_intent,
        tasks_dir.as_deref(),
    );
    let notify_health = launchd::probe_health(
        DaemonKind::NotifyKeepAlive,
        NOTIFY_LABEL,
        notify_intent,
        None,
    );
    let (backup_stats, tasks, watched_roots) = tasks_dir
        .as_deref()
        .map(|d| backup::inspect_tasks(d, whitelist))
        .unwrap_or_default();
    let evs = events::load_events_default();
    let (reclaimed_total, intercept_count) = events::summarize_events(&evs);
    let helper_version = launchd::read_staged_helper_version()
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());

    GuardSnapshot {
        backup_health,
        notify_health,
        backup_stats,
        tasks,
        watched_roots,
        events: evs,
        reclaimed_total,
        intercept_count,
        helper_version,
        probed_once: true,
    }
}

#[cfg(test)]
fn build_snapshot(
    backup_intent: Option<bool>,
    notify_intent: Option<bool>,
    _whitelist: &BTreeSet<String>,
) -> GuardSnapshot {
    GuardSnapshot {
        backup_health: if backup_intent.unwrap_or(true) {
            DaemonHealthState::HealthyRunning { pid: 1000 }
        } else {
            DaemonHealthState::StoppedByUser
        },
        notify_health: if notify_intent.unwrap_or(false) {
            DaemonHealthState::HealthyRunning { pid: 1001 }
        } else {
            DaemonHealthState::StoppedByUser
        },
        helper_version: env!("CARGO_PKG_VERSION").to_owned(),
        probed_once: true,
        ..Default::default()
    }
}

#[cfg(not(test))]
fn run_startup_reconcile(
    backup_intent: Option<bool>,
    backup_lock: bool,
    notify_cfg: GeminiNotifyConfig,
    notify_intent: Option<bool>,
    whitelist: BTreeSet<String>,
) -> GuardUpdate {
    let tasks_dir = backup::default_tasks_dir();
    let backup_probe = launchd::probe_daemon(
        DaemonKind::BackupResident,
        BACKUP_LABEL,
        tasks_dir.as_deref(),
    );
    let backup_plan =
        launchd::plan_reconciliation(DaemonKind::BackupResident, backup_intent, true, &backup_probe);

    let mut effective_backup_intent = backup_intent;
    if let Some(adopted) = backup_plan.adopted_intent {
        effective_backup_intent = Some(adopted);
    }

    let mut healed_any = false;
    if backup_plan.should_install_or_upgrade
        && let Some(dir) = tasks_dir.as_deref()
        && launchd::sync_backup_agent(true, backup_lock, dir).is_ok()
    {
        healed_any = true;
        if backup_plan.should_run_intercept {
            let _ = backup::run_intercept_with_whitelist(dir, backup_lock, false, &whitelist, true);
        }
    }

    let notify_probe = launchd::probe_daemon(DaemonKind::NotifyKeepAlive, NOTIFY_LABEL, None);
    let notify_plan = launchd::plan_reconciliation(
        DaemonKind::NotifyKeepAlive,
        notify_intent,
        false,
        &notify_probe,
    );
    let mut effective_notify_intent = notify_intent;
    if let Some(adopted) = notify_plan.adopted_intent {
        effective_notify_intent = Some(adopted);
    }
    if notify_plan.should_install_or_upgrade
        && let Some(cfg_path) = GeminiNotifyConfig::default_config_path()
    {
        let mut synced_cfg = notify_cfg;
        synced_cfg.enabled = true;
        let _ = synced_cfg.save(&cfg_path);
        if launchd::sync_notify_agent(true, &cfg_path).is_ok() {
            healed_any = true;
        }
    }

    if healed_any {
        events::append_events_default(&[GuardEvent::now(
            "system",
            "launchd",
            GuardEventAction::DaemonHealed,
            0,
        )]);
    }

    let snapshot = build_snapshot(effective_backup_intent, effective_notify_intent, &whitelist);
    GuardUpdate {
        snapshot,
        adopted_backup_intent: backup_plan.adopted_intent,
        adopted_notify_intent: notify_plan.adopted_intent,
        notice: None,
    }
}

#[cfg(test)]
fn run_startup_reconcile(
    backup_intent: Option<bool>,
    _backup_lock: bool,
    _notify_cfg: GeminiNotifyConfig,
    notify_intent: Option<bool>,
    whitelist: BTreeSet<String>,
) -> GuardUpdate {
    GuardUpdate {
        snapshot: build_snapshot(backup_intent, notify_intent, &whitelist),
        adopted_backup_intent: None,
        adopted_notify_intent: None,
        notice: None,
    }
}

impl SweeperApp {
    pub(super) fn poll_guard(&mut self) {
        let Some(rx) = self.guard.rx.as_ref() else {
            return;
        };
        let res = rx.try_recv();
        if matches!(res, Err(mpsc::TryRecvError::Empty)) {
            return;
        }
        self.guard.rx = None;
        self.guard.busy = false;
        self.guard.last_probe = Some(Instant::now());

        if let Ok(update) = res {
            self.guard.snapshot = update.snapshot;
            self.guard.retry_probe_at = if self.guard.snapshot.any_syncing() {
                Some(Instant::now() + Duration::from_millis(1_200))
            } else {
                None
            };
            let mut prefs_changed = false;
            if let Some(adopted) = update.adopted_backup_intent
                && self.prefs.gemini_backup_intent != Some(adopted)
            {
                self.prefs.set_backup_enabled(adopted);
                prefs_changed = true;
            }
            if let Some(adopted) = update.adopted_notify_intent
                && self.prefs.gemini_notify_intent != Some(adopted)
            {
                self.prefs.set_notify_enabled(adopted);
                prefs_changed = true;
            }
            if prefs_changed {
                self.save_preferences();
            }
            if let Some(msg) = update.notice {
                self.notices = Some(msg);
            }
        }
    }

    fn spawn_guard_job(
        &mut self,
        ui: &mut Ui<'_>,
        task: impl FnOnce() -> GuardUpdate + Send + 'static,
    ) {
        let (tx, rx) = mpsc::channel();
        let waker = ui.waker();
        self.guard.rx = Some(rx);
        self.guard.busy = true;
        thread::spawn(move || {
            // Serialize launchctl mutations so concurrent UI actions never interleave
            // bootout/bootstrap calls.
            let _guard = GUARD_OP_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task));
            let need_delayed_wake = outcome
                .as_ref()
                .ok()
                .is_some_and(|u| u.snapshot.any_syncing());
            if let Ok(update) = outcome {
                let _ = tx.send(update);
            }
            drop(tx);
            waker.wake();
            if need_delayed_wake {
                let waker2 = waker;
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(1_250));
                    waker2.wake();
                });
            }
        });
    }

    pub(super) fn maybe_probe_guard_on_startup_or_focus(&mut self, ui: &mut Ui<'_>, gained_focus: bool) {
        if self.guard.busy {
            return;
        }
        if !self.guard.snapshot.probed_once {
            self.request_guard_probe(ui, true);
            return;
        }
        if let Some(retry_at) = self.guard.retry_probe_at
            && Instant::now() >= retry_at
        {
            self.guard.retry_probe_at = None;
            self.request_guard_probe(ui, false);
            return;
        }
        if gained_focus {
            let stale = self
                .guard
                .last_probe
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(2));
            if stale {
                self.request_guard_probe(ui, false);
            }
        }
    }

    pub(super) fn request_guard_probe(&mut self, ui: &mut Ui<'_>, reconcile: bool) {
        if self.guard.busy {
            return;
        }
        let backup_intent = self.prefs.gemini_backup_intent;
        let backup_lock = self.prefs.gemini_backup_lock;
        let notify_cfg = self.prefs.gemini_notify.clone();
        let notify_intent = self.prefs.gemini_notify_intent;
        let whitelist = self.prefs.whitelisted_tasks.clone();
        self.spawn_guard_job(ui, move || {
            if reconcile {
                run_startup_reconcile(
                    backup_intent,
                    backup_lock,
                    notify_cfg,
                    notify_intent,
                    whitelist,
                )
            } else {
                GuardUpdate {
                    snapshot: build_snapshot(backup_intent, notify_intent, &whitelist),
                    adopted_backup_intent: None,
                    adopted_notify_intent: None,
                    notice: None,
                }
            }
        });
    }

    pub(super) fn request_guard_heal(&mut self, ui: &mut Ui<'_>) {
        let backup_enabled = self.prefs.gemini_backup_enabled();
        let backup_lock = self.prefs.gemini_backup_lock;
        let notify_cfg = self.prefs.gemini_notify.clone();
        let notify_enabled = self.prefs.gemini_notify_enabled();
        let whitelist = self.prefs.whitelisted_tasks.clone();
        let lang = self.prefs.lang;

        self.spawn_guard_job(ui, move || {
            #[cfg(not(test))]
            let notice = {
                let mut errs = Vec::new();
                if backup_enabled && let Some(dir) = backup::default_tasks_dir() {
                    if let Err(e) = launchd::sync_backup_agent(true, backup_lock, &dir) {
                        errs.push(format!("backup: {e}"));
                    } else {
                        let _ = backup::run_intercept_with_whitelist(
                            &dir,
                            backup_lock,
                            false,
                            &whitelist,
                            true,
                        );
                    }
                }
                if notify_enabled && let Some(cfg_path) = GeminiNotifyConfig::default_config_path() {
                    let _ = notify_cfg.save(&cfg_path);
                    if let Err(e) = launchd::sync_notify_agent(true, &cfg_path) {
                        errs.push(format!("notify: {e}"));
                    }
                }
                if errs.is_empty() {
                    events::append_events_default(&[GuardEvent::now(
                        "system",
                        "launchd",
                        GuardEventAction::DaemonHealed,
                        0,
                    )]);
                    Some(
                        lang.t(
                            "守护服务已完成自愈与热重载。",
                            "Background daemons repaired and reloaded.",
                        )
                        .to_owned(),
                    )
                } else {
                    Some(format!(
                        "{} · {}",
                        lang.t("部分守护服务修复失败", "Some daemons failed to repair"),
                        errs.join("; ")
                    ))
                }
            };
            #[cfg(test)]
            let notice = {
                let _ = (backup_lock, notify_cfg, lang);
                None
            };

            let snapshot = build_snapshot(Some(backup_enabled), Some(notify_enabled), &whitelist);
            GuardUpdate {
                snapshot,
                adopted_backup_intent: None,
                adopted_notify_intent: None,
                notice,
            }
        });
    }

    pub(super) fn request_backup_apply(&mut self, ui: &mut Ui<'_>, run_now: bool) {
        let enabled = self.prefs.gemini_backup_enabled();
        let lock = self.prefs.gemini_backup_lock;
        let notify_intent = self.prefs.gemini_notify_intent;
        let whitelist = self.prefs.whitelisted_tasks.clone();
        let lang = self.prefs.lang;

        self.spawn_guard_job(ui, move || {
            #[cfg(not(test))]
            let notice = {
                let mut msg = None;
                if let Some(dir) = backup::default_tasks_dir() {
                    if let Err(e) = launchd::sync_backup_agent(enabled, lock, &dir) {
                        msg = Some(format!(
                            "{} · {e}",
                            lang.t(
                                "更新 Gemini 备份拦截服务失败",
                                "Failed to update Gemini backup guard"
                            )
                        ));
                    } else if run_now && enabled {
                        match backup::run_intercept_with_whitelist(
                            &dir,
                            lock,
                            false,
                            &whitelist,
                            true,
                        ) {
                            Ok(s) => {
                                msg = Some(if lang.is_en() {
                                    format!(
                                        "Gemini backup guard active: {} preblocked, {} converted, {} already protected.",
                                        s.preblocked, s.converted, s.already
                                    )
                                } else {
                                    format!(
                                        "Gemini 备份拦截已生效：提前占位 {}，清理转换 {}，已保护 {}。",
                                        s.preblocked, s.converted, s.already
                                    )
                                });
                            }
                            Err(e) => {
                                msg = Some(format!(
                                    "{} · {e}",
                                    lang.t("执行备份拦截失败", "Failed to run backup interception")
                                ));
                            }
                        }
                    }
                }
                msg
            };
            #[cfg(test)]
            let notice = {
                let _ = (run_now, lock, lang);
                None
            };

            GuardUpdate {
                snapshot: build_snapshot(Some(enabled), notify_intent, &whitelist),
                adopted_backup_intent: None,
                adopted_notify_intent: None,
                notice,
            }
        });
    }

    pub(super) fn request_backup_disable(&mut self, ui: &mut Ui<'_>) {
        self.prefs.set_backup_enabled(false);
        self.save_preferences();

        let notify_intent = self.prefs.gemini_notify_intent;
        let whitelist = self.prefs.whitelisted_tasks.clone();
        let lang = self.prefs.lang;

        self.spawn_guard_job(ui, move || {
            #[cfg(not(test))]
            let notice = {
                if let Some(dir) = backup::default_tasks_dir() {
                    if let Err(e) = launchd::sync_backup_agent(false, false, &dir) {
                        Some(format!(
                            "{} · {e}",
                            lang.t("卸载备份拦截服务失败", "Failed to unload backup guard")
                        ))
                    } else {
                        match backup::run_restore(&dir, false) {
                            Ok(summary) => Some(if lang.is_en() {
                                format!(
                                    "Gemini backup guard disabled. Removed {} placeholder(s) to restore default backup behavior.",
                                    summary.restored
                                )
                            } else {
                                format!(
                                    "已关闭 Gemini 备份拦截，并移除 {} 个占位文件以恢复默认备份能力。",
                                    summary.restored
                                )
                            }),
                            Err(e) => Some(format!(
                                "{} · {e}",
                                lang.t(
                                    "恢复默认备份占位失败",
                                    "Failed to remove backup placeholders"
                                )
                            )),
                        }
                    }
                } else {
                    None
                }
            };
            #[cfg(test)]
            let notice = {
                let _ = lang;
                None
            };

            GuardUpdate {
                snapshot: build_snapshot(Some(false), notify_intent, &whitelist),
                adopted_backup_intent: None,
                adopted_notify_intent: None,
                notice,
            }
        });
    }

    pub(super) fn request_notify_apply(&mut self, ui: &mut Ui<'_>, sync_agent: bool) {
        let cfg = self.prefs.gemini_notify.clone();
        let backup_intent = self.prefs.gemini_backup_intent;
        let whitelist = self.prefs.whitelisted_tasks.clone();
        let lang = self.prefs.lang;

        self.spawn_guard_job(ui, move || {
            #[cfg(not(test))]
            let notice = {
                let mut msg = None;
                if let Some(cfg_path) = GeminiNotifyConfig::default_config_path() {
                    if let Err(e) = cfg.save(&cfg_path) {
                        msg = Some(format!(
                            "{} · {e}",
                            lang.t("保存 Gemini 提醒配置失败", "Failed to save Gemini Notify config")
                        ));
                    } else if sync_agent
                        && let Err(e) = launchd::sync_notify_agent(cfg.enabled, &cfg_path)
                    {
                        msg = Some(format!(
                            "{} · {e}",
                            lang.t(
                                "更新 Gemini 提醒后台服务失败",
                                "Failed to update Gemini Notify agent"
                            )
                        ));
                    }
                }
                msg
            };
            #[cfg(test)]
            let notice = {
                let _ = (sync_agent, lang);
                None
            };

            GuardUpdate {
                snapshot: build_snapshot(backup_intent, Some(cfg.enabled), &whitelist),
                adopted_backup_intent: None,
                adopted_notify_intent: None,
                notice,
            }
        });
    }

    fn request_task_whitelist_toggle(
        &mut self,
        ui: &mut Ui<'_>,
        task: &GeminiTaskInfo,
        whitelist_task: bool,
    ) {
        if whitelist_task {
            self.prefs.whitelisted_tasks.insert(task.key.clone());
        } else {
            self.prefs.whitelisted_tasks.remove(&task.key);
            self.prefs.whitelisted_tasks.remove(&task.task_id);
        }
        self.save_preferences();

        let task_path = task.path.clone();
        let slot_name = task.slot.event_slot_name();
        let task_id = task.task_id.clone();
        let lock = self.prefs.gemini_backup_lock;
        let backup_intent = self.prefs.gemini_backup_intent;
        let notify_intent = self.prefs.gemini_notify_intent;
        let whitelist = self.prefs.whitelisted_tasks.clone();
        let lang = self.prefs.lang;

        self.spawn_guard_job(ui, move || {
            #[cfg(not(test))]
            let notice = {
                let _ = backup::save_whitelist(&whitelist);
                match backup::set_task_whitelisted(
                    &task_path,
                    &slot_name,
                    &task_id,
                    whitelist_task,
                    lock,
                    true,
                ) {
                    Ok(()) => Some(if whitelist_task {
                        if lang.is_en() {
                            format!("Whitelisted {task_id}: backup placeholder removed.")
                        } else {
                            format!("已放行会话 {task_id}，并移除 0B 备份占位。")
                        }
                    } else if lang.is_en() {
                        format!("Re-locked {task_id}: backup interception restored.")
                    } else {
                        format!("已恢复对会话 {task_id} 的备份拦截保护。")
                    }),
                    Err(e) => Some(format!(
                        "{} · {e}",
                        lang.t("切换会话白名单失败", "Failed to toggle session whitelist")
                    )),
                }
            };
            #[cfg(test)]
            let notice = {
                let _ = (task_path, slot_name, task_id, lock, whitelist_task, lang);
                None
            };

            GuardUpdate {
                snapshot: build_snapshot(backup_intent, notify_intent, &whitelist),
                adopted_backup_intent: None,
                adopted_notify_intent: None,
                notice,
            }
        });
    }

    fn request_clear_guard_events(&mut self, ui: &mut Ui<'_>) {
        let backup_intent = self.prefs.gemini_backup_intent;
        let notify_intent = self.prefs.gemini_notify_intent;
        let whitelist = self.prefs.whitelisted_tasks.clone();
        self.spawn_guard_job(ui, move || {
            #[cfg(not(test))]
            let _ = events::clear_events_default();
            GuardUpdate {
                snapshot: build_snapshot(backup_intent, notify_intent, &whitelist),
                adopted_backup_intent: None,
                adopted_notify_intent: None,
                notice: None,
            }
        });
    }

    pub(super) fn guard_sidebar_badge(&self, lang: Lang) -> (String, bool) {
        let snap = &self.guard.snapshot;
        if snap.any_anomaly() {
            return (lang.t("⚠ 异常", "⚠ Alert").to_owned(), true);
        }
        let backup_on = self.prefs.gemini_backup_enabled();
        let notify_on = self.prefs.gemini_notify_enabled();
        if !backup_on && !notify_on {
            return (lang.t("已关闭", "Off").to_owned(), false);
        }
        if snap.backup_stats.protected_tasks > 0 {
            return (format!("● {}", snap.backup_stats.protected_tasks), false);
        }
        (lang.t("● 守护中", "● Active").to_owned(), false)
    }

    pub(super) fn guard_anomaly_banner(&mut self, ui: &mut Ui<'_>, pal: Palette, lang: Lang) {
        let snap = &self.guard.snapshot;
        if !snap.any_anomaly() {
            return;
        }
        let btm = snap.any_btm_disabled();
        let headline = if btm {
            lang.t(
                "系统「允许在后台运行」权限已被关闭，后台守护当前未生效",
                "macOS Background Items permission is disabled — guards are inactive",
            )
        } else if snap.any_unloaded_or_tampered() {
            lang.t(
                "检测到后台守护服务未加载或配置被外部移除",
                "Background guard daemon is unloaded or its plist was removed",
            )
        } else {
            lang.t(
                "检测到后台守护进程运行异常",
                "Background guard daemon is not running or faulted",
            )
        };
        let detail = anomaly_detail(snap, lang);
        let mut heal = false;
        let mut open_login_items = false;

        ui.row()
            .w_fill()
            .px(16)
            .py(12)
            .gap(12)
            .items_center()
            .rounded(12)
            .bg(pal.ochre_tint)
            .border(1, pal.ochre.alpha(0.55))
            .children(|ui| {
                tile(ui, Icon::Info, pal.ochre, pal.surface, 34);
                ui.column().w_fill().gap(3).children(|ui| {
                    ui.text(headline)
                        .text_size(13.5)
                        .font_semibold()
                        .text_color(pal.ink);
                    ui.text(detail).text_size(12).text_color(pal.muted);
                });
                ui.row().items_center().gap(8).children(|ui| {
                    if btm
                        && ui
                            .button(lang.t("打开系统「登录项」设置", "Open Login Items"))
                            .small()
                            .outline()
                            .clicked()
                    {
                        open_login_items = true;
                    }
                    if ui
                        .button(lang.t("一键修复守护", "Repair Guards"))
                        .small()
                        .primary()
                        .disabled(self.guard.busy)
                        .clicked()
                    {
                        heal = true;
                    }
                });
            });

        if open_login_items {
            launchd::open_macos_login_items();
        }
        if heal {
            self.request_guard_heal(ui);
        }
    }

    /// Compact 2-column Active Guard Strip embedded on Scan Center (`setup.rs`).
    /// Returns `true` when user clicks to jump into `Tab::Guard`.
    pub(super) fn active_guard_strip(&mut self, ui: &mut Ui<'_>, pal: Palette, lang: Lang) -> bool {
        let snap = &self.guard.snapshot;
        let backup_on = self.prefs.gemini_backup_enabled();
        let notify_on = self.prefs.gemini_notify_enabled();
        let compact = ui.available_width() < 760.;
        let mut jump_to_guard = false;

        let backup_dot = health_color(&snap.backup_health, backup_on, pal);
        let backup_sub = if !backup_on {
            lang.t("已由用户手动关闭", "Stopped by user").to_owned()
        } else if snap.backup_health.is_anomalous() {
            health_short_label(&snap.backup_health, lang)
        } else if snap.backup_stats.total_tasks > 0 {
            if lang.is_en() {
                let slot_note = if snap.backup_stats.user_slots > 0 {
                    format!(" incl. {} user slot(s)", snap.backup_stats.user_slots)
                } else {
                    String::new()
                };
                format!(
                    "FSEvents 0% idle · {}/{} sessions protected{slot_note}",
                    snap.backup_stats.protected_tasks, snap.backup_stats.total_tasks
                )
            } else {
                let slot_note = if snap.backup_stats.user_slots > 0 {
                    "（含 users/user1 等）"
                } else {
                    ""
                };
                format!(
                    "实时守护中 (FSEvents + kqueue) · 已保护 {}/{} 个会话{slot_note}",
                    snap.backup_stats.protected_tasks, snap.backup_stats.total_tasks
                )
            }
        } else {
            lang.t(
                "实时守护中 (FSEvents + kqueue · 0% 空闲占用)",
                "Active (FSEvents + kqueue · 0% idle CPU)",
            )
            .to_owned()
        };

        let notify_dot = health_color(&snap.notify_health, notify_on, pal);
        let quiet_active =
            notify_on && in_quiet_hours_now(&self.prefs.gemini_notify.quiet_hours);
        let notify_sub = if !notify_on {
            lang.t("未启用（点击进入配置）", "Disabled (click to configure)").to_owned()
        } else if snap.notify_health.is_anomalous() {
            health_short_label(&snap.notify_health, lang)
        } else if quiet_active {
            lang.t(
                "kqueue 监听中 · 🌙 免打扰生效中",
                "Watching via kqueue · 🌙 Quiet hours active",
            )
            .to_owned()
        } else if let DaemonHealthState::HealthyRunning { pid } = snap.notify_health {
            if lang.is_en() {
                format!("kqueue watching (PID {pid})")
            } else {
                format!("kqueue 监听中 (PID {pid})")
            }
        } else {
            lang.t("kqueue 监听中", "Watching via kqueue").to_owned()
        };

        let render_left = |ui: &mut Ui<'_>, jump: &mut bool| {
            ui.row()
                .w_fill()
                .px(14)
                .py(11)
                .gap(10)
                .items_center()
                .rounded(12)
                .bg(pal.surface)
                .border(
                    1,
                    if snap.backup_health.is_anomalous() {
                        pal.ochre.alpha(0.55)
                    } else {
                        pal.line
                    },
                )
                .children(|ui| {
                    tile(ui, Icon::ShieldCheck, backup_dot, pal.paper, 32);
                    ui.column().w_fill().gap(2).children(|ui| {
                        ui.row().items_center().gap(6).children(|ui| {
                            ui.column()
                                .size(7, 7)
                                .rounded(999)
                                .bg(backup_dot)
                                .children(|_| {});
                            ui.text(lang.t("Gemini 备份拦截", "Gemini Backup Guard"))
                                .text_size(13)
                                .font_semibold()
                                .text_color(pal.ink);
                        });
                        ui.text(&backup_sub)
                            .text_size(12)
                            .text_color(pal.muted)
                            .truncate()
                            .tooltip(&backup_sub);
                    });
                    if ui
                        .button(lang.t("查看明细", "Details"))
                        .small()
                        .ghost()
                        .icon_end(Icon::ArrowRight)
                        .clicked()
                    {
                        *jump = true;
                    }
                });
        };

        let render_right = |ui: &mut Ui<'_>, jump: &mut bool| {
            ui.row()
                .w_fill()
                .px(14)
                .py(11)
                .gap(10)
                .items_center()
                .rounded(12)
                .bg(pal.surface)
                .border(
                    1,
                    if snap.notify_health.is_anomalous() {
                        pal.ochre.alpha(0.55)
                    } else {
                        pal.line
                    },
                )
                .children(|ui| {
                    tile(ui, Icon::Bell, notify_dot, pal.paper, 32);
                    ui.column().w_fill().gap(2).children(|ui| {
                        ui.row().items_center().gap(6).children(|ui| {
                            ui.column()
                                .size(7, 7)
                                .rounded(999)
                                .bg(notify_dot)
                                .children(|_| {});
                            ui.text(lang.t("Gemini 任务提醒", "Gemini Task Notify"))
                                .text_size(13)
                                .font_semibold()
                                .text_color(pal.ink);
                        });
                        ui.text(&notify_sub)
                            .text_size(12)
                            .text_color(pal.muted)
                            .truncate()
                            .tooltip(&notify_sub);
                    });
                    if ui
                        .button(lang.t("配置", "Configure"))
                        .small()
                        .ghost()
                        .icon_end(Icon::ArrowRight)
                        .clicked()
                    {
                        *jump = true;
                    }
                });
        };

        if compact {
            ui.column().w_fill().gap(10).children(|ui| {
                render_left(ui, &mut jump_to_guard);
                render_right(ui, &mut jump_to_guard);
            });
        } else {
            ui.row().w_fill().items_stretch().gap(12).children(|ui| {
                render_left(ui, &mut jump_to_guard);
                render_right(ui, &mut jump_to_guard);
            });
        }
        jump_to_guard
    }

    /// Compact overview card for the Preferences page replacing the old crowded Gemini cards.
    pub(super) fn guard_prefs_overview(&mut self, ui: &mut Ui<'_>, pal: Palette, lang: Lang) -> bool {
        let snap = &self.guard.snapshot;
        let backup_on = self.prefs.gemini_backup_enabled();
        let notify_on = self.prefs.gemini_notify_enabled();
        let mut open_guard = false;

        ui.column().w_fill().gap(8).children(|ui| {
            ui.row().px(4).children(|ui| {
                ui.text(lang.t("后台守护服务概览", "Background Guard Overview"))
                    .text_size(12.5)
                    .font_semibold()
                    .text_color(pal.muted);
            });
            ui.row()
                .w_fill()
                .px(16)
                .py(14)
                .gap(14)
                .items_center()
                .rounded(12)
                .bg(pal.surface)
                .border(
                    1,
                    if snap.any_anomaly() {
                        pal.ochre.alpha(0.55)
                    } else {
                        pal.line
                    },
                )
                .children(|ui| {
                    tile(
                        ui,
                        Icon::ShieldCheck,
                        if snap.any_anomaly() {
                            pal.ochre
                        } else {
                            pal.accent
                        },
                        if snap.any_anomaly() {
                            pal.ochre_tint
                        } else {
                            pal.accent_tint
                        },
                        36,
                    );
                    ui.column().w_fill().gap(6).children(|ui| {
                        ui.text(lang.t(
                            "Gemini 备份拦截与任务提醒已升级至独立「实时防护」工作台",
                            "Gemini Backup Guard & Task Notify now live in the dedicated Real-time Guard workbench",
                        ))
                        .text_size(13.5)
                        .font_semibold()
                        .text_color(pal.ink);
                        ui.row().gap(8).items_center().children(|ui| {
                            let b_label = format!(
                                "{}: {}",
                                lang.t("备份拦截", "Backup"),
                                health_short_label(&snap.backup_health, lang)
                            );
                            let n_label = format!(
                                "{}: {}",
                                lang.t("任务提醒", "Notify"),
                                health_short_label(&snap.notify_health, lang)
                            );
                            health_pill(ui, pal, &b_label, &snap.backup_health, backup_on);
                            health_pill(ui, pal, &n_label, &snap.notify_health, notify_on);
                        });
                    });
                    if ui
                        .button(lang.t(
                            "前往「实时防护」配置与查看日志",
                            "Open Real-time Guard",
                        ))
                        .outline()
                        .icon_end(Icon::ArrowRight)
                        .clicked()
                    {
                        open_guard = true;
                    }
                });
        });

        open_guard
    }

    pub(super) fn guard_center(&mut self, ui: &mut Ui<'_>) {
        if self.gemini_sounds.is_empty() {
            self.gemini_sounds = list_system_sounds();
        }
        let original = self.prefs.clone();
        let pal = self.palette();
        let lang = original.lang;
        let avail_w = ui.available_width();
        let compact = avail_w < 760.;
        let two_col = avail_w >= 920.;
        let inset = if compact { 20 } else { 28 };

        let mut request_disable_backup = false;
        let mut run_backup_now = false;
        let mut request_heal = false;
        let mut request_refresh = false;
        let mut test_notify_now = false;
        let mut clear_events = false;
        let mut toggle_whitelist: Option<(GeminiTaskInfo, bool)> = None;

        let snap = self.guard.snapshot.clone();
        let sound_options: Vec<(String, String)> = self
            .gemini_sounds
            .iter()
            .map(|s| (s.name.clone(), s.name.clone()))
            .collect();

        ui.scroll()
            .fill()
            .px(inset)
            .py(inset)
            .items_center()
            .children(|ui| {
                ui.column()
                    .w_fill()
                    .max_w(1040)
                    .gap(18)
                    .children(|ui| {
                        // Page Header
                        ui.row().w_fill().items_center().gap(12).children(|ui| {
                            ui.column().w_fill().gap(4).children(|ui| {
                                ui.heading(lang.t("实时防护", "Real-time Guard"))
                                    .text_size(if compact { 24 } else { 26 })
                                    .text_color(pal.ink);
                                ui.text(lang.t(
                                    "由 macOS launchd、FSEvents 与 kqueue 原生托管，关闭 Sweeper 主窗口后依然在后台毫秒级实时值守。",
                                    "Hosted natively by macOS launchd, FSEvents & kqueue with millisecond real-time protection even when the main window is closed.",
                                ))
                                .text_sm()
                                .text_color(pal.muted);
                            });
                            if ui
                                .button(lang.t("刷新状态", "Refresh"))
                                .small()
                                .outline()
                                .icon(Icon::Refresh)
                                .disabled(self.guard.busy)
                                .clicked()
                            {
                                request_refresh = true;
                            }
                        });

                        // High-priority anomaly banner
                        self.guard_anomaly_banner(ui, pal, lang);

                        // Layer 1: 2-Column Engine Cards
                        if two_col {
                            ui.row().w_fill().items_stretch().gap(16).children(|ui| {
                                self.guard_backup_card(
                                    ui,
                                    pal,
                                    lang,
                                    &snap,
                                    true,
                                    &mut request_disable_backup,
                                    &mut run_backup_now,
                                    &mut request_heal,
                                );
                                self.guard_notify_card(
                                    ui,
                                    pal,
                                    lang,
                                    &snap,
                                    &sound_options,
                                    true,
                                    &mut test_notify_now,
                                    &mut request_heal,
                                );
                            });
                        } else {
                            self.guard_backup_card(
                                ui,
                                pal,
                                lang,
                                &snap,
                                false,
                                &mut request_disable_backup,
                                &mut run_backup_now,
                                &mut request_heal,
                            );
                            self.guard_notify_card(
                                ui,
                                pal,
                                lang,
                                &snap,
                                &sound_options,
                                false,
                                &mut test_notify_now,
                                &mut request_heal,
                            );
                        }

                        // Layer 2: Watched Roots & Multi-Account Slot Coverage Bar
                        watched_roots_bar(ui, pal, lang, &snap.watched_roots);

                        // Layer 3: Observable Details Tabs (Protected Sessions | Intercept Logs)
                        self.guard_details_tabs(
                            ui,
                            pal,
                            lang,
                            &snap,
                            &mut toggle_whitelist,
                            &mut request_refresh,
                            &mut clear_events,
                        );
                    });
            });

        if request_disable_backup {
            ui.open_dialog("disable-gemini-backup");
        }
        if request_heal {
            self.request_guard_heal(ui);
        } else if run_backup_now {
            self.request_backup_apply(ui, true);
        } else if request_refresh {
            self.request_guard_probe(ui, false);
        }
        if clear_events {
            self.request_clear_guard_events(ui);
        }
        if let Some((task, wl)) = toggle_whitelist {
            self.request_task_whitelist_toggle(ui, &task, wl);
        }
        if test_notify_now {
            let cfg = self.prefs.gemini_notify.clone();
            thread::spawn(move || {
                crate::gemini_guard::notify::send_test_notification(&cfg, NotifyEvent::Complete);
            });
        }

        if self.prefs.gemini_backup_intent != original.gemini_backup_intent
            || self.prefs.gemini_backup_lock != original.gemini_backup_lock
        {
            self.request_backup_apply(ui, self.prefs.gemini_backup_enabled());
        }
        if self.prefs.gemini_notify != original.gemini_notify
            || self.prefs.gemini_notify_intent != original.gemini_notify_intent
        {
            let agent_toggled = self.prefs.gemini_notify.enabled != original.gemini_notify.enabled;
            self.request_notify_apply(ui, agent_toggled);
        }
        if self.prefs != original {
            self.save_preferences();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn guard_backup_card(
        &mut self,
        ui: &mut Ui<'_>,
        pal: Palette,
        lang: Lang,
        snap: &GuardSnapshot,
        stretch: bool,
        request_disable_backup: &mut bool,
        run_backup_now: &mut bool,
        request_heal: &mut bool,
    ) {
        let enabled = self.prefs.gemini_backup_enabled();
        let health = &snap.backup_health;
        let pill_label = health_detail_label(health, lang, true);

        let protected_metric = if snap.backup_stats.whitelisted_tasks > 0 {
            if lang.is_en() {
                format!(
                    "{} locked · {} allowed",
                    snap.backup_stats.protected_tasks, snap.backup_stats.whitelisted_tasks
                )
            } else {
                format!(
                    "{} 已锁 · {} 放行",
                    snap.backup_stats.protected_tasks, snap.backup_stats.whitelisted_tasks
                )
            }
        } else {
            format!(
                "{} / {}",
                snap.backup_stats.protected_tasks, snap.backup_stats.total_tasks
            )
        };

        let slot_metric = if snap.backup_stats.user_slots > 0 {
            if lang.is_en() {
                format!("tasks + {} user(s)", snap.backup_stats.user_slots)
            } else {
                format!("tasks + {} 个用户槽", snap.backup_stats.user_slots)
            }
        } else {
            "tasks".to_owned()
        };

        let reclaimed_metric = if snap.reclaimed_total > 0 {
            format!(
                "{} · {} {}",
                format_bytes(snap.reclaimed_total),
                snap.intercept_count,
                lang.t("次", "runs")
            )
        } else if snap.intercept_count > 0 {
            if lang.is_en() {
                format!("{} intercepts", snap.intercept_count)
            } else {
                format!("已拦截 {} 次", snap.intercept_count)
            }
        } else {
            "0 B".to_owned()
        };

        ui.column()
            .w_fill()
            .when(stretch, |c| c.h_fill())
            .bg(pal.surface)
            .rounded(12)
            .border(
                1,
                if health.is_anomalous() {
                    pal.ochre.alpha(0.55)
                } else {
                    pal.line
                },
            )
            .children(|ui| {
                // Header
                ui.row()
                    .w_fill()
                    .px(16)
                    .py(13)
                    .gap(10)
                    .items_center()
                    .children(|ui| {
                        tile(
                            ui,
                            Icon::ShieldCheck,
                            health_color(health, enabled, pal),
                            if enabled && health.is_healthy() {
                                pal.accent_tint
                            } else if health.is_anomalous() {
                                pal.ochre_tint
                            } else {
                                pal.paper
                            },
                            34,
                        );
                        ui.column().w_fill().gap(4).children(|ui| {
                            ui.text(lang.t("Gemini 备份实时拦截", "Gemini Backup Interception"))
                                .text_size(14.5)
                                .font_semibold()
                                .text_color(pal.ink);
                            health_pill(ui, pal, &pill_label, health, enabled);
                        });
                        if ui
                            .button(lang.t("立即拦截", "Run Now"))
                            .small()
                            .outline()
                            .disabled(!enabled || self.guard.busy)
                            .clicked()
                        {
                            *run_backup_now = true;
                        }
                        let mut toggle = enabled;
                        ui.switch(&mut toggle, "")
                            .aria_label(lang.t("自动备份拦截", "Auto-backup interception"));
                        if enabled && !toggle {
                            *request_disable_backup = true;
                        } else if !enabled && toggle {
                            self.prefs.set_backup_enabled(true);
                        }
                    });
                ui.separator();

                // 3-Metric Row
                ui.row()
                    .w_fill()
                    .px(16)
                    .py(12)
                    .gap(10)
                    .items_center()
                    .children(|ui| {
                        mini_kpi(
                            ui,
                            pal,
                            lang.t("已保护会话", "Protected Sessions"),
                            &protected_metric,
                            if snap.backup_stats.unprotected_dirs > 0 {
                                pal.ochre
                            } else {
                                pal.accent
                            },
                        );
                        ui.column().size(1, 28).bg(pal.line).children(|_| {});
                        mini_kpi(
                            ui,
                            pal,
                            lang.t("覆盖账号目录", "Account Roots"),
                            &slot_metric,
                            pal.ink,
                        );
                        ui.column().size(1, 28).bg(pal.line).children(|_| {});
                        mini_kpi(
                            ui,
                            pal,
                            lang.t("累计拦截释放", "Reclaimed / Runs"),
                            &reclaimed_metric,
                            pal.blue,
                        );
                    });
                ui.separator();

                // Policy row 1: Immutable lock
                let lock_title = lang.t("不可变硬锁 (chflags uchg)", "Immutable lock (chflags uchg)");
                guard_row(
                    ui,
                    pal,
                    Icon::Lock,
                    pal.ochre,
                    pal.ochre_tint,
                    lock_title,
                    Some(lang.t(
                        "防止程序删掉 0B 占位文件后重建目录；关闭拦截或单会话放行时自动解锁。",
                        "Prevents unlink+mkdir bypass; automatically unlocked on disable or whitelist.",
                    )),
                    |ui| {
                        ui.switch(&mut self.prefs.gemini_backup_lock, "")
                            .disabled(!enabled)
                            .aria_label(lock_title);
                    },
                );
                ui.separator();

                // Policy row 2: Zero-alert Gemini tip with copy button
                let setting_name = "Manage alerts for failed backups";
                guard_row(
                    ui,
                    pal,
                    Icon::Info,
                    pal.blue,
                    pal.blue_tint,
                    lang.t("Gemini 零弹窗提示指引", "Zero-alert Gemini tip"),
                    Some(lang.t(
                        "在 Gemini 设置中关闭「Manage alerts for failed backups」，即可静默跳过无弹窗。",
                        "Turn off \"Manage alerts for failed backups\" in Gemini Settings for silent operation.",
                    )),
                    |ui| {
                        if ui
                            .button(lang.t("复制设置项", "Copy"))
                            .small()
                            .ghost()
                            .icon(Icon::Copy)
                            .tooltip(setting_name)
                            .clicked()
                        {
                            ui.copy_text(setting_name);
                        }
                    },
                );

                if stretch {
                    ui.spacer();
                }
                ui.separator();

                // Footer tech bar
                ui.row()
                    .w_fill()
                    .px(16)
                    .py(10)
                    .gap(8)
                    .items_center()
                    .children(|ui| {
                        ui.icon(Icon::Zap).size(13).text_color(pal.muted);
                        ui.text(format!("{BACKUP_LABEL} · FSEvents · v{}", snap.helper_version))
                            .mono()
                            .text_size(11.5)
                            .text_color(pal.muted)
                            .truncate();
                        ui.spacer();
                        let repair_btn = ui
                            .button(lang.t("服务诊断与自愈", "Diagnose & Repair"))
                            .small()
                            .disabled(self.guard.busy);
                        if (if health.is_anomalous() {
                            repair_btn.primary()
                        } else {
                            repair_btn.ghost()
                        })
                        .clicked()
                        {
                            *request_heal = true;
                        }
                    });
            });
    }

    #[allow(clippy::too_many_arguments)]
    fn guard_notify_card(
        &mut self,
        ui: &mut Ui<'_>,
        pal: Palette,
        lang: Lang,
        snap: &GuardSnapshot,
        sound_options: &[(String, String)],
        stretch: bool,
        test_notify_now: &mut bool,
        request_heal: &mut bool,
    ) {
        let enabled = self.prefs.gemini_notify_enabled();
        let health = &snap.notify_health;
        let pill_label = health_detail_label(health, lang, false);

        ui.column()
            .w_fill()
            .when(stretch, |c| c.h_fill())
            .bg(pal.surface)
            .rounded(12)
            .border(
                1,
                if health.is_anomalous() {
                    pal.ochre.alpha(0.55)
                } else {
                    pal.line
                },
            )
            .children(|ui| {
                // Header
                ui.row()
                    .w_fill()
                    .px(16)
                    .py(13)
                    .gap(10)
                    .items_center()
                    .children(|ui| {
                        tile(
                            ui,
                            Icon::Bell,
                            health_color(health, enabled, pal),
                            if enabled && health.is_healthy() {
                                pal.accent_tint
                            } else if health.is_anomalous() {
                                pal.ochre_tint
                            } else {
                                pal.paper
                            },
                            34,
                        );
                        ui.column().w_fill().gap(4).children(|ui| {
                            ui.text(lang.t("Gemini 任务与授权提醒", "Gemini Task & Approval Notify"))
                                .text_size(14.5)
                                .font_semibold()
                                .text_color(pal.ink);
                            health_pill(ui, pal, &pill_label, health, enabled);
                        });
                        if ui
                            .button(lang.t("测试提醒", "Test Notify"))
                            .small()
                            .outline()
                            .icon(Icon::Bell)
                            .clicked()
                        {
                            *test_notify_now = true;
                        }
                        let mut toggle = enabled;
                        ui.switch(&mut toggle, "")
                            .aria_label(lang.t("启用任务与授权提醒", "Enable task notifications"));
                        if toggle != enabled {
                            self.prefs.set_notify_enabled(toggle);
                        }
                    });
                ui.separator();

                // Complete sound picker + preview
                let complete_label = lang.t("任务完成提示音", "Task complete sound");
                let vol = self.prefs.gemini_notify.sound_volume;
                guard_row(
                    ui,
                    pal,
                    Icon::VolumeHigh,
                    pal.accent,
                    pal.accent_tint,
                    complete_label,
                    None,
                    |ui| {
                        ui.row().items_center().gap(6).children(|ui| {
                            ui.select(&mut self.prefs.gemini_notify.sound_complete, sound_options)
                                .w(118)
                                .aria_label(complete_label);
                            let preview_label = lang.t("试听完成提示音", "Preview complete sound");
                            if ui
                                .button(preview_label)
                                .small()
                                .outline()
                                .icon(Icon::Play)
                                .icon_only()
                                .tooltip(lang.t("试听提示音", "Preview sound"))
                                .aria_label(preview_label)
                                .clicked()
                            {
                                preview_sound(&self.prefs.gemini_notify.sound_complete, vol);
                            }
                        });
                    },
                );
                ui.separator();

                // Blocked sound picker + preview
                let blocked_label = lang.t("需要授权提示音", "Approval needed sound");
                guard_row(
                    ui,
                    pal,
                    Icon::Bell,
                    pal.ochre,
                    pal.ochre_tint,
                    blocked_label,
                    None,
                    |ui| {
                        ui.row().items_center().gap(6).children(|ui| {
                            ui.select(&mut self.prefs.gemini_notify.sound_blocked, sound_options)
                                .w(118)
                                .aria_label(blocked_label);
                            let preview_label = lang.t("试听授权提示音", "Preview approval sound");
                            if ui
                                .button(preview_label)
                                .small()
                                .outline()
                                .icon(Icon::Play)
                                .icon_only()
                                .tooltip(lang.t("试听提示音", "Preview sound"))
                                .aria_label(preview_label)
                                .clicked()
                            {
                                preview_sound(&self.prefs.gemini_notify.sound_blocked, vol);
                            }
                        });
                    },
                );
                ui.separator();

                // Volume slider
                let vol_label = lang.t("提示音量", "Notification volume");
                let vol_pct = (self.prefs.gemini_notify.sound_volume * 100.0).round() as u32;
                guard_row(
                    ui,
                    pal,
                    Icon::VolumeHigh,
                    pal.blue,
                    pal.blue_tint,
                    vol_label,
                    None,
                    |ui| {
                        ui.row().items_center().gap(10).children(|ui| {
                            ui.slider(&mut self.prefs.gemini_notify.sound_volume, 0.1..=2.0)
                                .step(0.1)
                                .w(116)
                                .aria_label(vol_label);
                            ui.text(format!("{vol_pct}%"))
                                .mono()
                                .text_size(12)
                                .text_color(pal.muted)
                                .w(38);
                        });
                    },
                );
                ui.separator();

                // Frontmost anti-disturbance switch
                let frontmost_label = lang.t("前台防打扰", "Mute when Gemini is active");
                guard_row(
                    ui,
                    pal,
                    Icon::EyeOff,
                    pal.muted,
                    pal.paper,
                    frontmost_label,
                    Some(lang.t(
                        "仅当 Gemini 不在前台时响铃和弹窗。",
                        "Only alert when Gemini is in the background.",
                    )),
                    |ui| {
                        ui.switch(&mut self.prefs.gemini_notify.mute_when_frontmost, "")
                            .aria_label(frontmost_label);
                    },
                );
                ui.separator();

                // Min duration threshold
                let min_dur_label = lang.t("最短耗时阈值", "Min duration (seconds)");
                guard_row(
                    ui,
                    pal,
                    Icon::Timer,
                    pal.muted,
                    pal.paper,
                    min_dur_label,
                    Some(lang.t(
                        "过滤短于该秒数的秒回问答（0 = 全部提醒）。",
                        "Skip quick replies shorter than this (0 = notify all).",
                    )),
                    |ui| {
                        ui.row().items_center().gap(6).children(|ui| {
                            ui.number_input(&mut self.prefs.gemini_notify.min_duration_sec, 0..=300)
                                .step(1)
                                .small()
                                .w(88)
                                .aria_label(min_dur_label);
                            ui.text(lang.t("秒", "s"))
                                .text_size(12)
                                .text_color(pal.muted);
                        });
                    },
                );
                ui.separator();

                // Quiet hours
                let quiet_label = lang.t("免打扰时段", "Quiet hours");
                let valid_quiet = is_valid_quiet_hours(&self.prefs.gemini_notify.quiet_hours);
                let quiet_hint = if valid_quiet {
                    lang.t(
                        "24 小时制支持跨午夜，如 23:00-08:00；留空关闭。",
                        "24h format (e.g. 23:00-08:00); leave blank to disable.",
                    )
                } else {
                    lang.t(
                        "格式无效：请填写 HH:MM-HH:MM（例如 23:00-08:00）。",
                        "Invalid format: use HH:MM-HH:MM (e.g. 23:00-08:00).",
                    )
                };
                guard_row(
                    ui,
                    pal,
                    Icon::Moon,
                    if valid_quiet { pal.blue } else { pal.ochre },
                    if valid_quiet { pal.blue_tint } else { pal.ochre_tint },
                    quiet_label,
                    Some(quiet_hint),
                    |ui| {
                        ui.text_input(&mut self.prefs.gemini_notify.quiet_hours)
                            .placeholder("23:00-08:00")
                            .clearable()
                            .w(144)
                            .aria_label(quiet_label);
                    },
                );

                if stretch {
                    ui.spacer();
                }
                ui.separator();

                // Footer tech bar
                ui.row()
                    .w_fill()
                    .px(16)
                    .py(10)
                    .gap(8)
                    .items_center()
                    .children(|ui| {
                        ui.icon(Icon::Zap).size(13).text_color(pal.muted);
                        ui.text(format!("{NOTIFY_LABEL} · kqueue"))
                            .mono()
                            .text_size(11.5)
                            .text_color(pal.muted)
                            .truncate();
                        ui.spacer();
                        if health.is_anomalous()
                            && ui
                                .button(lang.t("修复提醒服务", "Repair Notify"))
                                .small()
                                .primary()
                                .disabled(self.guard.busy)
                                .clicked()
                        {
                            *request_heal = true;
                        }
                    });
            });
    }

    #[allow(clippy::too_many_arguments)]
    fn guard_details_tabs(
        &mut self,
        ui: &mut Ui<'_>,
        pal: Palette,
        lang: Lang,
        snap: &GuardSnapshot,
        toggle_whitelist: &mut Option<(GeminiTaskInfo, bool)>,
        request_refresh: &mut bool,
        clear_events: &mut bool,
    ) {
        ui.column()
            .w_fill()
            .bg(pal.surface)
            .rounded(12)
            .border(1, pal.line)
            .children(|ui| {
                // Tab header bar
                ui.row()
                    .w_fill()
                    .px(16)
                    .py(12)
                    .gap(8)
                    .items_center()
                    .children(|ui| {
                        let sessions_label = if lang.is_en() {
                            format!("Protected Sessions ({})", snap.tasks.len())
                        } else {
                            format!("受保护会话明细 ({})", snap.tasks.len())
                        };
                        let events_label = if lang.is_en() {
                            format!("Intercept Logs ({})", snap.events.len())
                        } else {
                            format!("后台拦截日志 ({})", snap.events.len())
                        };
                        for (tab, label) in [
                            (GuardDetailTab::Sessions, sessions_label),
                            (GuardDetailTab::Events, events_label),
                        ] {
                            let active = self.guard.active_tab == tab;
                            let btn = ui.button(label).small();
                            if (if active { btn.primary() } else { btn.ghost() }).clicked() {
                                self.guard.active_tab = tab;
                            }
                        }
                        ui.spacer();

                        if self.guard.active_tab == GuardDetailTab::Sessions {
                            ui.text_input(&mut self.guard.session_query)
                                .placeholder(lang.t("搜索 c_ 会话 ID…", "Filter c_ session ID…"))
                                .clearable()
                                .w(190);
                            for (filter, label) in [
                                (SessionFilter::All, lang.t("全部", "All")),
                                (SessionFilter::Locked, lang.t("已加锁", "Locked")),
                                (SessionFilter::Whitelisted, lang.t("白名单放行", "Whitelisted")),
                            ] {
                                let active = self.guard.session_filter == filter;
                                let btn = ui.button(label).small();
                                if (if active { btn.outline() } else { btn.ghost() }).clicked() {
                                    self.guard.session_filter = filter;
                                }
                            }
                        } else {
                            if ui
                                .button(lang.t("刷新", "Refresh"))
                                .small()
                                .outline()
                                .icon(Icon::Refresh)
                                .disabled(self.guard.busy)
                                .clicked()
                            {
                                *request_refresh = true;
                            }
                            if ui
                                .button(lang.t("清空日志", "Clear"))
                                .small()
                                .ghost()
                                .icon(Icon::Trash)
                                .disabled(snap.events.is_empty() || self.guard.busy)
                                .clicked()
                            {
                                *clear_events = true;
                            }
                        }
                    });
                ui.separator();

                match self.guard.active_tab {
                    GuardDetailTab::Sessions => {
                        let query = self.guard.session_query.trim().to_ascii_lowercase();
                        let filtered: Vec<&GeminiTaskInfo> = snap
                            .tasks
                            .iter()
                            .filter(|t| {
                                let match_filter = match self.guard.session_filter {
                                    SessionFilter::All => true,
                                    SessionFilter::Locked => matches!(
                                        t.status,
                                        TaskBackupStatus::ProtectedLocked
                                            | TaskBackupStatus::ProtectedReadOnly
                                    ),
                                    SessionFilter::Whitelisted => {
                                        t.status == TaskBackupStatus::Whitelisted
                                    }
                                };
                                let match_query = query.is_empty()
                                    || t.task_id.to_ascii_lowercase().contains(&query)
                                    || t.key.to_ascii_lowercase().contains(&query);
                                match_filter && match_query
                            })
                            .collect();

                        if filtered.is_empty() {
                            ui.row()
                                .w_fill()
                                .px(16)
                                .py(24)
                                .center()
                                .children(|ui| {
                                    ui.text(lang.t(
                                        "当前筛选条件下暂无 Gemini 任务会话。",
                                        "No Gemini task sessions match the current filter.",
                                    ))
                                    .text_sm()
                                    .text_color(pal.muted);
                                });
                        } else {
                            let display_cap = 120;
                            for (idx, task) in filtered.iter().take(display_cap).enumerate() {
                                if idx > 0 {
                                    ui.separator();
                                }
                                session_row(
                                    ui,
                                    pal,
                                    lang,
                                    task,
                                    self.guard.busy,
                                    toggle_whitelist,
                                );
                            }
                            if filtered.len() > display_cap {
                                ui.separator();
                                ui.row().w_fill().px(16).py(10).center().children(|ui| {
                                    ui.text(if lang.is_en() {
                                        format!(
                                            "Showing latest {display_cap} of {} sessions. Use search to narrow down.",
                                            filtered.len()
                                        )
                                    } else {
                                        format!(
                                            "仅展示最近 {display_cap} 条（共 {} 条），可使用上方搜索框快速定位。",
                                            filtered.len()
                                        )
                                    })
                                    .text_size(12)
                                    .text_color(pal.muted);
                                });
                            }
                        }
                    }
                    GuardDetailTab::Events => {
                        if snap.events.is_empty() {
                            ui.row()
                                .w_fill()
                                .px(16)
                                .py(24)
                                .center()
                                .children(|ui| {
                                    ui.text(lang.t(
                                        "暂无后台拦截事件记录。下次 Gemini 创建新任务或触发拦截时会自动写入此处。",
                                        "No background guard events logged yet. New intercepts will appear here automatically.",
                                    ))
                                    .text_sm()
                                    .text_color(pal.muted);
                                });
                        } else {
                            for (idx, ev) in snap.events.iter().take(120).enumerate() {
                                if idx > 0 {
                                    ui.separator();
                                }
                                event_row(ui, pal, lang, ev);
                            }
                        }
                    }
                }
            });
    }
}

fn watched_roots_bar(
    ui: &mut Ui<'_>,
    pal: Palette,
    lang: Lang,
    roots: &[WatchedRootSummary],
) {
    ui.column().w_fill().gap(8).children(|ui| {
        ui.row().px(4).items_center().children(|ui| {
            ui.text(lang.t(
                "监听目录与多账号槽位覆盖",
                "Watched Roots & Multi-Account Slots",
            ))
            .text_size(12.5)
            .font_semibold()
            .text_color(pal.muted);
        });
        ui.column()
            .w_fill()
            .bg(pal.surface)
            .rounded(12)
            .border(1, pal.line)
            .children(|ui| {
                if roots.is_empty() {
                    ui.row().w_fill().px(16).py(14).items_center().gap(10).children(|ui| {
                        tile(ui, Icon::Folder, pal.muted, pal.paper, 30);
                        ui.text(lang.t(
                            "~/.gemini/tasks 尚未创建，守护将在目录出现时自动接管。",
                            "~/.gemini/tasks does not exist yet — guard will adopt it automatically.",
                        ))
                        .text_size(12.5)
                        .text_color(pal.muted);
                    });
                    return;
                }
                for (idx, root) in roots.iter().enumerate() {
                    if idx > 0 {
                        ui.separator();
                    }
                    let display_path = prettify_home_path(&root.path);
                    let badge_text = match &root.slot {
                        GeminiTaskSlot::Legacy => lang.t("旧版根槽位", "Legacy Root").to_owned(),
                        GeminiTaskSlot::User(u) => {
                            if lang.is_en() {
                                format!("Active Account {u}")
                            } else {
                                format!("活跃账号 {u}")
                            }
                        }
                    };
                    let count_text = if !root.exists {
                        lang.t("待创建自动接管", "Auto-adopt on creation").to_owned()
                    } else if lang.is_en() {
                        format!(
                            "{}/{} sessions protected",
                            root.protected_tasks, root.total_tasks
                        )
                    } else {
                        format!("已保护 {}/{} 个会话", root.protected_tasks, root.total_tasks)
                    };
                    let is_user = matches!(root.slot, GeminiTaskSlot::User(_));
                    ui.row()
                        .w_fill()
                        .px(15)
                        .py(10)
                        .gap(10)
                        .items_center()
                        .children(|ui| {
                            tile(
                                ui,
                                Icon::Folder,
                                if is_user { pal.accent } else { pal.blue },
                                if is_user { pal.accent_tint } else { pal.blue_tint },
                                28,
                            );
                            ui.text(&display_path)
                                .mono()
                                .text_size(12.5)
                                .text_color(pal.ink)
                                .truncate();
                            ui.row()
                                .px(8)
                                .py(3)
                                .rounded(999)
                                .bg(if is_user { pal.accent_tint } else { pal.paper })
                                .border(1, pal.line)
                                .children(|ui| {
                                    ui.text(&badge_text)
                                        .text_size(11)
                                        .font_medium()
                                        .text_color(if is_user { pal.accent } else { pal.muted });
                                });
                            ui.spacer();
                            ui.text(&count_text).text_size(12).text_color(pal.muted);
                            #[cfg(target_os = "macos")]
                            if root.exists
                                && ui
                                    .button(lang.t("在访达中显示", "Reveal in Finder"))
                                    .small()
                                    .ghost()
                                    .icon(Icon::FolderOpen)
                                    .icon_only()
                                    .tooltip(lang.t("在访达中显示", "Reveal in Finder"))
                                    .clicked()
                            {
                                reveal_in_finder(&root.path);
                            }
                        });
                }
            });
    });
}

fn session_row(
    ui: &mut Ui<'_>,
    pal: Palette,
    lang: Lang,
    task: &GeminiTaskInfo,
    busy: bool,
    toggle_whitelist: &mut Option<(GeminiTaskInfo, bool)>,
) {
    let (status_label, status_color, status_bg) = match task.status {
        TaskBackupStatus::ProtectedLocked => (
            lang.t("0B 占位 + uchg 硬锁", "0B + uchg Locked"),
            pal.accent,
            pal.accent_tint,
        ),
        TaskBackupStatus::ProtectedReadOnly => (
            lang.t("0B 只读占位", "0B Read-Only"),
            pal.accent,
            pal.accent_tint,
        ),
        TaskBackupStatus::Whitelisted => (
            lang.t("白名单已放行", "Whitelisted"),
            pal.blue,
            pal.blue_tint,
        ),
        TaskBackupStatus::UnprotectedDir => (
            lang.t("待处理备份目录", "Unprotected Dir"),
            pal.ochre,
            pal.ochre_tint,
        ),
        TaskBackupStatus::UnprotectedEmpty => (
            lang.t("待占位", "Pending"),
            pal.muted,
            pal.paper,
        ),
        TaskBackupStatus::SkippedOther => (
            lang.t("已跳过（非占位文件）", "Skipped"),
            pal.muted,
            pal.paper,
        ),
    };
    let time_str = task
        .modified
        .map(local_date_time)
        .unwrap_or_else(|| "—".to_owned());
    let container = task.slot.display_container(lang.is_en());
    let is_whitelisted = task.status == TaskBackupStatus::Whitelisted;

    ui.row()
        .w_fill()
        .px(16)
        .py(10)
        .gap(10)
        .items_center()
        .children(|ui| {
            ui.column().w(188).gap(2).children(|ui| {
                ui.text(&task.task_id)
                    .mono()
                    .text_size(12.5)
                    .font_medium()
                    .text_color(pal.ink)
                    .truncate();
                ui.text(&container).text_size(11).text_color(pal.muted);
            });
            ui.row()
                .px(8)
                .py(3)
                .rounded(999)
                .bg(status_bg)
                .border(1, status_color.alpha(0.3))
                .children(|ui| {
                    ui.text(status_label)
                        .text_size(11.5)
                        .font_medium()
                        .text_color(status_color);
                });
            ui.spacer();
            ui.text(&time_str)
                .mono()
                .text_size(11.5)
                .text_color(pal.muted);
            let action_label = if is_whitelisted {
                lang.t("恢复加锁", "Re-lock")
            } else {
                lang.t("临时放行", "Allow Backup")
            };
            if ui
                .button(action_label)
                .small()
                .outline()
                .disabled(busy)
                .clicked()
            {
                *toggle_whitelist = Some((task.clone(), !is_whitelisted));
            }
            #[cfg(target_os = "macos")]
            if ui
                .button(lang.t("在访达中显示", "Reveal in Finder"))
                .small()
                .ghost()
                .icon(Icon::FolderOpen)
                .icon_only()
                .tooltip(lang.t("在访达中显示", "Reveal in Finder"))
                .clicked()
            {
                reveal_in_finder(&task.path);
            }
        });
}

fn event_row(ui: &mut Ui<'_>, pal: Palette, lang: Lang, ev: &GuardEvent) {
    let time_str = local_time(UNIX_EPOCH + Duration::from_secs(ev.timestamp));
    let (action_text, accent) = match ev.action {
        GuardEventAction::PreemptPlaceholder => (
            lang.t("提前创建 0B 占位硬锁", "Preempted with 0B placeholder"),
            pal.accent,
        ),
        GuardEventAction::CleanAndLock => (
            lang.t("清理已有备份并转换占位", "Cleaned backup dir & locked"),
            pal.accent,
        ),
        GuardEventAction::UnlockWhitelist => (
            lang.t("单会话白名单放行解锁", "Unlocked via session whitelist"),
            pal.blue,
        ),
        GuardEventAction::DaemonHealed => (
            lang.t("守护服务热升级 / 自愈重载", "Daemon hot-upgraded / healed"),
            pal.ochre,
        ),
    };

    ui.row()
        .w_fill()
        .px(16)
        .py(9)
        .gap(10)
        .items_center()
        .children(|ui| {
            ui.text(&time_str)
                .mono()
                .text_size(12)
                .text_color(pal.muted)
                .w(66);
            ui.row()
                .px(7)
                .py(2)
                .rounded(6)
                .bg(pal.paper)
                .border(1, pal.line)
                .children(|ui| {
                    ui.text(&ev.slot)
                        .mono()
                        .text_size(11)
                        .text_color(pal.muted);
                });
            ui.text(&ev.task_id)
                .mono()
                .text_size(12)
                .font_medium()
                .text_color(pal.ink)
                .w(156)
                .truncate();
            ui.text(action_text).text_size(12.5).text_color(accent);
            ui.spacer();
            if ev.reclaimed_bytes > 0 {
                ui.text(format!("-{}", format_bytes(ev.reclaimed_bytes)))
                    .mono()
                    .text_size(12)
                    .font_semibold()
                    .text_color(pal.accent);
            }
        });
}

fn mini_kpi(ui: &mut Ui<'_>, pal: Palette, label: &str, value: &str, color: Color) {
    ui.column().w_fill().gap(2).children(|ui| {
        ui.text(label).text_size(11.5).text_color(pal.muted);
        ui.text(value)
            .text_size(14.5)
            .font_semibold()
            .text_color(color)
            .truncate();
    });
}

#[allow(clippy::too_many_arguments)]
fn guard_row(
    ui: &mut Ui<'_>,
    pal: Palette,
    icon: Icon,
    icon_color: Color,
    icon_bg: Color,
    title: &str,
    detail: Option<&str>,
    control: impl FnOnce(&mut Ui<'_>),
) {
    ui.row()
        .w_fill()
        .min_h(54)
        .px(16)
        .py(9)
        .gap(12)
        .items_center()
        .children(|ui| {
            tile(ui, icon, icon_color, icon_bg, 28);
            ui.column().w_fill().gap(2).children(|ui| {
                ui.text(title)
                    .font_medium()
                    .text_size(13)
                    .text_color(pal.ink);
                if let Some(detail) = detail {
                    ui.text(detail).text_size(11.5).text_color(pal.muted);
                }
            });
            control(ui);
        });
}

fn health_color(health: &DaemonHealthState, enabled: bool, pal: Palette) -> Color {
    if health.is_anomalous() {
        pal.ochre
    } else if enabled && health.is_healthy() {
        pal.accent
    } else {
        pal.muted
    }
}

fn health_pill(
    ui: &mut Ui<'_>,
    pal: Palette,
    label: &str,
    health: &DaemonHealthState,
    enabled: bool,
) {
    let fg = health_color(health, enabled, pal);
    let bg = if health.is_anomalous() {
        pal.ochre_tint
    } else if enabled && health.is_healthy() {
        pal.accent_tint
    } else {
        pal.paper
    };
    ui.row()
        .px(8)
        .py(3)
        .rounded(999)
        .bg(bg)
        .border(1, fg.alpha(0.35))
        .items_center()
        .gap(5)
        .children(|ui| {
            ui.column().size(6, 6).rounded(999).bg(fg).children(|_| {});
            ui.text(label).text_size(11.5).font_medium().text_color(fg);
        });
}

fn health_short_label(health: &DaemonHealthState, lang: Lang) -> String {
    match health {
        DaemonHealthState::HealthyRunning { .. } => lang.t("运行中", "Running").to_owned(),
        DaemonHealthState::UpgradeSyncing => lang.t("热升级同步中", "Syncing").to_owned(),
        DaemonHealthState::DisabledByMacOsBtm => {
            lang.t("⚠ 系统登录项已禁用", "⚠ Disabled in Login Items").to_owned()
        }
        DaemonHealthState::UnloadedOrTampered { .. } => {
            lang.t("⚠ 未加载/配置丢失", "⚠ Unloaded/Missing").to_owned()
        }
        DaemonHealthState::Faulted { .. } => lang.t("⚠ 运行异常", "⚠ Faulted").to_owned(),
        DaemonHealthState::StoppedByUser => lang.t("已关闭", "Stopped").to_owned(),
    }
}

fn health_detail_label(health: &DaemonHealthState, lang: Lang, is_backup: bool) -> String {
    match health {
        DaemonHealthState::HealthyRunning { pid } => {
            if is_backup {
                if lang.is_en() {
                    format!("Real-time · FSEvents (PID {pid})")
                } else {
                    format!("实时守护中 · FSEvents (PID {pid})")
                }
            } else if lang.is_en() {
                format!("Watching · kqueue (PID {pid})")
            } else {
                format!("监听中 · kqueue (PID {pid})")
            }
        }
        DaemonHealthState::UpgradeSyncing => {
            lang.t("正在随新版本静默热升级…", "Silent hot-upgrading…").to_owned()
        }
        DaemonHealthState::DisabledByMacOsBtm => lang
            .t(
                "被 macOS「允许在后台运行」禁用",
                "Disabled by macOS Login Items",
            )
            .to_owned(),
        DaemonHealthState::UnloadedOrTampered { reason } => {
            if lang.is_en() {
                format!("Unloaded ({reason})")
            } else {
                format!("后台服务未加载（{reason}）")
            }
        }
        DaemonHealthState::Faulted { exit_code, detail } => {
            if let Some(c) = exit_code {
                if lang.is_en() {
                    format!("Faulted (exit {c})")
                } else {
                    format!("运行异常（退出码 {c}）")
                }
            } else {
                detail.clone()
            }
        }
        DaemonHealthState::StoppedByUser => lang.t("已关闭", "Stopped").to_owned(),
    }
}

fn anomaly_detail(snap: &GuardSnapshot, lang: Lang) -> String {
    let mut parts = Vec::new();
    if snap.backup_health.is_anomalous() {
        parts.push(format!(
            "{}: {}",
            lang.t("备份拦截", "Backup Guard"),
            health_detail_label(&snap.backup_health, lang, true)
        ));
    }
    if snap.notify_health.is_anomalous() {
        parts.push(format!(
            "{}: {}",
            lang.t("任务提醒", "Task Notify"),
            health_detail_label(&snap.notify_health, lang, false)
        ));
    }
    parts.join(" · ")
}

#[allow(dead_code)]
fn _unused_path_anchor(_: PathBuf) {}
