use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use cpui::{Appearance, CursorIcon, IconName as Icon, Painter, Rect, Sizing, Ui};

use super::SweeperApp;
use super::i18n::Lang;
use super::visual::{Palette, tile};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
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

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct UserPrefs {
    pub(super) theme_mode: ThemeMode,
    pub(super) lang: Lang,
    pub(super) sidebar_collapsed: bool,
    pub(super) last_workspace: Option<PathBuf>,
}

impl UserPrefs {
    fn file_path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("Sweeper").join("preferences.cfg"))
    }

    pub(super) fn load() -> Self {
        let mut prefs = Self::default();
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
            writeln!(file, "theme={theme}\nlang={lang}\nsidebar={sidebar}")?;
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

    pub(super) fn preferences(&mut self, ui: &mut Ui<'_>) {
        let original = self.prefs.clone();
        let lang = original.lang;
        let pal = self.palette();
        let compact = ui.available_width() < 720.;
        let inset = if compact { 20 } else { 32 };

        ui.scroll().fill().px(inset).py(inset).children(|ui| {
            ui.column().w_fill().max_w(760).gap(24).children(|ui| {
                ui.column().w_fill().gap(4).children(|ui| {
                    ui.heading(lang.t("偏好设置", "Preferences"))
                        .text_size(if compact { 24 } else { 28 })
                        .text_color(pal.ink);
                    ui.text(lang.t(
                        "更改即时生效，并保存到此设备。",
                        "Changes apply immediately and are saved on this device.",
                    ))
                    .text_sm()
                    .text_color(pal.muted);
                });

                ui.column().w_fill().gap(10).children(|ui| {
                    ui.heading(lang.t("外观", "Appearance"))
                        .text_size(16)
                        .text_color(pal.ink);
                    ui.row().w_fill().gap(12).children(|ui| {
                        for (mode, label) in [
                            (ThemeMode::Light, lang.t("浅色", "Light")),
                            (ThemeMode::Dark, lang.t("深色", "Dark")),
                        ] {
                            theme_card(ui, &mut self.prefs.theme_mode, mode, label, pal);
                        }
                    });
                });

                ui.column().w_fill().gap(10).children(|ui| {
                    ui.heading(lang.t("通用", "General"))
                        .text_size(16)
                        .text_color(pal.ink);
                    ui.column()
                        .w_fill()
                        .bg(pal.surface)
                        .rounded(12)
                        .border(1, pal.line)
                        .children(|ui| {
                            let language = lang.t("界面语言", "Interface language");
                            setting_row(ui, pal, Icon::Globe, language, None, |ui| {
                                ui.select(
                                    &mut self.prefs.lang,
                                    &[(Lang::ZhCn, "简体中文"), (Lang::En, "English")],
                                )
                                .w(128)
                                .aria_label(language);
                            });
                            ui.column().w_fill().h(1).bg(pal.line).children(|_| {});
                            let sidebar = lang.t("紧凑侧栏", "Compact sidebar");
                            setting_row(
                                ui,
                                pal,
                                Icon::Sidebar,
                                sidebar,
                                Some(lang.t(
                                    "仅显示导航图标，给扫描结果留出更多空间。",
                                    "Show only navigation icons to give results more room.",
                                )),
                                |ui| {
                                    ui.switch(&mut self.prefs.sidebar_collapsed, "")
                                        .aria_label(sidebar);
                                },
                            );
                        });
                });
            });
        });

        if self.prefs.theme_mode != original.theme_mode {
            self.apply_theme(ui);
        }
        if self.prefs.lang != original.lang {
            ui.set_locale(self.prefs.lang.cpui_locale());
            self.browse.clear_scopes();
        }
        if self.prefs != original {
            self.save_preferences();
        }
    }
}

fn setting_row(
    ui: &mut Ui<'_>,
    pal: Palette,
    icon: Icon,
    title: &str,
    detail: Option<&str>,
    control: impl FnOnce(&mut Ui<'_>),
) {
    ui.row()
        .w_fill()
        .min_h(60)
        .px(16)
        .py(10)
        .gap(12)
        .items_center()
        .children(|ui| {
            tile(ui, icon, pal.muted, pal.paper, 30);
            ui.column().w_fill().gap(3).children(|ui| {
                ui.text(title)
                    .font_medium()
                    .text_size(14)
                    .text_color(pal.ink);
                if let Some(detail) = detail {
                    ui.text(detail).text_sm().text_color(pal.muted);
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
) {
    let border = if *current == mode {
        pal.accent
    } else {
        pal.line_strong
    };
    let ((preview, radio), card) = ui
        .column()
        .w_fill()
        .gap(8)
        .p(8)
        .rounded(11)
        .border(1, border)
        .bg(pal.surface)
        .hover(|s| s.border(1, pal.accent))
        .focus_within(|s| s.ring(2, pal.accent))
        .children_with_response(|ui| {
            let preview = ui
                .canvas(Sizing::FILL, 86)
                .rounded(6)
                .paint(|p| theme_preview(p, Palette::for_mode(mode.is_dark())));
            let radio = ui
                .row()
                .w_fill()
                .px(3)
                .py(3)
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
    let w = (width - 24.).clamp(1., 176.);
    let x = (width - w) * 0.5;
    let y = 10.;
    let h = height - 20.;
    let rail = (w * 0.26).round();
    let right = x + rail + 8.;
    let body = w - rail - 17.;
    p.rounded(Rect::new(x, y + 2., w, h), 5., pal.line_strong);
    p.rounded(Rect::new(x, y, w, h), 5., pal.line_strong);
    p.rounded(Rect::new(x + 1., y + 1., w - 2., h - 2.), 4., pal.surface);
    p.rounded(Rect::new(x + 2., y + 2., rail, h - 4.), 3., pal.sidebar);
    for i in 0..3 {
        p.rounded(
            Rect::new(x + 6. + i as f32 * 5., y + 6., 3., 3.),
            1.5,
            pal.muted,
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
