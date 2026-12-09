use super::*;
use cpui::{Color, FileDialog, IconName as Icon, Ui};

impl SweeperApp {
    pub(super) fn setup(&mut self, ui: &mut Ui<'_>) {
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
                .py(20)
                .gap(12)
                .rounded(16)
                .bg(FOREST)
                .children(|ui| {
                    ui.column().w_fill().gap(10).children(|ui| {
                        ui.row().items_center().gap(7).children(|ui| {
                            ui.icon(Icon::FolderOpen).size(16).text_color(MINT);
                            ui.text("扫描位置")
                                .text_size(13)
                                .font_medium()
                                .text_color(MINT);
                        });
                        let title = name.as_deref().unwrap_or(if self.root.is_some() {
                            "已选文件夹"
                        } else {
                            "选择扫描文件夹"
                        });
                        ui.heading(title)
                            .font_bold()
                            .text_size(if compact { 29 } else { 34 })
                            .text_color(SURFACE)
                            .truncate();
                        let hint = self
                            .root
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| "选择一个项目，或拖入包含多个项目的文件夹。".into());
                        ui.text(&hint)
                            .text_color(Color::hex(0xcbdccf))
                            .truncate()
                            .tooltip(&hint);
                        ui.row().pt(6).gap(8).children(|ui| {
                            let label = if self.root.is_some() {
                                "更换文件夹"
                            } else {
                                "选择文件夹"
                            };
                            if ui.button(label).icon(Icon::FolderOpen).clicked() {
                                let mut dialog =
                                    FileDialog::open_folder().title("选择项目扫描文件夹");
                                if let Some(p) = &self.root {
                                    dialog = dialog.directory(p);
                                }
                                ui.show_file_dialog("root-folder", dialog);
                            }
                            if ui
                                .button("输入路径")
                                .icon(Icon::Keyboard)
                                .icon_only()
                                .tooltip("手动输入路径")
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
                        storage_illustration(ui);
                    }
                });
            if let Some(input) = &mut self.manual_path {
                let mut use_path = None;
                let mut cancel = false;
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    ui.text_input(input)
                        .autofocus()
                        .placeholder("文件夹路径")
                        .aria_label("扫描路径");
                    if ui.button("使用路径").clicked() {
                        use_path = Some(PathBuf::from(&*input));
                    }
                    cancel = ui.button("取消").ghost().clicked();
                });
                if cancel {
                    self.manual_path = None;
                }
                if let Some(p) = use_path {
                    self.set_root(p);
                }
            }
            ui.column().w_fill().gap(12).children(|ui| {
                ui.heading("扫描范围").text_size(20);
                ui.column()
                    .w_fill()
                    .border(1, LINE)
                    .rounded(12)
                    .bg(SURFACE)
                    .children(|ui| {
                        scope_row(
                            ui,
                            Icon::Folders,
                            GREEN,
                            PALE,
                            "项目构建产物",
                            "所选目录中的依赖、编译输出与工具缓存。",
                            None,
                        );
                        ui.separator();
                        scope_row(
                            ui,
                            Icon::Sparkle,
                            BLUE,
                            Color::hex(0xe8eff7),
                            "AI 临时文件",
                            "扩展到 Agent 缓存和系统临时目录，查找超过 24 小时的任务产物。",
                            Some(&mut self.options.include_ai),
                        );
                        if self.options.include_ai {
                            ui.row()
                                .w_fill()
                                .pl(18)
                                .pr(12)
                                .pb(12)
                                .items_center()
                                .gap(8)
                                .children(|ui| {
                                    let label = self
                                        .options
                                        .scratch_dir
                                        .as_ref()
                                        .map(|p| p.display().to_string())
                                        .unwrap_or_else(|| {
                                            "可指定系统临时目录，或单独存放任务输出的子目录。"
                                                .into()
                                        });
                                    ui.column().w_fill().children(|ui| {
                                        ui.text(&label)
                                            .text_sm()
                                            .muted()
                                            .truncate()
                                            .tooltip(&label);
                                    });
                                    if ui.button("指定目录").small().outline().clicked() {
                                        let initial = self
                                            .options
                                            .scratch_dir
                                            .clone()
                                            .unwrap_or_else(std::env::temp_dir);
                                        ui.show_file_dialog(
                                            "scratch-folder",
                                            FileDialog::open_folder()
                                                .directory(initial)
                                                .title("选择临时文件夹"),
                                        );
                                    }
                                    if self.options.scratch_dir.is_some()
                                        && ui
                                            .button("移除指定目录")
                                            .small()
                                            .ghost()
                                            .icon(Icon::Close)
                                            .icon_only()
                                            .tooltip("移除指定目录")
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
                                ui.row().px(16).pb(10).w_fill().gap(8).children(|ui| {
                                    ui.text_input(input).placeholder("系统临时目录或任务子目录");
                                    if ui.button("使用路径").clicked() {
                                        choice = Some(PathBuf::from(&*input));
                                    }
                                    cancel = ui.button("取消输入").small().ghost().clicked();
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
                            Icon::Database,
                            OCHRE,
                            Color::hex(0xf4edde),
                            "共享开发缓存",
                            "扩展到当前用户的 Gradle、Cargo、Xcode 等开发工具缓存。",
                            Some(&mut self.options.include_global),
                        );
                    });
            });
        });
        ui.separator();
        ui.row()
            .w_fill()
            .items_center()
            .bg(SURFACE)
            .px(padding)
            .py(14)
            .gap(12)
            .children(|ui| {
                ui.icon(Icon::ShieldCheck).text_color(GREEN).size(17);
                ui.column().w_fill().children(|ui| {
                    ui.text("扫描后可逐项勾选并复核路径").muted().text_size(13);
                });
                if ui
                    .button("开始扫描")
                    .large()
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
        let job = worker.kind;
        let cancelling = self.progress.cancelled.load(Ordering::Relaxed);
        ui.column().fill().center().p(30).gap(14).children(|ui| {
            ui.spinner().size(30);
            let title = match job {
                Job::Scan if cancelling => "正在停止扫描",
                Job::Scan | Job::Category(_) => "正在扫描文件",
                Job::Trash => "正在移入回收站",
                Job::Delete => "正在处理确认的文件",
            };
            ui.heading(title).text_size(24);
            if job == Job::Scan {
                if let Some(p) = &self.root {
                    ui.text(p.display()).muted().truncate();
                }
                let files = self.progress.files_scanned.load(Ordering::Relaxed);
                let bytes = self.progress.bytes_found.load(Ordering::Relaxed);
                ui.text(format!(
                    "已检查 {files} 个文件  ·  {}  ·  {:.0} 秒",
                    format_bytes(bytes),
                    worker.started.elapsed().as_secs_f64()
                ))
                .text_color(GREEN);
                if ui
                    .button("取消扫描")
                    .outline()
                    .disabled(cancelling)
                    .clicked()
                {
                    self.progress.cancelled.store(true, Ordering::Relaxed);
                }
            } else {
                ui.text(format!(
                    "正在核对并处理 {} 项，结果会列在操作记录中。",
                    self.checked_paths.len()
                ))
                .muted();
            }
        });
        ui.request_repaint_after(Duration::from_millis(250));
    }
}

fn scope_row(
    ui: &mut Ui<'_>,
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
                ui.text(title).text_size(15).font_semibold();
                ui.text(hint).text_size(13).muted();
            });
            if let Some(value) = enabled {
                ui.switch(value, "").aria_label(title);
            } else {
                ui.text("默认扫描").text_sm().text_color(GREEN);
            }
        });
}
