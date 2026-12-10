use super::*;
use cpui::{Align, FileDialog, IconName as Icon, Ui};

impl SweeperApp {
    pub(super) fn setup(&mut self, ui: &mut Ui<'_>) {
        let pal = self.palette();
        let lang = self.prefs.lang;
        let compact = ui.available_width() < 720.;
        let padding = if compact { 20 } else { 28 };
        ui.scroll().fill().p(padding).gap(18).children(|ui| {
            let name = self
                .root
                .as_deref()
                .and_then(Path::file_name)
                .map(|s| s.to_string_lossy());
            ui.row()
                .w_fill()
                .items_center()
                .px(if compact { 20 } else { 26 })
                .py(16)
                .gap(16)
                .rounded(16)
                .bg(pal.hero_bg)
                .children(|ui| {
                    ui.column().w_fill().gap(6).children(|ui| {
                        ui.text(lang.t("扫描位置", "Scan location"))
                            .text_size(12)
                            .font_semibold()
                            .text_color(pal.mint);
                        let title = name.as_deref().unwrap_or(if self.root.is_some() {
                            lang.t("已选文件夹", "Selected Folder")
                        } else {
                            lang.t("项目文件夹", "Project folder")
                        });
                        ui.heading(title)
                            .font_bold()
                            .text_size(if compact { 26 } else { 30 })
                            .text_color(pal.hero_ink)
                            .truncate();
                        let hint = self
                            .root
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| {
                                lang.t(
                                    "可将项目或工作区文件夹拖到这里。",
                                    "Drop a project or workspace folder here.",
                                )
                                .into()
                            });
                        ui.text(&hint)
                            .text_color(pal.hero_sub)
                            .truncate()
                            .tooltip(&hint);
                        ui.row().pt(5).gap(8).children(|ui| {
                            let label = if self.root.is_some() {
                                lang.t("更换文件夹", "Change Folder")
                            } else {
                                lang.t("选择文件夹", "Choose Folder")
                            };
                            if ui.button(label).icon(Icon::FolderOpen).clicked() {
                                let mut dialog = FileDialog::open_folder().title(
                                    lang.t("选择项目扫描文件夹", "Choose Project Workspace Folder"),
                                );
                                if let Some(p) = &self.root {
                                    dialog = dialog.directory(p);
                                }
                                ui.show_file_dialog("root-folder", dialog);
                            }
                            if ui
                                .button(lang.t("输入路径", "Enter Path"))
                                .icon(Icon::Keyboard)
                                .icon_only()
                                .tooltip(lang.t("手动输入路径", "Type folder path"))
                                .clicked()
                            {
                                self.manual_path = Some(
                                    self.root
                                        .as_ref()
                                        .map(|p| p.to_string_lossy().into_owned())
                                        .unwrap_or_default(),
                                );
                            }
                        });
                    });
                    if !compact {
                        storage_illustration(ui, pal);
                    }
                });
            if let Some(input) = &mut self.manual_path {
                let mut use_path = None;
                let mut cancel = false;
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    ui.text_input(input)
                        .autofocus()
                        .placeholder(lang.t("文件夹路径", "Folder path"))
                        .aria_label(lang.t("扫描路径", "Scan path"));
                    if ui.button(lang.t("使用路径", "Use Path")).clicked() {
                        use_path = Some(PathBuf::from(&*input));
                    }
                    cancel = ui.button(lang.t("取消", "Cancel")).ghost().clicked();
                });
                if cancel {
                    self.manual_path = None;
                }
                if let Some(p) = use_path {
                    self.set_root(p);
                }
            }
            ui.column().w_fill().gap(10).children(|ui| {
                ui.heading(lang.t("扫描范围", "Scan Scope"))
                    .text_size(18)
                    .text_color(pal.ink);
                ui.column()
                    .w_fill()
                    .border(1, pal.line)
                    .rounded(12)
                    .bg(pal.surface)
                    .children(|ui| {
                        scope_row(
                            ui,
                            pal,
                            lang,
                            ScanCategory::Projects,
                            lang.t(
                                "文件夹中的依赖与构建输出",
                                "Dependencies and build outputs in this folder",
                            ),
                            |ui, _| {
                                ui.text(lang.t("始终扫描", "Always on"))
                                    .text_sm()
                                    .text_color(pal.muted);
                            },
                        );
                        ui.separator();
                        scope_row(
                            ui,
                            pal,
                            lang,
                            ScanCategory::Ai,
                            lang.t(
                                "本机 AI 工具的缓存与临时文件",
                                "Local AI tool caches and temporary files",
                            ),
                            |ui, title| {
                                ui.switch(&mut self.options.include_ai, "")
                                    .aria_label(title);
                            },
                        );
                        ui.separator();
                        scope_row(
                            ui,
                            pal,
                            lang,
                            ScanCategory::Global,
                            lang.t(
                                "本机工具链共享的依赖与下载缓存",
                                "Shared toolchain dependencies and downloads",
                            ),
                            |ui, title| {
                                let browse =
                                    lang.t("按语言浏览开发缓存", "Browse dev caches by language");
                                if ui
                                    .button(browse)
                                    .icon(Icon::Folders)
                                    .icon_only()
                                    .small()
                                    .ghost()
                                    .tooltip(browse)
                                    .aria_label(browse)
                                    .clicked()
                                {
                                    self.tab = Tab::Global;
                                }
                                ui.switch(&mut self.options.include_global, "")
                                    .aria_label(title);
                            },
                        );
                    });
            });
        });
        ui.separator();
        ui.row()
            .w_fill()
            .items_center()
            .bg(pal.surface)
            .px(padding)
            .py(14)
            .gap(12)
            .children(|ui| {
                ui.icon(Icon::ShieldCheck).text_color(pal.accent).size(17);
                ui.column().w_fill().children(|ui| {
                    ui.text(lang.t("清理前可逐项确认", "Review each item before cleaning"))
                        .text_color(pal.muted)
                        .text_size(13);
                });
                if ui
                    .button(lang.t("开始扫描", "Start Scan"))
                    .icon_end(Icon::ArrowRight)
                    .primary()
                    .disabled(self.root.is_none() || self.manual_path.is_some())
                    .clicked()
                {
                    if self.checked_paths.is_empty() {
                        self.start_scan(ui);
                    } else {
                        ui.open_dialog("replace-selection");
                    }
                }
            });
    }

    pub(super) fn busy_view(&mut self, ui: &mut Ui<'_>) {
        let Some(worker) = self.worker.as_ref() else {
            return;
        };
        let pal = self.palette();
        let lang = self.prefs.lang;
        let job = worker.kind;
        let elapsed = worker.started.elapsed();
        let cancelling = self.progress.cancelled.load(Ordering::Relaxed);
        ui.column().fill().center().p(22).gap(12).children(|ui| {
            if matches!(job, Job::Trash | Job::Delete) {
                ui.spinner().size(30);
                let title = if job == Job::Trash {
                    lang.t("正在移入回收站", "Moving to Trash")
                } else {
                    lang.t("正在处理确认的文件", "Processing Confirmed Items")
                };
                ui.heading(title)
                    .w_fill()
                    .text_size(24)
                    .text_align(Align::Center)
                    .text_color(pal.ink);
                let msg = if lang.is_en() {
                    format!(
                        "Verifying and processing {}. Results will appear in Activity.",
                        lang.count_items(self.checked_paths.len())
                    )
                } else {
                    format!(
                        "正在核对并处理 {} 项，结果会列在操作记录中。",
                        self.checked_paths.len()
                    )
                };
                ui.text(msg)
                    .w_fill()
                    .text_align(Align::Center)
                    .text_color(pal.muted);
                return;
            }

            radar_scanner(ui, pal, elapsed.as_secs_f32(), !cancelling);
            let title = if cancelling {
                lang.t("正在停止扫描", "Stopping Scan").to_owned()
            } else if let Job::Category(category) = job {
                let label = category::info(category, lang, pal).1;
                if lang.is_en() {
                    format!("Scanning {label}")
                } else {
                    format!("正在扫描{label}")
                }
            } else {
                lang.t("正在扫描文件", "Scanning Files").to_owned()
            };
            ui.heading(title)
                .w_fill()
                .text_size(24)
                .text_align(Align::Center)
                .text_color(pal.ink);
            let files = self.progress.files_scanned.load(Ordering::Relaxed);
            let bytes = format_bytes(self.progress.bytes_found.load(Ordering::Relaxed));
            let seconds = elapsed.as_secs();
            let elapsed_text = if lang.is_en() {
                format!("{seconds}s")
            } else {
                format!("{seconds} 秒")
            };
            ui.row()
                .w_fill()
                .max_w(460)
                .px(16)
                .py(11)
                .gap(12)
                .items_center()
                .rounded(12)
                .bg(pal.surface)
                .border(1, pal.line)
                .children(|ui| {
                    scan_stat(
                        ui,
                        pal,
                        lang.t("已检查文件", "Files Checked"),
                        &files.to_string(),
                        pal.ink,
                    );
                    ui.column().size(1, 26).bg(pal.line).children(|_| {});
                    scan_stat(
                        ui,
                        pal,
                        lang.t("已发现占用", "Found Size"),
                        &bytes,
                        pal.accent,
                    );
                    ui.column().size(1, 26).bg(pal.line).children(|_| {});
                    scan_stat(
                        ui,
                        pal,
                        lang.t("扫描耗时", "Elapsed"),
                        &elapsed_text,
                        pal.ink,
                    );
                });
            if cancelling {
                return;
            }
            let hint = lang.t(
                "关闭窗口可在后台继续扫描，完成后通过系统通知提醒。",
                "Close the window to scan in the background. You’ll be notified when it’s done.",
            );
            ui.text(hint)
                .w_fill()
                .text_color(pal.muted)
                .text_sm()
                .text_align(Align::Center);
            ui.row().pt(6).gap(8).children(|ui| {
                if ui
                    .button(lang.t("后台继续", "Continue in Background"))
                    .primary()
                    .clicked()
                    && self.close_requested(ui.window())
                {
                    ui.close_window();
                }
                if ui
                    .button(lang.t("取消扫描", "Cancel Scan"))
                    .outline()
                    .clicked()
                {
                    self.progress.cancelled.store(true, Ordering::Relaxed);
                }
            });
            ui.request_repaint_after(Duration::from_millis(33));
        });
    }
}

fn scan_stat(ui: &mut Ui<'_>, pal: Palette, label: &str, value: &str, color: cpui::Color) {
    ui.column().w_fill().gap(2).items_center().children(|ui| {
        ui.text(label)
            .w_fill()
            .text_align(Align::Center)
            .text_size(12)
            .text_color(pal.muted);
        ui.text(value)
            .w_fill()
            .text_align(Align::Center)
            .text_size(15)
            .font_semibold()
            .text_color(color);
    });
}

fn scope_row(
    ui: &mut Ui<'_>,
    pal: Palette,
    lang: Lang,
    category: ScanCategory,
    hint: &str,
    controls: impl FnOnce(&mut Ui<'_>, &str),
) {
    let (icon, title, color, background) = category::info(category, lang, pal);
    ui.row()
        .w_fill()
        .px(16)
        .py(11)
        .items_center()
        .gap(10)
        .children(|ui| {
            tile(ui, icon, color, background, 36);
            ui.column().w_fill().gap(2).children(|ui| {
                ui.text(title)
                    .text_size(15)
                    .font_semibold()
                    .text_color(pal.ink);
                ui.text(hint).text_size(13).text_color(pal.muted);
            });
            controls(ui, title);
        });
}
