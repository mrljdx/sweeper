use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use cpui::{
    Appearance, Color, CursorIcon, FileDialog, FileDialogOutcome, IconName as Icon, Painter, Rect,
    Sizing, Ui,
};

use crate::gemini_guard::{GeminiNotifyConfig, backup, events};

use super::i18n::Lang;
use super::visual::{Palette, tile};
use super::{SweeperApp, Tab};

pub const PREFS_SCHEMA_VERSION: u32 = 2;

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

#[derive(Clone, PartialEq)]
pub(super) struct UserPrefs {
    pub(super) config_schema_version: u32,
    pub(super) theme_mode: ThemeMode,
    pub(super) lang: Lang,
    pub(super) sidebar_collapsed: bool,
    pub(super) auto_scan_on_launch: bool,
    pub(super) launch_at_login: bool,
    /// Tri-state user intent:
    /// - `None`: fresh install or legacy config before explicit intent was persisted.
    /// - `Some(true)`: user enabled (or OS launchd adoption confirmed enabled).
    /// - `Some(false)`: user explicitly disabled inside Sweeper.
    pub(super) gemini_backup_intent: Option<bool>,
    pub(super) gemini_backup_lock: bool,
    pub(super) gemini_notify_intent: Option<bool>,
    pub(super) gemini_notify: GeminiNotifyConfig,
    pub(super) whitelisted_tasks: BTreeSet<String>,
    pub(super) last_workspace: Option<PathBuf>,
    pub(super) extra_workspaces: Vec<PathBuf>,
    pub(super) project_idle_days: u64,
}

impl Default for UserPrefs {
    fn default() -> Self {
        Self {
            config_schema_version: PREFS_SCHEMA_VERSION,
            theme_mode: ThemeMode::Light,
            lang: Lang::ZhCn,
            sidebar_collapsed: false,
            auto_scan_on_launch: true,
            launch_at_login: false,
            gemini_backup_intent: None,
            gemini_backup_lock: true,
            gemini_notify_intent: None,
            gemini_notify: GeminiNotifyConfig::default(),
            whitelisted_tasks: BTreeSet::new(),
            last_workspace: None,
            extra_workspaces: Vec::new(),
            project_idle_days: 14,
        }
    }
}

impl UserPrefs {
    pub(super) fn gemini_backup_enabled(&self) -> bool {
        self.gemini_backup_intent.unwrap_or(true)
    }

    pub(super) fn set_backup_enabled(&mut self, enabled: bool) {
        self.gemini_backup_intent = Some(enabled);
    }

    pub(super) fn gemini_notify_enabled(&self) -> bool {
        self.gemini_notify_intent.unwrap_or(self.gemini_notify.enabled)
    }

    pub(super) fn set_notify_enabled(&mut self, enabled: bool) {
        self.gemini_notify_intent = Some(enabled);
        self.gemini_notify.enabled = enabled;
    }

    pub(super) fn file_path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("Sweeper").join("preferences.cfg"))
    }

    fn history_path() -> Option<PathBuf> {
        dirs::data_local_dir().map(|d| d.join("Sweeper").join("history"))
    }

    pub(super) fn load() -> Self {
        let mut prefs = Self {
            gemini_notify: GeminiNotifyConfig::load_default(),
            whitelisted_tasks: backup::load_whitelist(),
            ..Self::default()
        };
        if prefs.gemini_notify.enabled {
            prefs.gemini_notify_intent = Some(true);
        }
        let Some(path) = Self::file_path() else {
            return prefs;
        };
        Self::load_into_from(&mut prefs, &path);
        prefs
    }

    /// Schema-safe, corruption-resilient loader: extracts every valid field even from
    /// partially corrupted files and backs up damaged files to `preferences.corrupt.<ts>.bak`.
    pub(super) fn load_into_from(prefs: &mut Self, path: &Path) {
        let Ok(text) = fs::read_to_string(path) else {
            return;
        };
        let mut had_corrupt_line = false;
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                had_corrupt_line = true;
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            match (key, val) {
                ("schema_version", s) => {
                    if let Ok(ver) = s.parse::<u32>() {
                        prefs.config_schema_version = ver.max(1);
                    } else {
                        had_corrupt_line = true;
                    }
                }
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
                ("gemini_backup" | "gemini_backup_intent", "true") => {
                    prefs.gemini_backup_intent = Some(true)
                }
                ("gemini_backup" | "gemini_backup_intent", "false") => {
                    prefs.gemini_backup_intent = Some(false)
                }
                ("gemini_backup_lock", "true") => prefs.gemini_backup_lock = true,
                ("gemini_backup_lock", "false") => prefs.gemini_backup_lock = false,
                ("gemini_notify_intent", "true") => {
                    prefs.gemini_notify_intent = Some(true);
                    prefs.gemini_notify.enabled = true;
                }
                ("gemini_notify_intent", "false") => {
                    prefs.gemini_notify_intent = Some(false);
                    prefs.gemini_notify.enabled = false;
                }
                ("whitelist", list) => {
                    for entry in list.split(',') {
                        let clean = entry.trim();
                        if !clean.is_empty() {
                            prefs.whitelisted_tasks.insert(clean.to_owned());
                        }
                    }
                }
                ("workspace", ws) if !ws.is_empty() => {
                    prefs.last_workspace = Some(PathBuf::from(ws));
                }
                ("extra_workspace", ws) if !ws.is_empty() => {
                    let pb = PathBuf::from(ws);
                    if !prefs.extra_workspaces.contains(&pb) {
                        prefs.extra_workspaces.push(pb);
                    }
                }
                ("project_idle_days", s) => {
                    if let Ok(days) = s.parse::<u64>()
                        && matches!(days, 7 | 14 | 30)
                    {
                        prefs.project_idle_days = days;
                    }
                }
                _ => {
                    // Preserve forward compatibility with unknown keys without wiping config.
                }
            }
        }
        prefs.config_schema_version = PREFS_SCHEMA_VERSION;
        if had_corrupt_line {
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let backup_path = path.with_file_name(format!("preferences.corrupt.{ts}.bak"));
            let _ = fs::copy(path, backup_path);
        }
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

    pub(super) fn save_to(&self, path: &Path) -> io::Result<()> {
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
            writeln!(file, "schema_version={PREFS_SCHEMA_VERSION}")?;
            writeln!(
                file,
                "theme={theme}\nlang={lang}\nsidebar={sidebar}\nauto_scan={}\nlaunch_at_login={}\ngemini_backup_lock={}",
                b(self.auto_scan_on_launch),
                b(self.launch_at_login),
                b(self.gemini_backup_lock),
            )?;
            if let Some(intent) = self.gemini_backup_intent {
                writeln!(file, "gemini_backup={}", b(intent))?;
                writeln!(file, "gemini_backup_intent={}", b(intent))?;
            }
            if let Some(intent) = self.gemini_notify_intent {
                writeln!(file, "gemini_notify_intent={}", b(intent))?;
            }
            if !self.whitelisted_tasks.is_empty() {
                let joined: Vec<&str> = self
                    .whitelisted_tasks
                    .iter()
                    .map(String::as_str)
                    .filter(|s| !s.contains('\n') && !s.contains('\r') && !s.contains(','))
                    .collect();
                if !joined.is_empty() {
                    writeln!(file, "whitelist={}", joined.join(","))?;
                }
            }
            writeln!(file, "project_idle_days={}", self.project_idle_days)?;
            if let Some(ws) = &self.last_workspace {
                let raw = ws.to_string_lossy();
                if !raw.contains('\n') && !raw.contains('\r') {
                    writeln!(file, "workspace={raw}")?;
                }
            }
            for extra in &self.extra_workspaces {
                let raw = extra.to_string_lossy();
                if !raw.contains('\n') && !raw.contains('\r') {
                    writeln!(file, "extra_workspace={raw}")?;
                }
            }
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result
    }

    fn save(&self) -> io::Result<()> {
        let path = Self::file_path()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "preferences directory"))?;
        self.save_to(&path)
    }
}

pub(super) fn prettify_home_path(path: &Path) -> String {
    if let Some(home) = dirs::home_dir()
        && let Ok(rel) = path.strip_prefix(&home)
    {
        return format!("~/{}", rel.display());
    }
    path.display().to_string()
}

#[cfg(target_os = "macos")]
pub(super) fn reveal_in_finder(path: &Path) {
    let _ = std::process::Command::new("/usr/bin/open")
        .arg("-R")
        .arg(path)
        .spawn();
}

#[cfg(not(target_os = "macos"))]
pub(super) fn reveal_in_finder(_path: &Path) {}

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

    pub(super) fn confirm_disable_gemini_backup(&mut self, ui: &mut Ui<'_>) {
        self.request_backup_disable(ui);
    }

    fn apply_login_item(&mut self) {
        #[cfg(not(test))]
        {
            let enabled = self.prefs.launch_at_login;
            std::thread::spawn(move || {
                let _ = crate::gemini_guard::launchd::sync_login_agent(enabled);
            });
        }
    }

    pub(super) fn preferences(&mut self, ui: &mut Ui<'_>) {
        if let Some(FileDialogOutcome::Chosen([p])) = ui.file_dialog_outcome("prefs-workspace") {
            let _ = self.set_root(p.clone());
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
            .as_deref()
            .map(prettify_home_path)
            .unwrap_or_else(|| lang.t("未设置默认目录", "No default workspace").to_owned());

        let history_path = UserPrefs::history_path();
        let config_path = UserPrefs::file_path();
        let notify_cfg_path = GeminiNotifyConfig::default_config_path();
        let events_log_path = events::default_events_path();
        let busy = self.worker.is_some();

        let mut open_guard_tab = false;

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
                                    "更改即时生效，原子落盘保存在本机。",
                                    "Changes apply immediately and are saved atomically on this Mac.",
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

                        // Row 1 & 2: Global preferences (Appearance, Workspace & Scan Scope, General, Local Data)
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
                                    config_path.as_deref(),
                                    notify_cfg_path.as_deref(),
                                    events_log_path.as_deref(),
                                    true,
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
                            self.prefs_data_safety_group(
                                ui,
                                pal,
                                lang,
                                history_path.as_deref(),
                                config_path.as_deref(),
                                notify_cfg_path.as_deref(),
                                events_log_path.as_deref(),
                                false,
                            );
                        }

                        // Compact Background Guard Overview card linking directly to Real-time Guard
                        if self.guard_prefs_overview(ui, pal, lang) {
                            open_guard_tab = true;
                        }
                    });
            });

        if open_guard_tab {
            self.tab = Tab::Guard;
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
            let login_title = lang.t("登录时自动打开主窗口", "Open main window at login");
            setting_row(
                ui,
                pal,
                Icon::Power,
                pal.blue,
                pal.blue_tint,
                login_title,
                Some(lang.t(
                    "登录 macOS 时自动弹出 Sweeper 界面。注：备份拦截与任务提醒由系统 launchd 独立后台常驻（空闲 0% CPU），关闭主窗口或关闭此项均不影响后台守护。",
                    "Show Sweeper window at macOS login. Background guards run independently via launchd (0% idle CPU) even when this is off.",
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
                        "扫描 Cargo、Gradle、npm、Homebrew 等本机工具链共享缓存。",
                        "Scan shared Cargo, Gradle, npm, and Homebrew toolchain caches.",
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
                        "扫描 Codex、Claude、Cursor、Gemini 等临时文件与多账号任务备份。",
                        "Scan Codex, Claude, Cursor, and Gemini temp files and task backups.",
                    )),
                    |ui| {
                        ui.switch(&mut self.options.include_ai, "")
                            .aria_label(ai_title);
                    },
                );
                ui.separator();
                let idle_title = lang.t("项目产物闲置自动勾选阈值", "Idle threshold for project builds");
                setting_row(
                    ui,
                    pal,
                    Icon::Clock,
                    pal.accent,
                    pal.accent_tint,
                    idle_title,
                    Some(lang.t(
                        "仅自动勾选超过该天未修改的项目构建目录，近期活跃工程默认保留。",
                        "Only auto-select project build dirs idle longer than this threshold.",
                    )),
                    |ui| {
                        ui.select(
                            &mut self.prefs.project_idle_days,
                            &[
                                (7, lang.t("7 天", "7 days")),
                                (14, lang.t("14 天（推荐）", "14 days")),
                                (30, lang.t("30 天", "30 days")),
                            ],
                        )
                        .w(122)
                        .aria_label(idle_title);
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
        config_path: Option<&Path>,
        notify_cfg_path: Option<&Path>,
        events_log_path: Option<&Path>,
        stretch: bool,
    ) {
        settings_group(
            ui,
            pal,
            lang.t("本地数据与安全", "Local Data & Safety"),
            stretch,
            |ui| {
                path_row(
                    ui,
                    pal,
                    lang,
                    Icon::History,
                    lang.t("清理历史账本", "Cleanup history store"),
                    history_path,
                    lang.t("复制历史路径", "Copy history path"),
                );
                ui.separator();
                path_row(
                    ui,
                    pal,
                    lang,
                    Icon::Settings,
                    lang.t("偏好配置文件", "Preferences file"),
                    config_path,
                    lang.t("复制配置路径", "Copy config path"),
                );
                ui.separator();
                path_row(
                    ui,
                    pal,
                    lang,
                    Icon::Bell,
                    lang.t("Gemini 提醒配置", "Gemini Notify config"),
                    notify_cfg_path,
                    lang.t("复制提醒配置路径", "Copy notify config path"),
                );
                ui.separator();
                path_row(
                    ui,
                    pal,
                    lang,
                    Icon::ShieldCheck,
                    lang.t("守护事件日志", "Guard event log"),
                    events_log_path,
                    lang.t("复制事件日志路径", "Copy guard event log path"),
                );
            },
        );
    }
}

fn path_row(
    ui: &mut Ui<'_>,
    pal: Palette,
    lang: Lang,
    icon: Icon,
    title: &str,
    path: Option<&Path>,
    copy_aria: &str,
) {
    let display = path
        .map(prettify_home_path)
        .unwrap_or_else(|| "—".to_owned());
    let full = path
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "—".to_owned());

    ui.row()
        .w_fill()
        .min_h(56)
        .px(15)
        .py(9)
        .gap(12)
        .items_center()
        .children(|ui| {
            tile(ui, icon, pal.muted, pal.paper, 30);
            ui.column().w_fill().gap(2).children(|ui| {
                ui.text(title)
                    .font_medium()
                    .text_size(13.5)
                    .text_color(pal.ink);
                ui.text(&display)
                    .mono()
                    .text_size(11.5)
                    .text_color(pal.muted)
                    .truncate()
                    .tooltip(&full);
            });
            ui.row().items_center().gap(4).children(|ui| {
                #[cfg(target_os = "macos")]
                if let Some(p) = path {
                    let target = if p.exists() {
                        Some(p)
                    } else {
                        p.parent().filter(|parent| parent.exists())
                    };
                    if let Some(target) = target
                        && ui
                            .button(lang.t("在访达中显示", "Reveal in Finder"))
                            .small()
                            .ghost()
                            .icon(Icon::FolderOpen)
                            .icon_only()
                            .tooltip(lang.t("在访达中显示", "Reveal in Finder"))
                            .clicked()
                    {
                        reveal_in_finder(target);
                    }
                }
                if ui
                    .button(copy_aria)
                    .small()
                    .ghost()
                    .icon(Icon::Copy)
                    .icon_only()
                    .tooltip(lang.t("复制完整路径", "Copy full path"))
                    .clicked()
                {
                    ui.copy_text(&full);
                }
            });
        });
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
        .min_h(56)
        .px(15)
        .py(10)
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
                    ui.text(detail).text_size(12).text_color(pal.muted);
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
    use cpui::accesskit::{Action, ActionRequest, Role, TreeId};
    use cpui::{Context, Offscreen};

    #[test]
    fn prefs_missing_fields_and_corrupt_file_preserve_user_intent_and_backup() {
        let dir = std::env::temp_dir().join(format!(
            "sweeper-prefs-schema-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("preferences.cfg");

        // Legacy v1 config missing schema_version & gemini_backup_intent -> intent stays None (not false!)
        fs::write(&file, "theme=dark\nlang=en\n").unwrap();
        let mut p1 = UserPrefs::default();
        UserPrefs::load_into_from(&mut p1, &file);
        assert_eq!(p1.theme_mode, ThemeMode::Dark);
        assert_eq!(p1.lang, Lang::En);
        assert_eq!(p1.gemini_backup_intent, None);
        assert!(p1.gemini_backup_enabled());

        // Partially corrupted file: preserves valid fields AND backs up to preferences.corrupt.*.bak
        fs::write(
            &file,
            "BROKEN_GARBAGE_LINE\ngemini_backup=true\ngemini_backup_lock=true\nwhitelist=user1/c_1234,c_5678\n",
        )
        .unwrap();
        let mut p2 = UserPrefs::default();
        UserPrefs::load_into_from(&mut p2, &file);
        assert_eq!(p2.gemini_backup_intent, Some(true));
        assert!(p2.gemini_backup_lock);
        assert!(p2.whitelisted_tasks.contains("user1/c_1234"));
        assert!(p2.whitelisted_tasks.contains("c_5678"));

        let has_backup = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .any(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.starts_with("preferences.corrupt.") && name.ends_with(".bak")
            });
        assert!(has_backup, "expected corrupt backup file to be created");

        // Atomic round-trip save & reload
        p2.save_to(&file).unwrap();
        let mut p3 = UserPrefs::default();
        UserPrefs::load_into_from(&mut p3, &file);
        assert_eq!(p3.gemini_backup_intent, Some(true));
        assert!(p3.gemini_backup_lock);
        assert!(p3.whitelisted_tasks.contains("user1/c_1234"));

        let _ = fs::remove_dir_all(&dir);
    }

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
        app.prefs.set_backup_enabled(true);

        let mut target = Offscreen::new(1280., 1100., 1.).unwrap();
        let mut ctx = Context::new(app.palette().to_theme());
        ctx.frame(&mut target, &mut app);

        let nodes = ctx.accessibility().nodes;
        for expected in [
            "Dark",
            "Interface language",
            "Compact sidebar",
            "Auto-scan on launch",
            "Open main window at login",
            "Change…",
            "Include dev caches",
            "Include AI caches",
            "Open Real-time Guard",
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

        // Click "Open Real-time Guard" and verify navigation to Tab::Guard
        let guard_btn = nodes
            .iter()
            .find(|(_, n)| n.role() == Role::Button && n.label() == Some("Open Real-time Guard"))
            .expect("Open Real-time Guard button")
            .0;
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: guard_btn,
            data: None,
        }));
        ctx.frame(&mut target, &mut app);
        assert!(app.tab == Tab::Guard);

        // Verify Guard Center controls render cleanly and disable dialog works
        let guard_nodes = ctx.accessibility().nodes;
        for expected in [
            "Auto-backup interception",
            "Immutable lock (chflags uchg)",
            "Enable task notifications",
            "Task complete sound",
            "Approval needed sound",
            "Notification volume",
            "Test Notify",
        ] {
            let (_, node) = guard_nodes
                .iter()
                .find(|(_, n)| n.label() == Some(expected))
                .unwrap_or_else(|| panic!("expected control `{expected}` in Real-time Guard"));
            let bounds = node.bounds().expect("bounds");
            assert!(bounds.x1 > bounds.x0 && bounds.y1 > bounds.y0);
        }

        let backup_switch = guard_nodes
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
            app.prefs.gemini_backup_enabled(),
            "backup guard must remain enabled until user confirms in warning dialog"
        );

        let confirm_btn = ctx
            .accessibility()
            .nodes
            .into_iter()
            .find(|(_, n)| n.role() == Role::Button && n.label() == Some("Confirm Disable"))
            .expect("Confirm Disable button")
            .0;
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: confirm_btn,
            data: None,
        }));
        ctx.frame(&mut target, &mut app);
        assert!(
            !app.prefs.gemini_backup_enabled(),
            "backup guard should disable after secondary confirmation"
        );
    }
}
