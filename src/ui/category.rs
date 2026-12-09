use super::*;
use cpui::{Color, FileDialog, FileDialogOutcome, Ui};

impl Tab {
    pub(super) fn category(self) -> Option<ScanCategory> {
        match self {
            Self::Projects => Some(ScanCategory::Projects),
            Self::Ai => Some(ScanCategory::Ai),
            Self::Global => Some(ScanCategory::Global),
            _ => None,
        }
    }
}

pub(super) fn info(category: ScanCategory) -> (Icon, &'static str, Color, Color) {
    match category {
        ScanCategory::Projects => (Icon::Folders, "项目产物", GREEN, PALE),
        ScanCategory::Ai => (
            Icon::Sparkle,
            "AI 临时文件",
            Color::hex(0x44668e),
            Color::hex(0xe7eef8),
        ),
        ScanCategory::Global => (Icon::Database, "开发缓存", OCHRE, Color::hex(0xf6eddf)),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Field {
    Project,
    Scratch,
}

pub(super) struct ScopeForm {
    category: ScanCategory,
    workspace: Option<PathBuf>,
    scratch: Option<PathBuf>,
    entry: Option<(Field, String)>,
    error: Option<String>,
}

impl ScopeForm {
    fn set_path(&mut self, field: Field, path: &Path) {
        let result = match field {
            Field::Project if path.is_dir() => Ok(path.to_owned()),
            Field::Project => Err("请选择一个可访问的项目文件夹。".to_owned()),
            Field::Scratch => crate::scanner::validate_scratch_dir(path),
        };
        match result {
            Ok(p) => {
                match field {
                    Field::Project => self.workspace = Some(p),
                    Field::Scratch => self.scratch = Some(p),
                }
                self.entry = None;
                self.error = None;
            }
            Err(msg) => {
                self.entry = Some((field, path.display().to_string()));
                self.error = Some(msg);
            }
        }
    }

    fn folder(&mut self, ui: &mut Ui<'_>, field: Field, title: &str, fallback: &str) {
        let (current, key) = match field {
            Field::Project => (&self.workspace, "category-project"),
            Field::Scratch => (&self.scratch, "category-scratch"),
        };
        let current = current.clone();
        ui.column().w_fill().gap(6).children(|ui| {
            ui.text(title).font_semibold();
            ui.row()
                .w_fill()
                .p(10)
                .bg(PAPER)
                .rounded(8)
                .items_center()
                .gap(8)
                .children(|ui| {
                    ui.icon(Icon::Folder).size(16).text_color(MUTED);
                    let label = current
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| fallback.to_owned());
                    ui.column().w_fill().children(|ui| {
                        ui.text(&label).truncate().text_sm().tooltip(&label);
                    });
                    if ui
                        .button("选择")
                        .small()
                        .outline()
                        .aria_label(format!("选择{title}"))
                        .clicked()
                    {
                        let mut dialog = FileDialog::open_folder().title(title);
                        if let Some(p) = &current {
                            dialog = dialog.directory(p);
                        } else if field == Field::Scratch {
                            dialog = dialog.directory(std::env::temp_dir());
                        }
                        ui.show_file_dialog(key, dialog);
                    }
                    if ui
                        .button("输入路径")
                        .small()
                        .ghost()
                        .icon(Icon::Keyboard)
                        .icon_only()
                        .tooltip("输入路径")
                        .aria_label(format!("输入{title}路径"))
                        .clicked()
                    {
                        self.entry = Some((
                            field,
                            current
                                .as_ref()
                                .map(|p| p.display().to_string())
                                .unwrap_or_default(),
                        ));
                        self.error = None;
                    }
                    if current.is_some()
                        && self.category == ScanCategory::Ai
                        && ui
                            .button("移除")
                            .icon(Icon::Close)
                            .icon_only()
                            .tooltip("移除")
                            .small()
                            .ghost()
                            .aria_label(format!("移除{title}"))
                            .clicked()
                    {
                        match field {
                            Field::Project => self.workspace = None,
                            Field::Scratch => self.scratch = None,
                        }
                        self.entry = None;
                        self.error = None;
                    }
                });
        });
        if let Some((active, input)) = &mut self.entry
            && *active == field
        {
            let mut chosen = None;
            let mut cancel = false;
            ui.row().w_fill().gap(6).children(|ui| {
                ui.text_input(input)
                    .placeholder("输入完整文件夹路径")
                    .aria_label("分类扫描路径")
                    .autofocus();
                if ui.button("使用路径").small().clicked() {
                    chosen = Some(PathBuf::from(input.as_str()));
                }
                cancel = ui.button("取消输入").small().ghost().clicked();
            });
            if let Some(path) = chosen {
                self.set_path(field, &path);
            }
            if cancel {
                self.entry = None;
                self.error = None;
            }
        }
    }
}

impl SweeperApp {
    fn category_scope(&self, category: ScanCategory) -> ScopeForm {
        let previous = self.snapshot.as_ref().and_then(|s| s.metrics(category));
        let workspace = match (category, previous) {
            (ScanCategory::Global, _) => None,
            (_, Some(m)) => m.workspace.clone(),
            (_, None) => self.root.clone(),
        };
        let scratch = match (category, previous) {
            (ScanCategory::Ai, Some(m)) => m.scratch_dir.clone(),
            (ScanCategory::Ai, None) => self.options.scratch_dir.clone(),
            _ => None,
        };
        ScopeForm {
            category,
            workspace,
            scratch,
            entry: None,
            error: None,
        }
    }

    fn edit_scope(&mut self, ui: &mut Ui<'_>, category: ScanCategory) {
        self.scope_form = Some(self.category_scope(category));
        ui.open_dialog("category-scope");
    }

    fn start_category(&mut self, ui: &mut Ui<'_>, form: ScopeForm) {
        if self.worker.is_some() {
            return;
        }
        let ScopeForm {
            category,
            workspace,
            scratch,
            ..
        } = form;
        if category == ScanCategory::Projects && workspace.is_none() {
            self.edit_scope(ui, category);
            return;
        }
        self.progress = Arc::new(ScanProgress::default());
        let progress = self.progress.clone();
        self.run_worker(ui, Job::Category(category), move || {
            let result =
                scan_category(category, workspace.as_deref(), scratch.as_deref(), progress);
            Finished::Category(category, result)
        });
    }

    pub(super) fn finish_category(&mut self, category: ScanCategory, fresh: ScanSnapshot) {
        let snap = self.snapshot.get_or_insert_with(ScanSnapshot::default);
        let before = self.checked_paths.len();
        let previous: HashMap<_, _> = snap
            .entries_in(category)
            .filter(|(p, _)| self.checked_paths.contains(*p) || self.failed.contains_key(*p))
            .map(|(p, s)| (p.to_path_buf(), s.clone()))
            .collect();
        let skipped = fresh.skipped_paths;
        let elapsed = fresh.scan_duration;
        snap.replace_category(category, fresh);
        let updated: HashMap<_, _> = snap.entries_in(category).collect();
        self.checked_paths.retain(|p| {
            previous
                .get(p)
                .is_none_or(|old| updated.get(p.as_path()) == Some(&old))
        });
        self.failed.retain(|p, _| !previous.contains_key(p));
        let count = updated.len();
        let existing: HashSet<_> = ScanCategory::ALL
            .into_iter()
            .flat_map(|c| snap.entries_in(c).map(|(p, _)| p))
            .collect();
        self.checked_paths
            .retain(|p| existing.contains(p.as_path()));
        self.failed.retain(|p, _| existing.contains(p.as_path()));
        if category == ScanCategory::Projects
            && let Some(root) = snap.metrics(category).and_then(|m| m.workspace.clone())
        {
            self.root = Some(root);
        }
        self.browse.reset_unavailable_filters(category, snap);
        let (_, label, _, _) = info(category);
        self.note(
            format!("{label}扫描完成"),
            format!(
                "{count} 项候选 · {:.1} 秒 · 跳过 {skipped} 处",
                elapsed.as_secs_f64()
            ),
            false,
        );
        let invalid = before - self.checked_paths.len();
        if skipped > 0 || invalid > 0 {
            let mut notices = Vec::new();
            if skipped > 0 {
                notices.push(format!("{skipped} 处未能完整检查"));
            }
            if invalid > 0 {
                notices.push(format!(
                    "{invalid} 项先前勾选的文件已变动或移出范围，需重新勾选"
                ));
            }
            self.notices = Some(notices.join(" · "));
        }
    }

    pub(super) fn scope_dialog(&mut self, ui: &mut Ui<'_>) {
        if !ui.is_dialog_open("category-scope") {
            self.scope_form = None;
            return;
        }
        let Some(form) = &mut self.scope_form else {
            return;
        };
        for (field, key) in [
            (Field::Project, "category-project"),
            (Field::Scratch, "category-scratch"),
        ] {
            match ui.file_dialog_outcome(key) {
                Some(FileDialogOutcome::Chosen([p])) => form.set_path(field, p),
                Some(FileDialogOutcome::Unavailable) => form.entry = Some((field, String::new())),
                _ => {}
            }
        }
        let (_, label, _, _) = info(form.category);
        let mut apply = false;
        ui.dialog("category-scope")
            .title(format!("{label}扫描范围"))
            .children(|ui| {
                ui.column().w_fill().gap(14).children(|ui| {
                    if form.category == ScanCategory::Ai {
                        ui.row()
                            .w_fill()
                            .p(12)
                            .items_center()
                            .gap(10)
                            .bg(PALE)
                            .rounded(10)
                            .children(|ui| {
                                ui.icon(Icon::ShieldCheck).text_color(GREEN);
                                ui.column().w_fill().gap(3).children(|ui| {
                                    ui.text("系统临时目录与 Agent 输出").font_semibold();
                                    ui.text("只列出至少 24 小时未修改的任务文件。")
                                        .muted()
                                        .text_sm();
                                });
                            });
                        form.folder(
                            ui,
                            Field::Scratch,
                            "临时文件夹",
                            "可选，例如 /tmp 或 /tmp/my-task",
                        );
                        ui.text("系统临时目录按 Agent 特征识别。选择任务专用子目录还会检查其中的脚本、日志等输出。")
                            .muted()
                            .text_sm();
                        form.folder(
                            ui,
                            Field::Project,
                            "附加项目目录",
                            "可选，用于查找项目内的任务产物",
                        );
                    } else {
                        form.folder(
                            ui,
                            Field::Project,
                            "项目文件夹",
                            "请选择项目或包含多个项目的文件夹",
                        );
                    }
                    if let Some(e) = &form.error {
                        ui.text(e).text_sm().text_color(OCHRE);
                    }
                    ui.separator();
                    ui.row().w_fill().justify_end().gap(8).children(|ui| {
                        if ui.button("取消").outline().clicked() {
                            ui.close_dialog("category-scope");
                        }
                        apply = ui
                            .button("应用并扫描")
                            .primary()
                            .icon_end(Icon::ArrowRight)
                            .disabled(
                                form.entry.is_some()
                                    || form.error.is_some()
                                    || (form.category == ScanCategory::Projects
                                        && form.workspace.is_none()),
                            )
                            .clicked();
                    });
                });
            });
        if apply && let Some(form) = self.scope_form.take() {
            ui.close_dialog("category-scope");
            self.start_category(ui, form);
        }
    }

    pub(super) fn category_body(&mut self, ui: &mut Ui<'_>) {
        let Some(category) = self.tab.category() else {
            return;
        };
        let (icon, label, accent, tint) = info(category);
        let metrics = self.snapshot.as_ref().and_then(|s| s.metrics(category));
        let scanned = self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.has_category(category));
        let compact = ui.available_width() < 740.;
        let last = metrics.map(|m| local_time(m.finished_at));
        let time = metrics.map(|m| m.duration);
        let working = self
            .worker
            .as_ref()
            .is_some_and(|w| w.kind == Job::Category(category));
        let busy = self.worker.is_some();
        let scope = self.category_scope(category);
        let description = match category {
            ScanCategory::Ai => {
                let mut s = String::from("系统临时目录与 Agent 输出");
                if scope.scratch.is_some() {
                    s.push_str(" · 已指定临时文件夹");
                }
                if scope.workspace.is_some() {
                    s.push_str(" · 项目目录");
                }
                s
            }
            ScanCategory::Global => "当前用户的工具链与依赖缓存".into(),
            ScanCategory::Projects => scope
                .workspace
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "选择一个项目或包含多个项目的文件夹".into()),
        };
        let (count, size) = self
            .snapshot
            .as_ref()
            .map(|s| match category {
                ScanCategory::Projects => (
                    s.projects.iter().map(|p| p.artifacts.len()).sum(),
                    s.total_project_bytes,
                ),
                ScanCategory::Ai => (s.ai_temps.len(), s.total_ai_bytes),
                ScanCategory::Global => (s.global_caches.len(), s.total_global_bytes),
            })
            .unwrap_or_default();
        ui.column()
            .fill()
            .p(if compact { 18 } else { 26 })
            .gap(14)
            .children(|ui| {
                ui.row().w_fill().items_center().gap(12).children(|ui| {
                    if !compact {
                        tile(ui, icon, accent, tint, 48);
                    }
                    ui.column().w_fill().gap(4).children(|ui| {
                        ui.heading(label).text_size(if compact { 24 } else { 28 });
                        ui.text(&description)
                            .text_sm()
                            .muted()
                            .truncate()
                            .tooltip(&description);
                    });
                    if category != ScanCategory::Global
                        && ui
                            .button("调整范围")
                            .small()
                            .outline()
                            .icon(Icon::Settings)
                            .disabled(busy)
                            .clicked()
                    {
                        self.edit_scope(ui, category);
                    }
                    let action = if scanned {
                        "重新扫描此类"
                    } else {
                        "扫描此类"
                    };
                    if ui
                        .button(action)
                        .primary()
                        .icon(Icon::Refresh)
                        .disabled(busy)
                        .clicked()
                    {
                        self.start_category(ui, self.category_scope(category));
                    }
                });
                if working {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .px(14)
                        .py(10)
                        .bg(tint)
                        .rounded(10)
                        .gap(10)
                        .children(|ui| {
                            ui.spinner();
                            let files = self.progress.files_scanned.load(Ordering::Relaxed);
                            ui.text(format!("正在扫描{label} · 已检查 {files} 个文件"))
                                .text_color(accent);
                            ui.spacer();
                            let cancelled = self.progress.cancelled.load(Ordering::Relaxed);
                            if ui
                                .button(if cancelled {
                                    "正在停止"
                                } else {
                                    "取消扫描"
                                })
                                .small()
                                .outline()
                                .disabled(cancelled)
                                .clicked()
                            {
                                self.progress.cancelled.store(true, Ordering::Relaxed);
                            }
                        });
                    ui.request_repaint_after(Duration::from_millis(200));
                }
                if let Some(last) = &last {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .px(18)
                        .py(12)
                        .gap(16)
                        .rounded(12)
                        .border(1, LINE)
                        .bg(SURFACE)
                        .children(|ui| {
                            metric(ui, "候选占用", &format_bytes(size), accent);
                            divider(ui);
                            metric(ui, "候选条目", &format!("{count} 项"), INK);
                            divider(ui);
                            ui.column().w_fill().gap(4).children(|ui| {
                                ui.text("上次扫描").text_sm().muted();
                                ui.text(last).text_size(16).font_medium();
                            });
                            if !compact && let Some(t) = time {
                                let duration = if t.as_secs() < 1 {
                                    format!("{} 毫秒", t.as_millis().max(1))
                                } else {
                                    format!("{:.1} 秒", t.as_secs_f64())
                                };
                                ui.text(format!("耗时 {duration}")).muted().text_sm();
                            }
                        });
                }
                if scanned && count > 0 {
                    results::results(ui, self);
                } else {
                    category_empty(ui, category, scanned, working);
                }
            });
    }
}

fn metric(ui: &mut Ui<'_>, label: &str, value: &str, accent: Color) {
    ui.column().w_fill().gap(2).children(|ui| {
        ui.text(label).text_sm().muted();
        ui.text(value)
            .text_size(24)
            .font_semibold()
            .text_color(accent);
    });
}

fn divider(ui: &mut Ui<'_>) {
    ui.column().size(1, 32).bg(LINE).children(|_| {});
}

fn category_empty(ui: &mut Ui<'_>, category: ScanCategory, scanned: bool, working: bool) {
    let (icon, label, accent, tint) = info(category);
    let dark = match category {
        ScanCategory::Ai => Color::hex(0x263e55),
        ScanCategory::Projects => FOREST,
        ScanCategory::Global => Color::hex(0x55432c),
    };
    let title = if working {
        "正在检查文件".to_owned()
    } else if scanned {
        format!("未发现{label}")
    } else {
        match category {
            ScanCategory::Ai => "查看 Agent 留下的任务文件",
            ScanCategory::Projects => "查看项目的构建产物",
            ScanCategory::Global => "查看共享开发缓存",
        }
        .to_owned()
    };
    let hint = match category {
        ScanCategory::Ai => "查找较早的脚本、日志与验证输出，可在扫描范围中添加任务目录。",
        ScanCategory::Projects => "根据项目清单识别可重建的依赖和编译输出。",
        ScanCategory::Global => "扫描本机开发工具存放下载包和构建缓存的位置。",
    };
    ui.scroll().fill().gap(15).children(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .px(23)
            .py(14)
            .gap(12)
            .bg(dark)
            .rounded(14)
            .children(|ui| {
                ui.column().w_fill().gap(7).children(|ui| {
                    ui.heading(&title).text_size(23).text_color(SURFACE);
                    ui.text(hint).text_color(Color::hex(0xe1e7e8)).text_size(13);
                });
                scan_art(ui, icon, tint, dark);
            });
        ui.text("扫描来源").text_size(15).font_semibold();
        ui.column()
            .w_fill()
            .bg(SURFACE)
            .rounded(12)
            .border(1, LINE)
            .children(|ui| {
                let rules = match category {
                    ScanCategory::Ai => [
                        (
                            Icon::Terminal,
                            "Agent 任务输出",
                            "Codex 验证脚本、Claude 后台任务和 Gemini 工具输出。",
                        ),
                        (
                            Icon::Clock,
                            "系统临时文件",
                            "按工具名称和用途识别，保留最近 24 小时修改的文件。",
                        ),
                        (
                            Icon::FolderPlus,
                            "指定临时文件夹",
                            "可选择系统临时目录，或选择任务子目录来识别自定义名称的输出。",
                        ),
                    ],
                    ScanCategory::Projects => [
                        (
                            Icon::Folders,
                            "项目清单",
                            "识别 Cargo、Gradle、Node、Python 等项目。",
                        ),
                        (
                            Icon::Package,
                            "依赖与构建目录",
                            "按项目类型查找可重新生成的依赖、编译输出与缓存。",
                        ),
                        (
                            Icon::ShieldCheck,
                            "源码保护",
                            "含版本库的目录、符号链接目标不会作为整体清理。",
                        ),
                    ],
                    ScanCategory::Global => [
                        (
                            Icon::Database,
                            "依赖下载",
                            "Gradle、Cargo、npm、CocoaPods 等工具的共享缓存。",
                        ),
                        (
                            Icon::Layers,
                            "编译缓存",
                            "检查 Xcode DerivedData 和 Kotlin/Native 等构建缓存。",
                        ),
                        (
                            Icon::ShieldCheck,
                            "当前用户范围",
                            "扫描已知工具缓存位置，清理前可以逐项复核。",
                        ),
                    ],
                };
                for (index, (icon, name, hint)) in rules.into_iter().enumerate() {
                    if index > 0 {
                        ui.separator();
                    }
                    ui.row()
                        .w_fill()
                        .items_center()
                        .px(16)
                        .py(12)
                        .gap(12)
                        .children(|ui| {
                            tile(ui, icon, accent, tint, 34);
                            ui.column().w_fill().gap(2).children(|ui| {
                                ui.text(name).font_medium();
                                ui.text(hint).text_sm().muted();
                            });
                        });
                }
            });
    });
}

// A stack of inventory sheets, rendered in the same palette as the current category.
fn scan_art(ui: &mut Ui<'_>, icon: Icon, tint: Color, base: Color) {
    use cpui::Rect;
    ui.canvas(142, 88).paint(|p| {
        for (x, y, w, h, c) in [
            (44., 5., 84., 57., base.mix(tint, 0.21)),
            (31., 13., 87., 59., base.mix(tint, 0.46)),
            (16., 24., 89., 58., tint),
        ] {
            p.rounded(Rect::new(x, y, w, h), 7., c);
        }
        p.icon(icon, Rect::new(27., 36., 20., 20.), base);
        p.rounded(Rect::new(54., 38., 35., 3.), 1.5, base.mix(tint, 0.15));
        p.rounded(Rect::new(54., 46., 25., 3.), 1.5, base.mix(tint, 0.55));
        for i in 0..12 {
            p.rect(
                Rect::new(
                    28. + i as f32 * 5.,
                    65.,
                    if i % 3 == 0 { 3. } else { 1.3 },
                    6.,
                ),
                base.mix(tint, 0.36),
            );
        }
    });
}
