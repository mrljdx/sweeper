use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use cpui::{
    Appearance, Color, CursorIcon, FileDialog, FileDialogOutcome, IconName as Icon, Painter, Rect,
    Sizing, Ui,
};

use crate::gemini_guard::{
    BackupStats, GeminiNotifyConfig,
    notify::{NotifyEvent, is_valid_quiet_hours},
    sounds::{list_system_sounds, preview_sound},
};

use super::SweeperApp;
use super::i18n::Lang;
use super::visual::{Palette, tile};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ThemeMode {
    #[default]
    Light,
    Dark,
}

impl ThemeMode {
    pub(super) fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }

    pub(super) fn appearance(self) -> Appearance {
        match self {
            Self::Light => Appearance::Light,
            Self::Dark => Appearance::Dark,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct GuardStatus {
    pub(super) backup_loaded: bool,
    pub(super) notify_loaded: bool,
    pub(super) backup_stats: BackupStats,
}

impl GuardStatus {
    #[cfg(not(test))]
    pub(super) fn query() -> Self {
        use crate::gemini_guard::{backup, launchd};
        let backup_stats = backup::default_tasks_dir()
            .map(|d| backup::inspect_backup_stats(&d))
            .unwrap_or_default();
        Self {
            backup_loaded: launchd::is_agent_loaded(launchd::BACKUP_LABEL),
            notify_loaded: launchd::is_agent_loaded(launchd::NOTIFY_LABEL),
            backup_stats,
        }
    }

    #[cfg(test)]
    pub(super) fn query() -> Self {
        Self::default()
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct UserPrefs {
    pub(super) theme_mode: ThemeMode,
    pub(super) lang: Lang,
    pub(super) sidebar_collapsed: bool,
    pub(super) auto_scan_on_launch: bool,
    pub(super) launch_at_login: bool,
    pub(super) gemini_backup_enabled: bool,
    pub(super) gemini_backup_lock: bool,
    pub(super) gemini_notify: GeminiNotifyConfig,
    pub(super) last_workspace: Option<PathBuf>,
}

impl Default for UserPrefs {
    fn default() -> Self {
        Self {
            theme_mode: ThemeMode::Light,
            lang: Lang::ZhCn,
            sidebar_collapsed: false,
            auto_scan_on_launch: true,
            launch_at_login: false,
            gemini_backup_enabled: true,
            gemini_backup_lock: false,
            gemini_notify: GeminiNotifyConfig::default(),
            last_workspace: None,
        }
    }
}

impl UserPrefs {
    fn file_path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("Sweeper").join("preferences.cfg"))
    }

    fn history_path() -> Option<PathBuf> {
        dirs::data_local_dir().map(|d| d.join("Sweeper").join("history"))
    }

    pub(super) fn load() -> Self {
        let mut prefs = Self {
            gemini_notify: GeminiNotifyConfig::load_default(),
            ..Self::default()
        };
        let Some(path) = Self::file_path() else {
            return prefs;
        };
        let Ok(text) = fs::read_to_string(path) else {
            return prefs;
        };
        for line in text.lines() {
            if let Some((k, v)) = line.split_once('=') {
                match (k.trim(), v.trim()) {
                    ("theme", "dark") => prefs.theme_mode = ThemeMode::Dark,
                    ("theme", "light") => prefs.theme_mode = ThemeMode::Light,
                    ("lang", "en") => prefs.lang = Lang::En,
                    ("lang", "zh") => prefs.lang = Lang::ZhCn,
                    ("sidebar", "collapsed") => prefs.sidebar_collapsed = true,
                    ("sidebar", "expanded") => prefs.sidebar_collapsed = false,
                    ("auto_scan", "false") => prefs.auto_scan_on_launch = false,
                    ("auto_scan", "true") => prefs.auto_scan_on_launch = true,
                    ("launch_at_login", "true") => prefs.launch_at_login = true,
                    ("launch_at_login", "false") => prefs.launch_at_login = false,
                    ("gemini_backup", "true") => prefs.gemini_backup_enabled = true,
                    ("gemini_backup", "false") => prefs.gemini_backup_enabled = false,
                    ("gemini_backup_lock", "true") => prefs.gemini_backup_lock = true,
                    ("gemini_backup_lock", "false") => prefs.gemini_backup_lock = false,
                    ("workspace", path) if !path.is_empty() => {
                        prefs.last_workspace = Some(PathBuf::from(path));
                    }
                    _ => {}
                }
            }
        }
        prefs
    }

    pub(super) fn resolved_workspace(&self) -> Option<PathBuf> {
        if let Some(path) = self.last_workspace.as_ref().filter(|p| p.is_dir()) {
            return Some(path.clone());
        }
        let home = dirs::home_dir()?;
        for candidate in [
            "Workspace",
            "Projects",
            "Code",
            "Developer",
            "dev",
            "src",
            "repos",
        ] {
            let path = home.join(candidate);
            if path.is_dir() {
                return Some(path);
            }
        }
        None
    }

    fn save(&self) -> io::Result<()> {
        let path = Self::file_path()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "preferences directory"))?;
        let dir = path.parent().expect("preferences file has a parent");
        fs::create_dir_all(dir)?;
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let (temp, mut file) = loop {
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let temp = dir.join(format!(".preferences-{}-{seq}.tmp", std::process::id()));
            match fs::File::create_new(&temp) {
                Ok(file) => break (temp, file),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        };
        let result = (|| {
            let theme = if self.theme_mode.is_dark() {
                "dark"
            } else {
                "light"
            };
            let lang = if self.lang.is_en() { "en" } else { "zh" };
            let sidebar = if self.sidebar_collapsed {
                "collapsed"
            } else {
                "expanded"
            };
            let b = |v: bool| if v { "true" } else { "false" };
            writeln!(
                file,
                "theme={theme}\nlang={lang}\nsidebar={sidebar}\nauto_scan={}\nlaunch_at_login={}\ngemini_backup={}\ngemini_backup_lock={}",
                b(self.auto_scan_on_launch),
                b(self.launch_at_login),
                b(self.gemini_backup_enabled),
                b(self.gemini_backup_lock),
            )?;
            if let Some(ws) = &self.last_workspace {
                let raw = ws.to_string_lossy();
                if !raw.contains('\n') && !raw.contains('\r') {
                    writeln!(file, "workspace={raw}")?;
                }
            }
            drop(file);
            fs::rename(&temp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result
    }
}

#[cfg(not(test))]
pub(super) fn reconcile_guards_on_launch(prefs: &UserPrefs) {
    use crate::gemini_guard::{backup, launchd};
    if prefs.gemini_backup_enabled
        && !launchd::is_plist_installed(launchd::BACKUP_LABEL)
        && let Some(dir) = backup::default_tasks_dir()
    {
        let _ = launchd::sync_backup_agent(true, prefs.gemini_backup_lock, &dir);
        let _ = backup::run_intercept(&dir, prefs.gemini_backup_lock, false);
    }
    if prefs.gemini_notify.enabled
        && !launchd::is_plist_installed(launchd::NOTIFY_LABEL)
        && let Some(cfg_path) = GeminiNotifyConfig::default_config_path()
    {
        let _ = prefs.gemini_notify.save(&cfg_path);
        let _ = launchd::sync_notify_agent(true, &cfg_path);
    }
}

#[cfg(test)]
pub(super) fn reconcile_guards_on_launch(_prefs: &UserPrefs) {}

impl SweeperApp {
    pub(super) fn save_preferences(&mut self) {
        if let Err(error) = self.prefs.save() {
            let message = self.prefs.lang.t(
                "更改已应用，本次偏好设置未能保存",
                "Changes applied. Your preferences could not be saved",
            );
            self.notices = Some(format!("{message} · {error}"));
        }
    }

    pub(super) fn confirm_disable_gemini_backup(&mut self) {
        self.prefs.gemini_backup_enabled = false;
        self.save_preferences();
        #[cfg(not(test))]
        {
            use crate::gemini_guard::{backup, launchd};
            let lang = self.prefs.lang;
            if let Some(dir) = backup::default_tasks_dir() {
                if let Err(e) = launchd::sync_backup_agent(false, false, &dir) {
                    self.notices = Some(format!(
                        "{} · {e}",
                        lang.t("卸载备份拦截服务失败", "Failed to unload backup guard")
                    ));
                    return;
                }
                match backup::run_restore(&dir, false) {
                    Ok(summary) => {
                        self.notices = Some(if lang.is_en() {
                            format!(
                                "Gemini backup guard disabled. Removed {} placeholder(s) to restore default backup behavior.",
                                summary.restored
                            )
                        } else {
                            format!(
                                "已关闭 Gemini 备份拦截，并移除 {} 个占位文件以恢复默认备份能力。",
                                summary.restored
                            )
                        });
                    }
                    Err(e) => {
                        self.notices = Some(format!(
                            "{} · {e}",
                            lang.t("恢复默认备份占位失败", "Failed to remove backup placeholders")
                        ));
                    }
                }
            }
            self.guard_status = Some(GuardStatus::query());
        }
    }

    fn apply_backup_guard(&mut self, run_now: bool) {
        #[cfg(not(test))]
        {
            use crate::gemini_guard::{backup, launchd};
            let lang = self.prefs.lang;
            let Some(dir) = backup::default_tasks_dir() else {
                return;
            };
            if let Err(e) = launchd::sync_backup_agent(
                self.prefs.gemini_backup_enabled,
                self.prefs.gemini_backup_lock,
                &dir,
            ) {
                self.notices = Some(format!(
                    "{} · {e}",
                    lang.t(
                        "更新 Gemini 备份拦截服务失败",
                        "Failed to update Gemini backup guard"
                    )
                ));
                return;
            }
            if run_now && self.prefs.gemini_backup_enabled {
                match backup::run_intercept(&dir, self.prefs.gemini_backup_lock, false) {
                    Ok(s) => {
                        self.notices = Some(if lang.is_en() {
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
                        self.notices = Some(format!(
                            "{} · {e}",
                            lang.t("执行备份拦截失败", "Failed to run backup interception")
                        ));
                    }
                }
            }
            self.guard_status = Some(GuardStatus::query());
        }
        #[cfg(test)]
        let _ = run_now;
    }

    fn apply_notify_guard(&mut self, sync_agent: bool) {
        #[cfg(not(test))]
        {
            use crate::gemini_guard::launchd;
            let lang = self.prefs.lang;
            let Some(cfg_path) = GeminiNotifyConfig::default_config_path() else {
                return;
            };
            if let Err(e) = self.prefs.gemini_notify.save(&cfg_path) {
                self.notices = Some(format!(
                    "{} · {e}",
                    lang.t("保存 Gemini 提醒配置失败", "Failed to save Gemini Notify config")
                ));
                return;
            }
            if sync_agent {
                if let Err(e) =
                    launchd::sync_notify_agent(self.prefs.gemini_notify.enabled, &cfg_path)
                {
                    self.notices = Some(format!(
                        "{} · {e}",
                        lang.t(
                            "更新 Gemini 提醒后台服务失败",
                            "Failed to update Gemini Notify agent"
                        )
                    ));
                    return;
                }
                self.guard_status = Some(GuardStatus::query());
            }
        }
        #[cfg(test)]
        let _ = sync_agent;
    }

    fn apply_login_item(&mut self) {
        #[cfg(not(test))]
        {
            use crate::gemini_guard::launchd;
            let lang = self.prefs.lang;
            if let Err(e) = launchd::sync_login_agent(self.prefs.launch_at_login) {
                self.notices = Some(format!(
                    "{} · {e}",
                    lang.t("更新开机自启动设置失败", "Failed to update Launch at Login")
                ));
            }
        }
    }

    pub(super) fn preferences(&mut self, ui: &mut Ui<'_>) {
        if let Some(FileDialogOutcome::Chosen([p])) = ui.file_dialog_outcome("prefs-workspace") {
            let _ = self.set_root(p.clone());
        }
        if self.gemini_sounds.is_empty() {
            self.gemini_sounds = list_system_sounds();
        }
        if self.guard_status.is_none() {
            self.guard_status = Some(GuardStatus::query());
        }

        let original = self.prefs.clone();
        let lang = original.lang;
        let pal = self.palette();
        let avail_w = ui.available_width();
        let compact = avail_w < 720.;
        let two_col = avail_w >= 860.;
        let inset = if compact { 20 } else { 28 };
        let workspace_path = self.root.clone();
        let workspace_text = workspace_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| lang.t("未设置默认目录", "No default workspace").to_owned());
        let history_path = UserPrefs::history_path();
        let history_dir = history_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "—".to_owned());
        let config_path = UserPrefs::file_path();
        let config_file = config_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "—".to_owned());
        let notify_cfg_path = GeminiNotifyConfig::default_config_path();
        let notify_cfg_file = notify_cfg_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "—".to_owned());
        let busy = self.worker.is_some();
        let status = self.guard_status.unwrap_or_default();

        let mut request_disable_backup = false;
        let mut run_backup_now = false;
        let mut test_notify_now = false;

        ui.scroll()
            .fill()
            .px(inset)
            .py(inset)
            .items_center()
            .children(|ui| {
                ui.column()
                    .w_fill()
                    .max_w(if two_col { 980 } else { 720 })
                    .gap(20)
                    .children(|ui| {
                        // macOS System Settings style header
                        ui.row().w_fill().items_center().gap(12).children(|ui| {
                            ui.column().w_fill().gap(4).children(|ui| {
                                ui.heading(lang.t("偏好设置", "Preferences"))
                                    .text_size(if compact { 24 } else { 26 })
                                    .text_color(pal.ink);
                                ui.text(lang.t(
                                    "更改即时生效，自动保存在本机。",
                                    "Changes apply immediately and are saved locally.",
                                ))
                                .text_sm()
                                .text_color(pal.muted);
                            });
                            ui.row()
                                .px(11)
                                .py(5)
                                .rounded(999)
                                .bg(pal.surface)
                                .border(1, pal.line)
                                .items_center()
                                .gap(6)
                                .children(|ui| {
                                    ui.icon(Icon::ShieldCheck).size(13).text_color(pal.accent);
                                    ui.text(format!("Sweeper v{}", env!("CARGO_PKG_VERSION")))
                                        .text_size(12)
                                        .font_medium()
                                        .text_color(pal.muted);
                                });
                        });

                        // Aligned 2-column grid rows on wide desktop windows; stacked on compact windows
                        if two_col {
                            ui.row().w_fill().items_stretch().gap(18).children(|ui| {
                                self.prefs_appearance_group(ui, pal, lang, true);
                                self.prefs_scan_group(
                                    ui,
                                    pal,
                                    lang,
                                    workspace_path.as_deref(),
                                    &workspace_text,
                                    busy,
                                    true,
                                );
                            });
                            ui.row().w_fill().items_stretch().gap(18).children(|ui| {
                                self.prefs_general_group(ui, pal, lang, true);
                                self.prefs_data_safety_group(
                                    ui,
                                    pal,
                                    lang,
                                    history_path.as_deref(),
                                    &history_dir,
                                    &config_file,
                                    &notify_cfg_file,
                                    true,
                                );
                            });
                            ui.row().w_fill().items_stretch().gap(18).children(|ui| {
                                self.prefs_gemini_backup_group(
                                    ui,
                                    pal,
                                    lang,
                                    status,
                                    true,
                                    &mut request_disable_backup,
                                    &mut run_backup_now,
                                );
                                self.prefs_gemini_notify_group(
                                    ui,
                                    pal,
                                    lang,
                                    status,
                                    true,
                                    &mut test_notify_now,
                                );
                            });
                        } else {
                            self.prefs_appearance_group(ui, pal, lang, false);
                            self.prefs_general_group(ui, pal, lang, false);
                            self.prefs_scan_group(
                                ui,
                                pal,
                                lang,
                                workspace_path.as_deref(),
                                &workspace_text,
                                busy,
                                false,
                            );
                            self.prefs_gemini_backup_group(
                                ui,
                                pal,
                                lang,
                                status,
                                false,
                                &mut request_disable_backup,
                                &mut run_backup_now,
                            );
                            self.prefs_gemini_notify_group(
                                ui,
                                pal,
                                lang,
                                status,
                                false,
                                &mut test_notify_now,
                            );
                            self.prefs_data_safety_group(
                                ui,
                                pal,
                                lang,
                                history_path.as_deref(),
                                &history_dir,
                                &config_file,
                                &notify_cfg_file,
                                false,
                            );
                        }
                    });
            });

        if request_disable_backup {
            ui.open_dialog("disable-gemini-backup");
        }
        if run_backup_now {
            self.apply_backup_guard(true);
        }
        if test_notify_now {
            let cfg = self.prefs.gemini_notify.clone();
            std::thread::spawn(move || {
                crate::gemini_guard::notify::send_test_notification(&cfg, NotifyEvent::Complete);
            });
        }

        if self.prefs.theme_mode != original.theme_mode {
            self.apply_theme(ui);
        }
        if self.prefs.lang != original.lang {
            ui.set_locale(self.prefs.lang.cpui_locale());
            self.browse.clear_scopes();
        }
        if self.prefs.launch_at_login != original.launch_at_login {
            self.apply_login_item();
        }
        if self.prefs.gemini_backup_enabled != original.gemini_backup_enabled
            || self.prefs.gemini_backup_lock != original.gemini_backup_lock
        {
            self.apply_backup_guard(self.prefs.gemini_backup_enabled);
        }
        if self.prefs.gemini_notify != original.gemini_notify {
            let agent_toggled = self.prefs.gemini_notify.enabled != original.gemini_notify.enabled;
            self.apply_notify_guard(agent_toggled);
        }
        if self.prefs != original {
            self.save_preferences();
        }
    }

    fn prefs_appearance_group(&mut self, ui: &mut Ui<'_>, pal: Palette, lang: Lang, stretch: bool) {
        settings_group(ui, pal, lang.t("外观", "Appearance"), stretch, |ui| {
            ui.row()
                .w_fill()
                .when(stretch, |r| r.h_fill().items_center())
                .p(14)
                .gap(12)
                .children(|ui| {
                    for (mode, label) in [
                        (ThemeMode::Light, lang.t("浅色", "Light")),
                        (ThemeMode::Dark, lang.t("深色", "Dark")),
                    ] {
                        theme_card(ui, &mut self.prefs.theme_mode, mode, label, pal, stretch);
                    }
                });
        });
    }

    fn prefs_general_group(&mut self, ui: &mut Ui<'_>, pal: Palette, lang: Lang, stretch: bool) {
        settings_group(ui, pal, lang.t("通用", "General"), stretch, |ui| {
            let language = lang.t("界面语言", "Interface language");
            setting_row(
                ui,
                pal,
                Icon::Globe,
                pal.blue,
                pal.blue_tint,
                language,
                None,
                |ui| {
                    ui.select(
                        &mut self.prefs.lang,
                        &[(Lang::ZhCn, "简体中文"), (Lang::En, "English")],
                    )
                    .w(122)
                    .aria_label(language);
                },
            );
            ui.separator();
            let sidebar = lang.t("紧凑侧栏", "Compact sidebar");
            setting_row(
                ui,
                pal,
                Icon::Sidebar,
                pal.muted,
                pal.paper,
                sidebar,
                Some(lang.t(
                    "仅显示导航图标，给扫描列表留出更多空间。",
                    "Show icons only to give lists more breathing room.",
                )),
                |ui| {
                    ui.switch(&mut self.prefs.sidebar_collapsed, "")
                        .aria_label(sidebar);
                },
            );
            ui.separator();
            let auto_scan = lang.t("启动时自动扫描", "Auto-scan on launch");
            setting_row(
                ui,
                pal,
                Icon::Refresh,
                pal.accent,
                pal.accent_tint,
                auto_scan,
                Some(lang.t(
                    "打开 Sweeper 后自动检查工作区与缓存占用。",
                    "Automatically scan workspace and caches on startup.",
                )),
                |ui| {
                    ui.switch(&mut self.prefs.auto_scan_on_launch, "")
                        .aria_label(auto_scan);
                },
            );
            ui.separator();
            let login_title = lang.t("开机自动启动", "Launch at login");
            setting_row(
                ui,
                pal,
                Icon::Power,
                pal.blue,
                pal.blue_tint,
                login_title,
                Some(lang.t(
                    "登录 macOS 时自动打开 Sweeper（守护服务独立由 launchd 托管）。",
                    "Start Sweeper automatically at macOS login (guards run independently via launchd).",
                )),
                |ui| {
                    ui.switch(&mut self.prefs.launch_at_login, "")
                        .aria_label(login_title);
                },
            );
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn prefs_scan_group(
        &mut self,
        ui: &mut Ui<'_>,
        pal: Palette,
        lang: Lang,
        workspace_path: Option<&Path>,
        workspace_text: &str,
        busy: bool,
        stretch: bool,
    ) {
        settings_group(
            ui,
            pal,
            lang.t("工作区与扫描范围", "Workspace & Scan Scope"),
            stretch,
            |ui| {
                let ws_title = lang.t("默认项目工作区", "Default project workspace");
                setting_row(
                    ui,
                    pal,
                    Icon::Folder,
                    pal.accent,
                    pal.accent_tint,
                    ws_title,
                    Some(workspace_text),
                    |ui| {
                        ui.row().items_center().gap(6).children(|ui| {
                            #[cfg(target_os = "macos")]
                            if let Some(dir) = workspace_path
                                && ui
                                    .button(lang.t("在访达中显示", "Reveal in Finder"))
                                    .small()
                                    .ghost()
                                    .icon(Icon::FolderOpen)
                                    .icon_only()
                                    .tooltip(lang.t("在访达中显示", "Reveal in Finder"))
                                    .clicked()
                            {
                                reveal_in_finder(dir);
                            }
                            if ui
                                .button(lang.t("更换…", "Change…"))
                                .small()
                                .outline()
                                .disabled(busy)
                                .clicked()
                            {
                                let mut dialog = FileDialog::open_folder().title(lang.t(
                                    "选择默认项目工作区",
                                    "Choose Default Project Workspace",
                                ));
                                if let Some(p) = &self.root {
                                    dialog = dialog.directory(p);
                                }
                                ui.show_file_dialog("prefs-workspace", dialog);
                            }
                        });
                    },
                );
                ui.separator();
                let global_title = lang.t("包含开发缓存", "Include dev caches");
                setting_row(
                    ui,
                    pal,
                    Icon::Database,
                    pal.blue,
                    pal.blue_tint,
                    global_title,
                    Some(lang.t(
                        "扫描 Cargo、Gradle、npm、Homebrew 等本机工具链缓存。",
                        "Scan shared Cargo, Gradle, npm, and Homebrew caches.",
                    )),
                    |ui| {
                        ui.switch(&mut self.options.include_global, "")
                            .aria_label(global_title);
                    },
                );
                ui.separator();
                let ai_title = lang.t("包含 AI 缓存", "Include AI caches");
                setting_row(
                    ui,
                    pal,
                    Icon::Sparkle,
                    pal.ochre,
                    pal.ochre_tint,
                    ai_title,
                    Some(lang.t(
                        "扫描 Codex、Claude、Cursor、Gemini 等临时文件与任务备份。",
                        "Scan Codex, Claude, Cursor, and Gemini temp caches.",
                    )),
                    |ui| {
                        ui.switch(&mut self.options.include_ai, "")
                            .aria_label(ai_title);
                    },
                );
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn prefs_gemini_backup_group(
        &mut self,
        ui: &mut Ui<'_>,
        pal: Palette,
        lang: Lang,
        status: GuardStatus,
        stretch: bool,
        request_disable_backup: &mut bool,
        run_backup_now: &mut bool,
    ) {
        let enabled = self.prefs.gemini_backup_enabled;
        let status_text = if enabled {
            if lang.is_en() {
                if status.backup_stats.total_tasks > 0 {
                    format!(
                        "Active · {}/{} tasks protected",
                        status.backup_stats.protected_tasks, status.backup_stats.total_tasks
                    )
                } else {
                    "Active · WatchPaths".to_owned()
                }
            } else if status.backup_stats.total_tasks > 0 {
                format!(
                    "保护中 · 已拦截 {}/{} 个任务",
                    status.backup_stats.protected_tasks, status.backup_stats.total_tasks
                )
            } else {
                "保护中 · 事件驱动".to_owned()
            }
        } else {
            lang.t("已关闭", "Disabled").to_owned()
        };

        settings_group(
            ui,
            pal,
            lang.t("Gemini 备份拦截", "Gemini Backup Guard"),
            stretch,
            |ui| {
                // Status & quick action header
                ui.row()
                    .w_fill()
                    .px(15)
                    .py(10)
                    .items_center()
                    .gap(8)
                    .children(|ui| {
                        status_pill(
                            ui,
                            pal,
                            &status_text,
                            enabled && (status.backup_loaded || cfg!(test)),
                        );
                        ui.spacer();
                        if ui
                            .button(lang.t("立即拦截", "Run Now"))
                            .small()
                            .outline()
                            .disabled(!enabled)
                            .clicked()
                        {
                            *run_backup_now = true;
                        }
                    });
                ui.separator();

                let backup_title = lang.t("自动备份拦截", "Auto-backup interception");
                setting_row(
                    ui,
                    pal,
                    Icon::ShieldCheck,
                    if enabled { pal.accent } else { pal.muted },
                    if enabled { pal.accent_tint } else { pal.paper },
                    backup_title,
                    Some(lang.t(
                        "默认开启：以 0 字节只读占位阻止 Gemini 大量拷贝工作区文件到 backup/。",
                        "On by default: blocks massive workspace copies to backup/ via 0-byte placeholders.",
                    )),
                    |ui| {
                        let mut toggle = self.prefs.gemini_backup_enabled;
                        ui.switch(&mut toggle, "").aria_label(backup_title);
                        if self.prefs.gemini_backup_enabled && !toggle {
                            // Require secondary confirmation before turning off protection.
                            *request_disable_backup = true;
                        } else if !self.prefs.gemini_backup_enabled && toggle {
                            self.prefs.gemini_backup_enabled = true;
                        }
                    },
                );
                ui.separator();

                let lock_title = lang.t("不可变硬锁 (chflags uchg)", "Immutable lock (chflags uchg)");
                setting_row(
                    ui,
                    pal,
                    Icon::Lock,
                    pal.ochre,
                    pal.ochre_tint,
                    lock_title,
                    Some(lang.t(
                        "防止程序删掉占位文件后重建目录；关闭拦截时会自动解锁清理。",
                        "Prevents unlink+mkdir bypass; automatically unlocked when guard is disabled.",
                    )),
                    |ui| {
                        ui.switch(&mut self.prefs.gemini_backup_lock, "")
                            .disabled(!enabled)
                            .aria_label(lock_title);
                    },
                );
                ui.separator();

                setting_row(
                    ui,
                    pal,
                    Icon::Info,
                    pal.blue,
                    pal.blue_tint,
                    lang.t("静默拦截提示", "Silent interception tip"),
                    Some(lang.t(
                        "在 Gemini 设置中关闭「Manage alerts for failed backups」，即可零弹窗静默跳过。",
                        "Turn off \"Manage alerts for failed backups\" in Gemini Settings for zero alerts.",
                    )),
                    |_| {},
                );

                if stretch {
                    ui.spacer();
                }
                ui.separator();
                ui.row()
                    .w_fill()
                    .px(15)
                    .py(10)
                    .items_center()
                    .gap(6)
                    .children(|ui| {
                        ui.icon(Icon::Zap).size(13).text_color(pal.muted);
                        ui.text(lang.t(
                            "基于 macOS launchd WatchPaths 监听 ~/.gemini/tasks，空闲 0% CPU · 0 MB 内存。",
                            "Driven by macOS launchd WatchPaths on ~/.gemini/tasks · 0% idle CPU & 0 MB RAM.",
                        ))
                        .text_size(11.5)
                        .text_color(pal.muted)
                        .truncate();
                    });
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn prefs_gemini_notify_group(
        &mut self,
        ui: &mut Ui<'_>,
        pal: Palette,
        lang: Lang,
        status: GuardStatus,
        stretch: bool,
        test_notify_now: &mut bool,
    ) {
        let enabled = self.prefs.gemini_notify.enabled;
        let status_text = if enabled {
            if status.notify_loaded {
                lang.t("监听中 · kqueue", "Watching · kqueue")
            } else {
                lang.t("已启用", "Enabled")
            }
        } else {
            lang.t("已关闭", "Disabled")
        };

        let sound_options: Vec<(String, String)> = self
            .gemini_sounds
            .iter()
            .map(|s| (s.name.clone(), s.name.clone()))
            .collect();

        settings_group(
            ui,
            pal,
            lang.t("Gemini 任务提醒", "Gemini Task Notify"),
            stretch,
            |ui| {
                // Status & Test button header
                ui.row()
                    .w_fill()
                    .px(15)
                    .py(10)
                    .items_center()
                    .gap(8)
                    .children(|ui| {
                        status_pill(ui, pal, status_text, enabled && status.notify_loaded);
                        ui.spacer();
                        if ui
                            .button(lang.t("测试提醒", "Test Notify"))
                            .small()
                            .outline()
                            .icon(Icon::Bell)
                            .clicked()
                        {
                            *test_notify_now = true;
                        }
                    });
                ui.separator();

                let notify_title = lang.t("启用任务与授权提醒", "Enable task notifications");
                setting_row(
                    ui,
                    pal,
                    Icon::Bell,
                    if enabled { pal.accent } else { pal.muted },
                    if enabled { pal.accent_tint } else { pal.paper },
                    notify_title,
                    Some(lang.t(
                        "监听 Gemini 日志，在任务完成或等待授权时播放提示音并弹出通知。",
                        "Watches Gemini logs via kqueue for task completion and approval prompts.",
                    )),
                    |ui| {
                        ui.switch(&mut self.prefs.gemini_notify.enabled, "")
                            .aria_label(notify_title);
                    },
                );
                ui.separator();

                // Complete sound picker + preview
                let complete_label = lang.t("任务完成提示音", "Task complete sound");
                let vol = self.prefs.gemini_notify.sound_volume;
                setting_row(
                    ui,
                    pal,
                    Icon::VolumeHigh,
                    pal.accent,
                    pal.accent_tint,
                    complete_label,
                    None,
                    |ui| {
                        ui.row().items_center().gap(6).children(|ui| {
                            ui.select(&mut self.prefs.gemini_notify.sound_complete, &sound_options)
                                .w(118)
                                .aria_label(complete_label);
                            let preview_label =
                                lang.t("试听完成提示音", "Preview complete sound");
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

                // Blocked/approval sound picker + preview
                let blocked_label = lang.t("需要授权提示音", "Approval needed sound");
                setting_row(
                    ui,
                    pal,
                    Icon::Bell,
                    pal.ochre,
                    pal.ochre_tint,
                    blocked_label,
                    None,
                    |ui| {
                        ui.row().items_center().gap(6).children(|ui| {
                            ui.select(&mut self.prefs.gemini_notify.sound_blocked, &sound_options)
                                .w(118)
                                .aria_label(blocked_label);
                            let preview_label =
                                lang.t("试听授权提示音", "Preview approval sound");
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
                setting_row(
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
                setting_row(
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

                // Min duration threshold (seconds)
                let min_dur_label = lang.t("最短耗时阈值", "Min duration (seconds)");
                setting_row(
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

                // Quiet hours (HH:MM-HH:MM)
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
                setting_row(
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
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn prefs_data_safety_group(
        &self,
        ui: &mut Ui<'_>,
        pal: Palette,
        lang: Lang,
        history_path: Option<&Path>,
        history_dir: &str,
        config_file: &str,
        notify_cfg_file: &str,
        stretch: bool,
    ) {
        settings_group(
            ui,
            pal,
            lang.t("本地数据与安全", "Local Data & Safety"),
            stretch,
            |ui| {
                setting_row(
                    ui,
                    pal,
                    Icon::History,
                    pal.muted,
                    pal.paper,
                    lang.t("清理历史账本", "Cleanup history store"),
                    Some(history_dir),
                    |ui| {
                        ui.row().items_center().gap(4).children(|ui| {
                            #[cfg(target_os = "macos")]
                            if let Some(dir) = history_path
                                && dir.exists()
                                && ui
                                    .button(lang.t("在访达中显示", "Reveal in Finder"))
                                    .small()
                                    .ghost()
                                    .icon(Icon::FolderOpen)
                                    .icon_only()
                                    .tooltip(lang.t("在访达中显示", "Reveal in Finder"))
                                    .clicked()
                            {
                                reveal_in_finder(dir);
                            }
                            if ui
                                .button(lang.t("复制历史路径", "Copy history path"))
                                .small()
                                .ghost()
                                .icon(Icon::Copy)
                                .icon_only()
                                .tooltip(lang.t("复制目录路径", "Copy folder path"))
                                .clicked()
                            {
                                ui.copy_text(history_dir);
                            }
                        });
                    },
                );
                ui.separator();
                setting_row(
                    ui,
                    pal,
                    Icon::Settings,
                    pal.muted,
                    pal.paper,
                    lang.t("偏好配置文件", "Preferences file"),
                    Some(config_file),
                    |ui| {
                        if ui
                            .button(lang.t("复制配置路径", "Copy config path"))
                            .small()
                            .ghost()
                            .icon(Icon::Copy)
                            .icon_only()
                            .tooltip(lang.t("复制文件路径", "Copy file path"))
                            .clicked()
                        {
                            ui.copy_text(config_file);
                        }
                    },
                );
                ui.separator();
                setting_row(
                    ui,
                    pal,
                    Icon::Bell,
                    pal.muted,
                    pal.paper,
                    lang.t("Gemini 提醒配置", "Gemini Notify config"),
                    Some(notify_cfg_file),
                    |ui| {
                        if ui
                            .button(lang.t("复制提醒配置路径", "Copy notify config path"))
                            .small()
                            .ghost()
                            .icon(Icon::Copy)
                            .icon_only()
                            .tooltip(lang.t("复制文件路径", "Copy file path"))
                            .clicked()
                        {
                            ui.copy_text(notify_cfg_file);
                        }
                    },
                );
                ui.separator();
                setting_row(
                    ui,
                    pal,
                    Icon::ShieldCheck,
                    pal.accent,
                    pal.accent_tint,
                    lang.t("安全回收保障", "Safe Trash-first policy"),
                    Some(lang.t(
                        "默认仅移入系统废纸篓，清理前自动复核文件指纹与版本库边界。",
                        "Items go to Trash by default with pre-clean stamp & VCS checks.",
                    )),
                    |_| {},
                );
            },
        );
    }
}

fn status_pill(ui: &mut Ui<'_>, pal: Palette, label: &str, active: bool) {
    let fg = if active { pal.accent } else { pal.muted };
    let bg = if active { pal.accent_tint } else { pal.paper };
    ui.row()
        .px(9)
        .py(4)
        .rounded(999)
        .bg(bg)
        .border(1, if active { pal.accent.alpha(0.35) } else { pal.line })
        .items_center()
        .gap(6)
        .children(|ui| {
            ui.column().size(6, 6).rounded(999).bg(fg).children(|_| {});
            ui.text(label).text_size(11.5).font_medium().text_color(fg);
        });
}

#[cfg(target_os = "macos")]
fn reveal_in_finder(path: &Path) {
    let _ = std::process::Command::new("/usr/bin/open")
        .arg("-R")
        .arg(path)
        .spawn();
}

/// Note: In `cpui`, never call `.overflow_hidden()` on an auto-height column inside `ui.scroll()`,
/// as it collapses the container height to zero.
fn settings_group(
    ui: &mut Ui<'_>,
    pal: Palette,
    title: &str,
    stretch: bool,
    body: impl FnOnce(&mut Ui<'_>),
) {
    ui.column()
        .w_fill()
        .when(stretch, |c| c.h_fill())
        .gap(8)
        .children(|ui| {
            ui.row().px(4).children(|ui| {
                ui.text(title)
                    .text_size(12.5)
                    .font_semibold()
                    .text_color(pal.muted);
            });
            ui.column()
                .w_fill()
                .when(stretch, |c| c.h_fill())
                .bg(pal.surface)
                .rounded(12)
                .border(1, pal.line)
                .children(body);
        });
}

#[allow(clippy::too_many_arguments)]
fn setting_row(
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
        .h(62)
        .px(15)
        .py(8)
        .gap(12)
        .items_center()
        .children(|ui| {
            tile(ui, icon, icon_color, icon_bg, 30);
            ui.column().w_fill().gap(2).children(|ui| {
                ui.text(title)
                    .font_medium()
                    .text_size(13.5)
                    .text_color(pal.ink);
                if let Some(detail) = detail {
                    ui.text(detail)
                        .text_size(12)
                        .text_color(pal.muted)
                        .truncate()
                        .tooltip(detail);
                }
            });
            control(ui);
        });
}

fn theme_card(
    ui: &mut Ui<'_>,
    current: &mut ThemeMode,
    mode: ThemeMode,
    label: &str,
    pal: Palette,
    stretch: bool,
) {
    let active = *current == mode;
    let border = if active { pal.accent } else { pal.line };
    let ((preview, radio), card) = ui
        .column()
        .w_fill()
        .gap(8)
        .p(8)
        .rounded(10)
        .border(if active { 2 } else { 1 }, border)
        .bg(if active {
            pal.accent_tint.mix(pal.surface, 0.55)
        } else {
            pal.paper
        })
        .hover(|s| s.border(if active { 2 } else { 1 }, pal.accent))
        .focus_within(|s| s.ring(2, pal.accent))
        .children_with_response(|ui| {
            let preview = ui
                .canvas(Sizing::FILL, if stretch { 104 } else { 84 })
                .rounded(6)
                .paint(|p| theme_preview(p, Palette::for_mode(mode.is_dark())));
            let radio = ui
                .row()
                .w_fill()
                .px(3)
                .py(2)
                .children(|ui| ui.radio(current, mode, label).response());
            (preview, radio)
        });
    if card.hovered() {
        ui.set_cursor(CursorIcon::Pointer);
    }
    if card.clicked() || preview.clicked() {
        *current = mode;
        ui.focus(&radio);
    }
}

fn theme_preview(p: &mut Painter<'_>, pal: Palette) {
    let (width, height) = p.size();
    if width < 10. {
        return;
    }
    p.rounded(
        Rect::new(0., 0., width, height),
        6.,
        pal.accent_tint.mix(pal.sidebar, 0.45),
    );
    let w = (width - 20.).clamp(1., 176.);
    let x = (width - w) * 0.5;
    let y = 9.;
    let h = height - 18.;
    let rail = (w * 0.26).round();
    let right = x + rail + 8.;
    let body = w - rail - 17.;
    p.rounded(Rect::new(x, y + 2., w, h), 5., pal.line_strong);
    p.rounded(Rect::new(x, y, w, h), 5., pal.line_strong);
    p.rounded(Rect::new(x + 1., y + 1., w - 2., h - 2.), 4., pal.surface);
    p.rounded(Rect::new(x + 2., y + 2., rail, h - 4.), 3., pal.sidebar);
    for (i, dot) in [0xff5f57u32, 0xfebc2eu32, 0x28c840u32]
        .into_iter()
        .enumerate()
    {
        p.rounded(
            Rect::new(x + 6. + i as f32 * 5., y + 6., 3., 3.),
            1.5,
            Color::hex(dot),
        );
    }
    p.rounded(
        Rect::new(x + 5., y + 17., rail - 6., 8.),
        2.,
        pal.accent_tint,
    );
    for (i, length) in [0.52, 0.64, 0.4].into_iter().enumerate() {
        let color = if i == 0 { pal.accent } else { pal.line_strong };
        p.rounded(
            Rect::new(x + 9., y + 20. + 9. * i as f32, rail * length, 2.),
            1.,
            color,
        );
    }
    p.rounded(Rect::new(right, y + 9., body * 0.48, 3.5), 1.75, pal.ink);
    p.rounded(Rect::new(right, y + 19., body, 8.), 3., pal.accent_tint);
    p.rounded(Rect::new(right, y + 19., body * 0.60, 8.), 3., pal.accent);
    for (i, length) in [0.48, 0.31, 0.40].into_iter().enumerate() {
        let top = y + 34. + 8. * i as f32;
        p.rounded(
            Rect::new(right, top, body * length, 2.),
            1.,
            pal.line_strong,
        );
        p.rounded(
            Rect::new(right + body * 0.80, top, body * 0.20, 2.),
            1.,
            pal.line_strong,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Tab;
    use cpui::accesskit::{Action, ActionRequest, Role, TreeId};
    use cpui::{Context, Offscreen};

    #[test]
    fn preferences_cards_render_with_nonzero_bounds_and_respond_to_clicks() {
        let mut app = SweeperApp {
            tab: Tab::Settings,
            ..Default::default()
        };
        app.prefs.lang = Lang::En;
        app.prefs.theme_mode = ThemeMode::Light;
        app.prefs.sidebar_collapsed = false;
        app.prefs.auto_scan_on_launch = true;
        app.prefs.launch_at_login = false;
        app.prefs.gemini_backup_enabled = true;

        // Render on a tall wide desktop window (1280x1400 -> 2-column grid with Row 3 visible)
        let mut target = Offscreen::new(1280., 1400., 1.).unwrap();
        let mut ctx = Context::new(app.palette().to_theme());
        ctx.frame(&mut target, &mut app);

        let nodes = ctx.accessibility().nodes;
        for expected in [
            "Dark",
            "Interface language",
            "Compact sidebar",
            "Auto-scan on launch",
            "Launch at login",
            "Change…",
            "Include dev caches",
            "Include AI caches",
            "Auto-backup interception",
            "Immutable lock (chflags uchg)",
            "Enable task notifications",
            "Task complete sound",
            "Preview complete sound",
            "Approval needed sound",
            "Preview approval sound",
            "Notification volume",
            "Mute when Gemini is active",
            "Min duration (seconds)",
            "Quiet hours",
            "Test Notify",
        ] {
            let (_, node) = nodes
                .iter()
                .find(|(_, n)| n.label() == Some(expected))
                .unwrap_or_else(|| panic!("expected control `{expected}` in Preferences"));
            let bounds = node
                .bounds()
                .unwrap_or_else(|| panic!("expected bounds for `{expected}`"));
            assert!(
                bounds.x1 > bounds.x0 && bounds.y1 > bounds.y0,
                "control `{expected}` collapsed to zero size: {bounds:?}"
            );
        }

        // Verify 2-column grid actually lays out left & right columns side-by-side with no overlap
        let dark_bounds = nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Dark"))
            .and_then(|(_, n)| n.bounds())
            .expect("Dark bounds");
        let dev_cache_bounds = nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Include dev caches"))
            .and_then(|(_, n)| n.bounds())
            .expect("Include dev caches bounds");
        assert!(
            dev_cache_bounds.x0 > dark_bounds.x1,
            "expected two-column layout at 1280px: left={dark_bounds:?}, right={dev_cache_bounds:?}"
        );

        // Verify row 2 cards (General vs Local Data & Safety) are horizontally aligned
        let lang_bounds = nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Interface language"))
            .and_then(|(_, n)| n.bounds())
            .expect("Interface language bounds");
        let copy_history_bounds = nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Copy history path"))
            .and_then(|(_, n)| n.bounds())
            .expect("Copy history path bounds");
        assert!(
            (lang_bounds.y0 - copy_history_bounds.y0).abs() < 8.0,
            "expected Row 2 cards to align vertically: left={lang_bounds:?}, right={copy_history_bounds:?}"
        );

        // Verify Row 3 cards (Gemini Backup Guard vs Gemini Task Notify) are horizontally aligned
        let backup_bounds = nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Auto-backup interception"))
            .and_then(|(_, n)| n.bounds())
            .expect("Auto-backup interception bounds");
        let notify_bounds = nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Enable task notifications"))
            .and_then(|(_, n)| n.bounds())
            .expect("Enable task notifications bounds");
        assert!(
            notify_bounds.x0 > backup_bounds.x1,
            "expected Row 3 two-column layout: left={backup_bounds:?}, right={notify_bounds:?}"
        );
        assert!(
            (backup_bounds.y0 - notify_bounds.y0).abs() < 8.0,
            "expected Row 3 cards to align vertically: left={backup_bounds:?}, right={notify_bounds:?}"
        );

        // Click the Dark theme radio and verify state updates
        let dark_radio = nodes
            .iter()
            .find(|(_, n)| n.role() == Role::RadioButton && n.label() == Some("Dark"))
            .expect("Dark radio button")
            .0;
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: dark_radio,
            data: None,
        }));
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.prefs.theme_mode, ThemeMode::Dark);

        // Toggle Auto-scan switch and verify state updates
        let auto_scan_switch = ctx
            .accessibility()
            .nodes
            .into_iter()
            .find(|(_, n)| n.role() == Role::Switch && n.label() == Some("Auto-scan on launch"))
            .expect("Auto-scan switch")
            .0;
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: auto_scan_switch,
            data: None,
        }));
        ctx.frame(&mut target, &mut app);
        assert!(!app.prefs.auto_scan_on_launch);

        // Toggle Launch at login switch and verify state updates
        let login_switch = ctx
            .accessibility()
            .nodes
            .into_iter()
            .find(|(_, n)| n.role() == Role::Switch && n.label() == Some("Launch at login"))
            .expect("Launch at login switch")
            .0;
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: login_switch,
            data: None,
        }));
        ctx.frame(&mut target, &mut app);
        assert!(app.prefs.launch_at_login);

        // Clicking Auto-backup interception when ON must open confirmation dialog and keep it ON
        let backup_switch = ctx
            .accessibility()
            .nodes
            .into_iter()
            .find(|(_, n)| {
                n.role() == Role::Switch && n.label() == Some("Auto-backup interception")
            })
            .expect("Auto-backup switch")
            .0;
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: backup_switch,
            data: None,
        }));
        ctx.frame(&mut target, &mut app);
        assert!(
            app.prefs.gemini_backup_enabled,
            "backup guard must remain enabled until user confirms in warning dialog"
        );
        let confirm_btn = ctx
            .accessibility()
            .nodes
            .into_iter()
            .find(|(_, n)| n.role() == Role::Button && n.label() == Some("Confirm Disable"))
            .expect("Confirm Disable button in warning dialog")
            .0;
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: confirm_btn,
            data: None,
        }));
        ctx.frame(&mut target, &mut app);
        assert!(
            !app.prefs.gemini_backup_enabled,
            "backup guard should disable after secondary confirmation"
        );

        // Also verify compact single-column window (820x600) renders cleanly
        let mut compact_target = Offscreen::new(820., 600., 1.).unwrap();
        ctx.frame(&mut compact_target, &mut app);
        let compact_nodes = ctx.accessibility().nodes;
        for expected in ["Light", "Compact sidebar", "Change…"] {
            let bounds = compact_nodes
                .iter()
                .find(|(_, n)| n.label() == Some(expected))
                .and_then(|(_, n)| n.bounds())
                .unwrap_or_else(|| panic!("expected `{expected}` on compact window"));
            assert!(
                bounds.x1 > bounds.x0 && bounds.y1 > bounds.y0,
                "control `{expected}` collapsed on compact window: {bounds:?}"
            );
        }
    }
}
