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

pub(super) fn info(
    category: ScanCategory,
    lang: Lang,
    pal: Palette,
) -> (Icon, &'static str, Color, Color) {
    match category {
        ScanCategory::Projects => (
            Icon::Folders,
            lang.t("项目产物", "Projects"),
            pal.accent,
            pal.accent_tint,
        ),
        ScanCategory::Ai => (
            Icon::Sparkle,
            lang.t("AI 临时文件", "AI Temp Files"),
            pal.blue,
            pal.blue_tint,
        ),
        ScanCategory::Global => (
            Icon::Database,
            lang.t("开发缓存", "Dev Caches"),
            pal.ochre,
            pal.ochre_tint,
        ),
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
    fn set_path(&mut self, field: Field, path: &Path, lang: Lang) {
        let result = match field {
            Field::Project if path.is_dir() => Ok(path.to_owned()),
            Field::Project => Err(lang
                .t(
                    "请选择一个可访问的项目文件夹。",
                    "Please choose an accessible project folder.",
                )
                .to_owned()),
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

    fn folder(
        &mut self,
        ui: &mut Ui<'_>,
        pal: Palette,
        lang: Lang,
        field: Field,
        title: &str,
        fallback: &str,
    ) {
        let (current, key) = match field {
            Field::Project => (&self.workspace, "category-project"),
            Field::Scratch => (&self.scratch, "category-scratch"),
        };
        let current = current.clone();
        ui.column().w_fill().gap(6).children(|ui| {
            ui.text(title).font_semibold().text_color(pal.ink);
            ui.row()
                .w_fill()
                .p(10)
                .bg(pal.paper)
                .border(1, pal.line)
                .rounded(8)
                .items_center()
                .gap(8)
                .children(|ui| {
                    ui.icon(Icon::Folder).size(16).text_color(pal.muted);
                    let label = current
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| fallback.to_owned());
                    ui.column().w_fill().children(|ui| {
                        ui.text(&label)
                            .truncate()
                            .text_sm()
                            .text_color(pal.ink)
                            .tooltip(&label);
                    });
                    if ui
                        .button(lang.t("选择", "Choose"))
                        .small()
                        .outline()
                        .aria_label(title)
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
                        .button(lang.t("输入路径", "Enter Path"))
                        .small()
                        .ghost()
                        .icon(Icon::Keyboard)
                        .icon_only()
                        .tooltip(lang.t("输入路径", "Type path"))
                        .aria_label(title)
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
                            .button(lang.t("移除", "Remove"))
                            .icon(Icon::Close)
                            .icon_only()
                            .tooltip(lang.t("移除", "Remove"))
                            .small()
                            .ghost()
                            .aria_label(title)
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
                    .placeholder(lang.t("输入完整文件夹路径", "Enter full folder path"))
                    .aria_label(lang.t("分类扫描路径", "Category scan path"))
                    .autofocus();
                if ui.button(lang.t("使用路径", "Use")).small().clicked() {
                    chosen = Some(PathBuf::from(input.as_str()));
                }
                cancel = ui.button(lang.t("取消", "Cancel")).small().ghost().clicked();
            });
            if let Some(path) = chosen {
                self.set_path(field, &path, lang);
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
        let lang = self.prefs.lang;
        let pal = self.palette();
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
        let (_, label, _, _) = info(category, lang, pal);
        let title = if lang.is_en() {
            format!("{label} Scan Complete")
        } else {
            format!("{label} 扫描完成")
        };
        let detail = if lang.is_en() {
            format!(
                "{} · {:.1}s · {skipped} skipped",
                lang.count_items(count),
                elapsed.as_secs_f64()
            )
        } else {
            format!(
                "{count} 项候选 · {:.1} 秒 · 跳过 {skipped} 处",
                elapsed.as_secs_f64()
            )
        };
        self.note(title, detail, false);
        let invalid = before - self.checked_paths.len();
        if skipped > 0 || invalid > 0 {
            let mut notices = Vec::new();
            if skipped > 0 {
                notices.push(if lang.is_en() {
                    format!("{skipped} paths skipped")
                } else {
                    format!("{skipped} 处未能完整检查")
                });
            }
            if invalid > 0 {
                notices.push(if lang.is_en() {
                    format!("{invalid} previously selected items changed and were unchecked")
                } else {
                    format!("{invalid} 项先前勾选的文件已变动或移出范围，需重新勾选")
                });
            }
            self.notices = Some(notices.join(" · "));
        }
    }

    pub(super) fn scope_dialog(&mut self, ui: &mut Ui<'_>) {
        if !ui.is_dialog_open("category-scope") {
            self.scope_form = None;
            return;
        }
        let pal = self.palette();
        let lang = self.prefs.lang;
        let Some(form) = &mut self.scope_form else {
            return;
        };
        for (field, key) in [
            (Field::Project, "category-project"),
            (Field::Scratch, "category-scratch"),
        ] {
            match ui.file_dialog_outcome(key) {
                Some(FileDialogOutcome::Chosen([p])) => form.set_path(field, p, lang),
                Some(FileDialogOutcome::Unavailable) => form.entry = Some((field, String::new())),
                _ => {}
            }
        }
        let (_, label, _, _) = info(form.category, lang, pal);
        let mut apply = false;
        let dialog_title = if lang.is_en() {
            format!("{label} Scope")
        } else {
            format!("{label} 扫描范围")
        };
        ui.dialog("category-scope")
            .title(dialog_title)
            .children(|ui| {
                ui.column().w_fill().gap(14).children(|ui| {
                    if form.category == ScanCategory::Ai {
                        ui.row()
                            .w_fill()
                            .p(12)
                            .items_center()
                            .gap(10)
                            .bg(pal.accent_tint)
                            .rounded(10)
                            .children(|ui| {
                                ui.icon(Icon::ShieldCheck).text_color(pal.accent);
                                ui.column().w_fill().gap(3).children(|ui| {
                                    ui.text(lang.t(
                                        "系统临时目录与 Agent 输出",
                                        "System Temp & Agent Outputs",
                                    ))
                                    .font_semibold()
                                    .text_color(pal.ink);
                                    ui.text(lang.t(
                                        "只列出至少 24 小时未修改的任务文件。",
                                        "Only lists task outputs untouched for at least 24 hours.",
                                    ))
                                    .text_color(pal.muted)
                                    .text_sm();
                                });
                            });
                        form.folder(
                            ui,
                            pal,
                            lang,
                            Field::Scratch,
                            lang.t("临时文件夹", "Temp Folder"),
                            lang.t(
                                "可选，例如 /tmp 或 /tmp/my-task",
                                "Optional, e.g. /tmp or /tmp/my-task",
                            ),
                        );
                        ui.text(lang.t(
                            "系统临时目录按 Agent 特征识别。选择任务专用子目录还会检查其中的脚本、日志等输出。",
                            "System temp directories are matched by Agent signatures. Picking a task subfolder also inspects scripts and logs inside.",
                        ))
                        .text_color(pal.muted)
                        .text_sm();
                        form.folder(
                            ui,
                            pal,
                            lang,
                            Field::Project,
                            lang.t("附加项目目录", "Additional Project Folder"),
                            lang.t(
                                "可选，用于查找项目内的任务产物",
                                "Optional, to find task outputs inside projects",
                            ),
                        );
                    } else {
                        form.folder(
                            ui,
                            pal,
                            lang,
                            Field::Project,
                            lang.t("项目文件夹", "Project Folder"),
                            lang.t(
                                "请选择项目或包含多个项目的文件夹",
                                "Choose a project or workspace folder",
                            ),
                        );
                    }
                    if let Some(e) = &form.error {
                        ui.text(e).text_sm().text_color(pal.ochre);
                    }
                    ui.separator();
                    ui.row().w_fill().justify_end().gap(8).children(|ui| {
                        if ui.button(lang.t("取消", "Cancel")).outline().clicked() {
                            ui.close_dialog("category-scope");
                        }
                        apply = ui
                            .button(lang.t("应用并扫描", "Apply & Scan"))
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
        let pal = self.palette();
        let lang = self.prefs.lang;
        let (icon, label, accent, tint) = info(category, lang, pal);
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
                let mut s = String::from(lang.t(
                    "系统临时目录与 Agent 输出",
                    "System temp & Agent outputs",
                ));
                if scope.scratch.is_some() {
                    s.push_str(lang.t(" · 已指定临时文件夹", " · Custom temp folder"));
                }
                if scope.workspace.is_some() {
                    s.push_str(lang.t(" · 项目目录", " · Project folder"));
                }
                s
            }
            ScanCategory::Global => lang
                .t(
                    "当前用户的工具链与依赖缓存",
                    "Current user toolchain and dependency caches",
                )
                .into(),
            ScanCategory::Projects => scope
                .workspace
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| {
                    lang.t(
                        "选择一个项目或包含多个项目的文件夹",
                        "Choose a project or workspace folder",
                    )
                    .into()
                }),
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
            .gap(16)
            .children(|ui| {
                // 标题与操作按钮行：按钮尺寸完全统一，避免高低错落
                ui.row().w_fill().items_center().gap(12).children(|ui| {
                    if !compact {
                        tile(ui, icon, accent, tint, 46);
                    }
                    ui.column().w_fill().gap(4).children(|ui| {
                        ui.heading(label)
                            .text_size(if compact { 22 } else { 26 })
                            .text_color(pal.ink);
                        ui.text(&description)
                            .text_sm()
                            .text_color(pal.muted)
                            .truncate()
                            .tooltip(&description);
                    });
                    if category != ScanCategory::Global
                        && ui
                            .button(lang.t("调整范围", "Scope"))
                            .outline()
                            .icon(Icon::Settings)
                            .disabled(busy)
                            .clicked()
                    {
                        self.edit_scope(ui, category);
                    }
                    let action = if scanned {
                        lang.t("重新扫描", "Rescan")
                    } else {
                        lang.t("开始扫描", "Scan")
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
                            let msg = if lang.is_en() {
                                format!("Scanning {label} · {files} files checked")
                            } else {
                                format!("正在扫描 {label} · 已检查 {files} 个文件")
                            };
                            ui.text(msg).text_color(accent);
                            ui.spacer();
                            let cancelled = self.progress.cancelled.load(Ordering::Relaxed);
                            if ui
                                .button(if cancelled {
                                    lang.t("正在停止", "Stopping")
                                } else {
                                    lang.t("取消扫描", "Cancel")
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
                        .px(20)
                        .py(14)
                        .gap(18)
                        .rounded(12)
                        .border(1, pal.line)
                        .bg(pal.surface)
                        .children(|ui| {
                            metric(
                                ui,
                                pal,
                                lang.t("候选占用", "Candidate Size"),
                                &format_bytes(size),
                                accent,
                            );
                            divider(ui, pal);
                            metric(
                                ui,
                                pal,
                                lang.t("候选条目", "Items Found"),
                                &lang.count_items(count),
                                pal.ink,
                            );
                            divider(ui, pal);
                            ui.column().w_fill().gap(4).children(|ui| {
                                ui.text(lang.t("上次扫描", "Last Scan"))
                                    .text_sm()
                                    .text_color(pal.muted);
                                ui.text(last)
                                    .text_size(16)
                                    .font_medium()
                                    .text_color(pal.ink);
                            });
                            if !compact && let Some(t) = time {
                                let duration = lang.duration_short(t);
                                let text = if lang.is_en() {
                                    format!("Took {duration}")
                                } else {
                                    format!("耗时 {duration}")
                                };
                                ui.text(text).text_color(pal.muted).text_sm();
                            }
                        });
                }

                if scanned && count > 0 {
                    results::results(ui, self);
                } else {
                    category_empty(ui, pal, lang, category, scanned, working);
                }
            });
    }
}

fn metric(ui: &mut Ui<'_>, pal: Palette, label: &str, value: &str, accent: Color) {
    ui.column().w_fill().gap(2).children(|ui| {
        ui.text(label).text_sm().text_color(pal.muted);
        ui.text(value)
            .text_size(23)
            .font_semibold()
            .text_color(accent);
    });
}

fn divider(ui: &mut Ui<'_>, pal: Palette) {
    ui.column().size(1, 32).bg(pal.line).children(|_| {});
}

fn category_empty(
    ui: &mut Ui<'_>,
    pal: Palette,
    lang: Lang,
    category: ScanCategory,
    scanned: bool,
    working: bool,
) {
    let (icon, label, accent, tint) = info(category, lang, pal);
    let dark = match category {
        ScanCategory::Ai => pal.ai_hero,
        ScanCategory::Projects => pal.hero_bg,
        ScanCategory::Global => pal.global_hero,
    };
    let title = if working {
        lang.t("正在检查文件", "Inspecting Files").to_owned()
    } else if scanned {
        if lang.is_en() {
            format!("No {label} Found")
        } else {
            format!("未发现 {label}")
        }
    } else {
        match category {
            ScanCategory::Ai => lang.t(
                "查看 Agent 留下的任务文件",
                "Inspect Agent Task Outputs",
            ),
            ScanCategory::Projects => lang.t("查看项目的构建产物", "Inspect Build Artifacts"),
            ScanCategory::Global => lang.t("查看共享开发缓存", "Inspect Shared Dev Caches"),
        }
        .to_owned()
    };
    let hint = match category {
        ScanCategory::Ai => lang.t(
            "查找较早的脚本、日志与验证输出，可在扫描范围中添加任务目录。",
            "Find older scripts, logs, and verification outputs. Add custom task folders in Scope.",
        ),
        ScanCategory::Projects => lang.t(
            "根据项目清单识别可重建的依赖和编译输出。",
            "Automatically detects rebuildable dependencies and build outputs from project manifests.",
        ),
        ScanCategory::Global => lang.t(
            "扫描本机开发工具存放下载包和构建缓存的位置。",
            "Inspects local directories where developer tools store packages and build caches.",
        ),
    };
    ui.scroll().fill().gap(16).children(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .px(24)
            .py(18)
            .gap(16)
            .bg(dark)
            .rounded(14)
            .children(|ui| {
                ui.column().w_fill().gap(7).children(|ui| {
                    ui.heading(&title).text_size(22).text_color(pal.hero_ink);
                    ui.text(hint).text_color(pal.hero_sub).text_size(13);
                });
                scan_art(ui, icon, tint, dark);
            });
        ui.text(lang.t("扫描来源", "Scan Sources"))
            .text_size(14)
            .font_semibold()
            .text_color(pal.ink);
        ui.column()
            .w_fill()
            .bg(pal.surface)
            .rounded(12)
            .border(1, pal.line)
            .children(|ui| {
                let rules = match category {
                    ScanCategory::Ai => [
                        (
                            Icon::Terminal,
                            lang.t("Agent 任务输出", "Agent Task Outputs"),
                            lang.t(
                                "Codex 验证脚本、Claude 后台任务和 Gemini 工具输出。",
                                "Codex verification scripts, Claude background tasks, and Gemini tool outputs.",
                            ),
                        ),
                        (
                            Icon::Clock,
                            lang.t("系统临时文件", "System Temp Files"),
                            lang.t(
                                "按工具名称和用途识别，保留最近 24 小时修改的文件。",
                                "Matched by tool signature while preserving files modified in the last 24 hours.",
                            ),
                        ),
                        (
                            Icon::FolderPlus,
                            lang.t("指定临时文件夹", "Custom Temp Folder"),
                            lang.t(
                                "可选择系统临时目录，或选择任务子目录来识别自定义名称的输出。",
                                "Pick a system temp folder or dedicated task directory for custom outputs.",
                            ),
                        ),
                    ],
                    ScanCategory::Projects => [
                        (
                            Icon::Folders,
                            lang.t("项目清单", "Project Manifests"),
                            lang.t(
                                "识别 Cargo、Gradle、Node、Python 等项目。",
                                "Recognizes Cargo, Gradle, KMP, Node, Swift, and Python projects.",
                            ),
                        ),
                        (
                            Icon::Package,
                            lang.t("依赖与构建目录", "Dependencies & Build Outputs"),
                            lang.t(
                                "按项目类型查找可重新生成的依赖、编译输出与缓存。",
                                "Locates rebuildable dependencies, compiled artifacts, and local caches.",
                            ),
                        ),
                        (
                            Icon::ShieldCheck,
                            lang.t("源码保护", "Source Protection"),
                            lang.t(
                                "含版本库的目录、符号链接目标不会作为整体清理。",
                                "Directories containing VCS metadata or symlink targets are never swept wholesale.",
                            ),
                        ),
                    ],
                    ScanCategory::Global => [
                        (
                            Icon::Database,
                            lang.t("依赖下载", "Package Downloads"),
                            lang.t(
                                "Gradle、Cargo、npm、CocoaPods 等工具的共享缓存。",
                                "Shared package caches for Gradle, Cargo, npm, CocoaPods, and more.",
                            ),
                        ),
                        (
                            Icon::Layers,
                            lang.t("编译缓存", "Build Caches"),
                            lang.t(
                                "检查 Xcode DerivedData 和 Kotlin/Native 等构建缓存。",
                                "Checks Xcode DerivedData, Kotlin/Native toolchains, and local build caches.",
                            ),
                        ),
                        (
                            Icon::ShieldCheck,
                            lang.t("当前用户范围", "User-Scoped"),
                            lang.t(
                                "扫描已知工具缓存位置，清理前可以逐项复核。",
                                "Scans known user cache locations with full per-item review before cleaning.",
                            ),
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
                        .py(13)
                        .gap(12)
                        .children(|ui| {
                            tile(ui, icon, accent, tint, 36);
                            ui.column().w_fill().gap(2).children(|ui| {
                                ui.text(name).font_medium().text_color(pal.ink);
                                ui.text(hint).text_sm().text_color(pal.muted);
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
