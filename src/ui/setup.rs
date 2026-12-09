use super::*;
use cpui::{Color, FileDialog, IconName as Icon, Ui};

impl SweeperApp {
    pub(super) fn setup(&mut self, ui: &mut Ui<'_>) {
        let pal = self.palette();
        let lang = self.prefs.lang;
        let compact = ui.available_width() < 720.;
        let padding = if compact { 20 } else { 32 };
        ui.scroll().fill().p(padding).gap(22).children(|ui| {
            let name = self
                .root
                .as_deref()
                .and_then(Path::file_name)
                .map(|s| s.to_string_lossy());
            ui.row()
                .w_fill()
                .items_center()
                .px(if compact { 22 } else { 30 })
                .py(22)
                .gap(16)
                .rounded(16)
                .bg(pal.hero_bg)
                .children(|ui| {
                    ui.column().w_fill().gap(10).children(|ui| {
                        ui.row().items_center().gap(7).children(|ui| {
                            ui.icon(Icon::FolderOpen).size(15).text_color(pal.mint);
                            ui.text(lang.t("扫描位置", "SCAN LOCATION"))
                                .text_size(12)
                                .font_semibold()
                                .text_color(pal.mint);
                        });
                        let title = name.as_deref().unwrap_or(if self.root.is_some() {
                            lang.t("已选文件夹", "Selected Folder")
                        } else {
                            lang.t("选择扫描文件夹", "Choose Folder to Scan")
                        });
                        ui.heading(title)
                            .font_bold()
                            .text_size(if compact { 26 } else { 32 })
                            .text_color(pal.hero_ink)
                            .truncate();
                        let hint = self
                            .root
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| {
                                lang.t(
                                    "选择一个项目，或拖入包含多个项目的文件夹。",
                                    "Choose a project, or drop a workspace folder containing multiple projects.",
                                )
                                .into()
                            });
                        ui.text(&hint)
                            .text_color(pal.hero_sub)
                            .truncate()
                            .tooltip(&hint);
                        ui.row().pt(6).gap(10).children(|ui| {
                            let label = if self.root.is_some() {
                                lang.t("更换文件夹", "Change Folder")
                            } else {
                                lang.t("选择文件夹", "Choose Folder")
                            };
                            if ui.button(label).icon(Icon::FolderOpen).clicked() {
                                let mut dialog = FileDialog::open_folder().title(lang.t(
                                    "选择项目扫描文件夹",
                                    "Choose Project Workspace Folder",
                                ));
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
                            Icon::Folders,
                            pal.accent,
                            pal.accent_tint,
                            lang.t("项目构建产物", "Project Build Artifacts"),
                            lang.t(
                                "所选目录中的依赖、编译输出与工具缓存。",
                                "Dependencies, build outputs, and tool caches in the selected folder.",
                            ),
                            None,
                        );
                        ui.separator();
                        scope_row(
                            ui,
                            pal,
                            lang,
                            Icon::Sparkle,
                            pal.blue,
                            pal.blue_tint,
                            lang.t("AI 临时文件", "AI Temp Files"),
                            lang.t(
                                "扩展到 Agent 缓存和系统临时目录，查找超过 24 小时的任务产物。",
                                "Scan Agent caches and system temp folders for task outputs older than 24 hours.",
                            ),
                            Some(&mut self.options.include_ai),
                        );
                        if self.options.include_ai {
                            ui.row()
                                .w_fill()
                                .pl(18)
                                .pr(16)
                                .pb(14)
                                .items_center()
                                .gap(10)
                                .children(|ui| {
                                    let label = self
                                        .options
                                        .scratch_dir
                                        .as_ref()
                                        .map(|p| p.display().to_string())
                                        .unwrap_or_else(|| {
                                            lang.t(
                                                "可指定系统临时目录，或单独存放任务输出的子目录。",
                                                "Optionally specify a system temp folder or a dedicated task output subfolder.",
                                            )
                                            .into()
                                        });
                                    ui.column().w_fill().children(|ui| {
                                        ui.text(&label)
                                            .text_sm()
                                            .text_color(pal.muted)
                                            .truncate()
                                            .tooltip(&label);
                                    });
                                    if ui
                                        .button(lang.t("指定目录", "Choose Folder"))
                                        .small()
                                        .outline()
                                        .clicked()
                                    {
                                        let initial = self
                                            .options
                                            .scratch_dir
                                            .clone()
                                            .unwrap_or_else(std::env::temp_dir);
                                        ui.show_file_dialog(
                                            "scratch-folder",
                                            FileDialog::open_folder()
                                                .directory(initial)
                                                .title(lang.t(
                                                    "选择临时文件夹",
                                                    "Choose Temp Folder",
                                                )),
                                        );
                                    }
                                    if self.options.scratch_dir.is_some()
                                        && ui
                                            .button(lang.t("移除指定目录", "Remove Folder"))
                                            .small()
                                            .ghost()
                                            .icon(Icon::Close)
                                            .icon_only()
                                            .tooltip(lang.t("移除指定目录", "Remove Folder"))
                                            .clicked()
                                    {
                                        self.options.scratch_dir = None;
                                        self.scratch_input = None;
                                        self.notices = None;
                                    }
                                });
                            if let Some(input) = &mut self.scratch_input {
                                let mut choice = None;
                                let mut cancel = false;
                                ui.row().px(16).pb(12).w_fill().gap(8).children(|ui| {
                                    ui.text_input(input).placeholder(lang.t(
                                        "系统临时目录或任务子目录",
                                        "System temp directory or task subfolder",
                                    ));
                                    if ui.button(lang.t("使用路径", "Use Path")).clicked() {
                                        choice = Some(PathBuf::from(&*input));
                                    }
                                    cancel = ui
                                        .button(lang.t("取消", "Cancel"))
                                        .ghost()
                                        .clicked();
                                });
                                if cancel {
                                    self.scratch_input = None;
                                    self.notices = None;
                                } else if let Some(path) = choice {
                                    self.set_scratch(&path);
                                }
                            }
                        }
                        ui.separator();
                        scope_row(
                            ui,
                            pal,
                            lang,
                            Icon::Database,
                            pal.ochre,
                            pal.ochre_tint,
                            lang.t("共享开发缓存", "Shared Dev Caches"),
                            lang.t(
                                "扩展到当前用户的 Gradle、Cargo、Xcode 等开发工具缓存。",
                                "Include shared user-level caches for Gradle, Cargo, Xcode, and more.",
                            ),
                            Some(&mut self.options.include_global),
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
                    ui.text(lang.t(
                        "扫描后可逐项勾选并复核路径",
                        "Review and select every item before cleaning",
                    ))
                    .text_color(pal.muted)
                    .text_size(13);
                });
                if ui
                    .button(lang.t("开始扫描", "Start Scan"))
                    .icon_end(Icon::ArrowRight)
                    .primary()
                    .disabled(
                        self.root.is_none()
                            || self.manual_path.is_some()
                            || (self.options.include_ai && self.scratch_input.is_some()),
                    )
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
        let cancelling = self.progress.cancelled.load(Ordering::Relaxed);
        ui.column().fill().center().p(30).gap(14).children(|ui| {
            ui.spinner().size(30);
            let title = match job {
                Job::Scan if cancelling => lang.t("正在停止扫描", "Stopping Scan"),
                Job::Scan | Job::Category(_) => lang.t("正在扫描文件", "Scanning Files"),
                Job::Trash => lang.t("正在移入回收站", "Moving to Trash"),
                Job::Delete => lang.t("正在处理确认的文件", "Processing Confirmed Items"),
            };
            ui.heading(title).text_size(24).text_color(pal.ink);
            if job == Job::Scan {
                if let Some(p) = &self.root {
                    ui.text(p.display()).text_color(pal.muted).truncate();
                }
                let files = self.progress.files_scanned.load(Ordering::Relaxed);
                let bytes = self.progress.bytes_found.load(Ordering::Relaxed);
                let stats = if lang.is_en() {
                    format!(
                        "{files} files checked  ·  {}  ·  {:.0}s",
                        format_bytes(bytes),
                        worker.started.elapsed().as_secs_f64()
                    )
                } else {
                    format!(
                        "已检查 {files} 个文件  ·  {}  ·  {:.0} 秒",
                        format_bytes(bytes),
                        worker.started.elapsed().as_secs_f64()
                    )
                };
                ui.text(stats).text_color(pal.accent);
                if ui
                    .button(lang.t("取消扫描", "Cancel Scan"))
                    .outline()
                    .disabled(cancelling)
                    .clicked()
                {
                    self.progress.cancelled.store(true, Ordering::Relaxed);
                }
            } else {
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
                ui.text(msg).text_color(pal.muted);
            }
        });
        ui.request_repaint_after(Duration::from_millis(250));
    }
}

#[allow(clippy::too_many_arguments)]
fn scope_row(
    ui: &mut Ui<'_>,
    pal: Palette,
    lang: Lang,
    icon: Icon,
    color: Color,
    background: Color,
    title: &str,
    hint: &str,
    enabled: Option<&mut bool>,
) {
    ui.row()
        .w_fill()
        .px(16)
        .py(15)
        .items_center()
        .gap(14)
        .children(|ui| {
            tile(ui, icon, color, background, 40);
            ui.column().w_fill().gap(4).children(|ui| {
                ui.text(title)
                    .text_size(15)
                    .font_semibold()
                    .text_color(pal.ink);
                ui.text(hint).text_size(13).text_color(pal.muted);
            });
            if let Some(value) = enabled {
                ui.switch(value, "").aria_label(title);
            } else {
                ui.text(lang.t("默认扫描", "Always On"))
                    .text_sm()
                    .font_medium()
                    .text_color(pal.accent);
            }
        });
}
