use std::fs;
use std::path::PathBuf;

use cpui::{Appearance, Color, IconName as Icon, Ui};

use super::i18n::Lang;
use super::visual::{Palette, tile};
use super::SweeperApp;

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

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct UserPrefs {
    pub(super) theme_mode: ThemeMode,
    pub(super) lang: Lang,
    pub(super) sidebar_collapsed: bool,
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
                    _ => {}
                }
            }
        }
        prefs
    }

    pub(super) fn save(self) {
        let Some(path) = Self::file_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let body = format!(
            "theme={}\nlang={}\nsidebar={}\n",
            if self.theme_mode.is_dark() {
                "dark"
            } else {
                "light"
            },
            if self.lang.is_en() { "en" } else { "zh" },
            if self.sidebar_collapsed {
                "collapsed"
            } else {
                "expanded"
            }
        );
        let _ = fs::write(path, body);
    }
}

impl SweeperApp {
    pub(super) fn preferences(&mut self, ui: &mut Ui<'_>) {
        let pal = self.palette();
        let lang = self.prefs.lang;
        let compact = ui.available_width() < 720.;
        let padding = if compact { 20 } else { 32 };

        let mut theme_changed = false;
        let mut lang_changed = false;
        let mut sidebar_changed = false;

        ui.scroll().fill().p(padding).gap(20).children(|ui| {
            // 页面标题
            ui.column().w_fill().gap(4).children(|ui| {
                ui.heading(lang.t("偏好设置", "Preferences"))
                    .text_size(if compact { 24 } else { 28 })
                    .text_color(pal.ink);
                ui.text(lang.t(
                    "自定义 Sweeper 的外观主题、界面语言与侧边栏布局，更改即时生效并自动保存。",
                    "Customize Sweeper's appearance, interface language, and sidebar layout. Changes apply immediately and are saved automatically.",
                ))
                .text_sm()
                .text_color(pal.muted);
            });

            // 外观分组（Apple System Settings 风格分组卡片）
            ui.column().w_fill().gap(8).children(|ui| {
                ui.text(lang.t("外观", "Appearance"))
                    .text_size(13)
                    .font_semibold()
                    .text_color(pal.muted);
                ui.column()
                    .w_fill()
                    .bg(pal.surface)
                    .border(1, pal.line)
                    .rounded(12)
                    .children(|ui| {
                        ui.row()
                            .w_fill()
                            .px(18)
                            .py(16)
                            .items_center()
                            .gap(14)
                            .children(|ui| {
                                tile(ui, Icon::Sparkle, pal.accent, pal.accent_tint, 38);
                                ui.column().w_fill().gap(3).children(|ui| {
                                    ui.text(lang.t("颜色模式", "Color Mode"))
                                        .text_size(15)
                                        .font_semibold()
                                        .text_color(pal.ink);
                                    ui.text(lang.t(
                                        "在清爽浅色与护眼深色石墨主题之间即时切换。",
                                        "Switch instantaneously between crisp Light and graphite Dark themes.",
                                    ))
                                    .text_sm()
                                    .text_color(pal.muted);
                                });
                                theme_changed = ui
                                    .segmented(&mut self.prefs.theme_mode)
                                    .aria_label(lang.t("颜色模式", "Color Mode"))
                                    .children(|g| {
                                        g.item(ThemeMode::Light, lang.t("浅色", "Light"));
                                        g.item(ThemeMode::Dark, lang.t("深色", "Dark"));
                                    });
                            });
                        ui.separator();
                        // 主题色板预览条
                        ui.row()
                            .w_fill()
                            .px(18)
                            .py(14)
                            .items_center()
                            .gap(12)
                            .children(|ui| {
                                ui.text(lang.t("主题预览", "Preview"))
                                    .text_sm()
                                    .text_color(pal.muted);
                                ui.spacer();
                                theme_preview_chip(
                                    ui,
                                    lang.t("浅色模式", "Light"),
                                    Color::hex(0xf5f5f7),
                                    Color::hex(0xffffff),
                                    Color::hex(0x176b52),
                                    self.prefs.theme_mode == ThemeMode::Light,
                                    pal,
                                );
                                theme_preview_chip(
                                    ui,
                                    lang.t("深色模式", "Dark"),
                                    Color::hex(0x161719),
                                    Color::hex(0x23262a),
                                    Color::hex(0x2ec292),
                                    self.prefs.theme_mode == ThemeMode::Dark,
                                    pal,
                                );
                            });
                    });
            });

            // 语言与地区分组
            ui.column().w_fill().gap(8).children(|ui| {
                ui.text(lang.t("语言与地区", "Language & Region"))
                    .text_size(13)
                    .font_semibold()
                    .text_color(pal.muted);
                ui.column()
                    .w_fill()
                    .bg(pal.surface)
                    .border(1, pal.line)
                    .rounded(12)
                    .children(|ui| {
                        ui.row()
                            .w_fill()
                            .px(18)
                            .py(16)
                            .items_center()
                            .gap(14)
                            .children(|ui| {
                                tile(ui, Icon::Layers, pal.blue, pal.blue_tint, 38);
                                ui.column().w_fill().gap(3).children(|ui| {
                                    ui.text(lang.t("界面语言", "Interface Language"))
                                        .text_size(15)
                                        .font_semibold()
                                        .text_color(pal.ink);
                                    ui.text(lang.t(
                                        "支持简体中文与英语无缝切换，无需重启应用。",
                                        "Switch between Simplified Chinese and English without restarting.",
                                    ))
                                    .text_sm()
                                    .text_color(pal.muted);
                                });
                                lang_changed = ui
                                    .segmented(&mut self.prefs.lang)
                                    .aria_label(lang.t("界面语言", "Interface Language"))
                                    .children(|g| {
                                        g.item(Lang::ZhCn, "简体中文");
                                        g.item(Lang::En, "English");
                                    });
                            });
                    });
            });

            // 界面布局分组
            ui.column().w_fill().gap(8).children(|ui| {
                ui.text(lang.t("布局", "Layout"))
                    .text_size(13)
                    .font_semibold()
                    .text_color(pal.muted);
                ui.column()
                    .w_fill()
                    .bg(pal.surface)
                    .border(1, pal.line)
                    .rounded(12)
                    .children(|ui| {
                        ui.row()
                            .w_fill()
                            .px(18)
                            .py(16)
                            .items_center()
                            .gap(14)
                            .children(|ui| {
                                tile(ui, Icon::Folders, pal.ochre, pal.ochre_tint, 38);
                                ui.column().w_fill().gap(3).children(|ui| {
                                    ui.text(lang.t("收起侧边栏", "Compact Sidebar"))
                                        .text_size(15)
                                        .font_semibold()
                                        .text_color(pal.ink);
                                    ui.text(lang.t(
                                        "将左侧导航栏折叠为精简图标栏，为列表留出更大展示空间。也可点击顶部栏左上角按钮随时切换。",
                                        "Collapse the sidebar into a compact icon rail for more workspace. You can also toggle it from the top bar.",
                                    ))
                                    .text_sm()
                                    .text_color(pal.muted);
                                });
                                sidebar_changed = ui
                                    .switch(&mut self.prefs.sidebar_collapsed, "")
                                    .aria_label(lang.t("收起侧边栏", "Compact Sidebar"))
                                    .changed();
                            });
                    });
            });
        });

        if theme_changed {
            self.apply_theme(ui);
            self.prefs.save();
        }
        if lang_changed {
            ui.set_locale(self.prefs.lang.cpui_locale());
            self.browse.clear_scopes();
            self.prefs.save();
        }
        if sidebar_changed {
            self.prefs.save();
        }
    }
}

fn theme_preview_chip(
    ui: &mut Ui<'_>,
    label: &str,
    bg: Color,
    card: Color,
    accent: Color,
    active: bool,
    pal: Palette,
) {
    ui.row()
        .items_center()
        .gap(8)
        .px(10)
        .py(6)
        .rounded(8)
        .border(if active { 2 } else { 1 }, if active { pal.accent } else { pal.line })
        .bg(pal.paper)
        .children(|ui| {
            ui.canvas(26, 18).paint(|p| {
                p.rounded(cpui::Rect::new(0., 0., 26., 18.), 4., bg);
                p.rounded(cpui::Rect::new(3., 3., 12., 12.), 2.5, card);
                p.rounded(cpui::Rect::new(17., 5., 6., 8.), 2., accent);
            });
            ui.text(label).text_sm().font_medium().text_color(pal.ink);
        });
}
