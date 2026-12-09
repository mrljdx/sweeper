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
            lang.t("AI 工具缓存", "AI Caches"),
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

#[derive(Default)]
pub(super) struct ScopeForm {
    workspace: Option<PathBuf>,
    entry: Option<String>,
    error: Option<String>,
}

impl ScopeForm {
    fn set_path(&mut self, path: &Path, lang: Lang) {
        if !path.is_dir() {
            self.entry = Some(path.display().to_string());
            self.error = Some(
                lang.t(
                    "请选择可访问的项目文件夹。",
                    "Choose an accessible project folder.",
                )
                .into(),
            );
            return;
        }
        self.workspace = Some(path.to_owned());
        self.entry = None;
        self.error = None;
    }
}

impl SweeperApp {
    fn project_root(&self) -> Option<&Path> {
        self.snapshot
            .as_ref()
            .and_then(|s| s.metrics(ScanCategory::Projects))
            .and_then(|m| m.workspace.as_deref())
            .or(self.root.as_deref())
    }

    fn edit_project_scope(&mut self, ui: &mut Ui<'_>) {
        self.scope_form = Some(ScopeForm {
            workspace: self.project_root().map(Path::to_owned),
            ..Default::default()
        });
        ui.open_dialog("category-scope");
    }

    pub(super) fn discover_visible_source(&mut self, ui: &mut Ui<'_>) {
        let Some(category @ (ScanCategory::Global | ScanCategory::Ai)) = self.tab.category() else {
            self.auto_scanned_page = None;
            return;
        };
        if self.auto_scanned_page == Some(category) {
            return;
        }
        self.auto_scanned_page = None;
        if self.worker.is_none() {
            self.auto_scanned_page = Some(category);
            if !self
                .snapshot
                .as_ref()
                .is_some_and(|s| s.has_category(category))
            {
                self.start_category(ui, category, None);
            }
        }
    }

    pub(super) fn start_category(
        &mut self,
        ui: &mut Ui<'_>,
        category: ScanCategory,
        workspace: Option<PathBuf>,
    ) {
        if self.worker.is_some() {
            return;
        }
        if category == ScanCategory::Projects && workspace.is_none() {
            self.edit_project_scope(ui);
            return;
        }
        self.progress = Arc::new(ScanProgress::default());
        let progress = self.progress.clone();
        self.run_worker(ui, Job::Category(category), move || {
            Finished::Category(
                category,
                scan_category(category, workspace.as_deref(), progress),
            )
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
        let count = if category == ScanCategory::Global {
            snap.global_caches.len()
        } else {
            updated.len()
        };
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
                "{count} 个条目 · {:.1} 秒 · 跳过 {skipped} 处",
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
        match ui.file_dialog_outcome("category-project") {
            Some(FileDialogOutcome::Chosen([p])) => form.set_path(p, lang),
            Some(FileDialogOutcome::Unavailable) => form.entry = Some(String::new()),
            _ => {}
        }
        let mut apply = false;
        ui.dialog("category-scope")
            .title(lang.t("项目扫描位置", "Project scan location"))
            .children(|ui| {
                ui.column().w_fill().gap(12).children(|ui| {
                    let path = form
                        .workspace
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| {
                            lang.t(
                                "选择项目或包含多个项目的文件夹",
                                "Choose a project or workspace folder",
                            )
                            .into()
                        });
                    ui.row()
                        .w_fill()
                        .p(10)
                        .gap(8)
                        .items_center()
                        .bg(pal.paper)
                        .rounded(8)
                        .children(|ui| {
                            ui.icon(Icon::Folder).size(16).text_color(pal.muted);
                            ui.text(&path).w_fill().truncate().tooltip(&path);
                            if ui
                                .button(lang.t("选择", "Choose"))
                                .small()
                                .outline()
                                .clicked()
                            {
                                let mut dialog = FileDialog::open_folder()
                                    .title(lang.t("项目文件夹", "Project folder"));
                                if let Some(p) = &form.workspace {
                                    dialog = dialog.directory(p);
                                }
                                ui.show_file_dialog("category-project", dialog);
                            }
                            if ui
                                .button(lang.t("输入路径", "Enter path"))
                                .small()
                                .ghost()
                                .icon(Icon::Keyboard)
                                .icon_only()
                                .tooltip(lang.t("手动输入项目路径", "Enter project path"))
                                .clicked()
                            {
                                form.entry = Some(
                                    form.workspace
                                        .as_ref()
                                        .map(|p| p.display().to_string())
                                        .unwrap_or_default(),
                                );
                                form.error = None;
                            }
                        });
                    if let Some(input) = &mut form.entry {
                        let mut use_path = false;
                        let mut cancel = false;
                        ui.row().w_fill().gap(6).children(|ui| {
                            ui.text_input(input)
                                .placeholder(lang.t("项目文件夹路径", "Project folder path"))
                                .autofocus();
                            use_path = ui.button(lang.t("使用路径", "Use path")).small().clicked();
                            cancel = ui
                                .button(lang.t("取消输入", "Cancel entry"))
                                .small()
                                .ghost()
                                .clicked();
                        });
                        if use_path {
                            let path = PathBuf::from(input.as_str());
                            form.set_path(&path, lang);
                        }
                        if cancel {
                            form.entry = None;
                            form.error = None;
                        }
                    }
                    if let Some(message) = &form.error {
                        ui.text(message).text_sm().text_color(pal.ochre);
                    }
                    ui.separator();
                    ui.row().w_fill().justify_end().gap(8).children(|ui| {
                        if ui.button(lang.t("取消", "Cancel")).outline().clicked() {
                            ui.close_dialog("category-scope");
                        }
                        apply = ui
                            .button(lang.t("应用并扫描", "Apply & Scan"))
                            .primary()
                            .disabled(form.entry.is_some() || form.workspace.is_none())
                            .clicked();
                    });
                });
            });
        if apply && let Some(form) = self.scope_form.take() {
            ui.close_dialog("category-scope");
            self.start_category(ui, ScanCategory::Projects, form.workspace);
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
        let active_tool = self.ai_view.tool().filter(|_| category == ScanCategory::Ai);
        let description = match category {
            ScanCategory::Ai => lang
                .t(
                    "自动识别本机工具与可清理的缓存、任务文件",
                    "Discover local AI tools, caches and task outputs",
                )
                .into(),
            ScanCategory::Global => match (&last, time) {
                (Some(finished), Some(elapsed)) => format!(
                    "{} {finished} · {} {}",
                    lang.t("上次扫描", "Last scan"),
                    lang.t("耗时", "Took"),
                    lang.duration_short(elapsed)
                ),
                _ => lang
                    .t(
                        "按语言查看工具链缓存、磁盘占用与文件明细",
                        "Browse toolchain caches, disk usage and files by language",
                    )
                    .into(),
            },
            ScanCategory::Projects => self
                .project_root()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| {
                    lang.t(
                        "选择项目或包含多个项目的文件夹",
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
                ScanCategory::Ai => match active_tool {
                    Some(tool) => s
                        .ai_temps
                        .iter()
                        .filter(|e| e.tool == tool)
                        .fold((0, 0u64), |(n, bytes), e| {
                            (n + 1, bytes.saturating_add(e.size_bytes))
                        }),
                    None => (s.ai_temps.len(), s.total_ai_bytes),
                },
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
                    if category == ScanCategory::Projects
                        && ui
                            .button(lang.t("调整范围", "Scope"))
                            .outline()
                            .icon(Icon::Settings)
                            .disabled(busy)
                            .clicked()
                    {
                        self.edit_project_scope(ui);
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
                        let workspace = (category == ScanCategory::Projects)
                            .then(|| self.project_root().map(Path::to_owned))
                            .flatten();
                        self.start_category(ui, category, workspace);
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

                if let Some(last) = &last
                    && category != ScanCategory::Global
                {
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
                                if active_tool.is_some() {
                                    lang.t("此工具占用", "Tool cache size")
                                } else {
                                    lang.t("候选占用", "Candidate size")
                                },
                                &format_bytes(size),
                                accent,
                            );
                            divider(ui, pal);
                            metric(
                                ui,
                                pal,
                                if active_tool.is_some() {
                                    lang.t("此工具条目", "Items for tool")
                                } else {
                                    lang.t("候选条目", "Items found")
                                },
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

                if !scanned
                    && busy
                    && !working
                    && matches!(category, ScanCategory::Ai | ScanCategory::Global)
                {
                    empty(
                        ui,
                        pal,
                        Icon::Clock,
                        lang.t("等待当前扫描完成", "Waiting for the current scan"),
                        lang.t(
                            "完成后会自动分析此分类。",
                            "This category will be analyzed next.",
                        ),
                    );
                } else if category == ScanCategory::Ai {
                    self.ai_browser(ui, scanned, working);
                } else if category == ScanCategory::Global && !scanned {
                    let title = if working {
                        lang.t("正在测量本机开发缓存", "Measuring development caches")
                    } else {
                        lang.t("检测开发语言缓存", "Discover development caches")
                    };
                    empty(
                        ui,
                        pal,
                        Icon::Database,
                        title,
                        lang.t(
                            "按语言识别缓存并统计目录占用和文件数。",
                            "Measuring disk usage and file counts for each language.",
                        ),
                    );
                } else if category == ScanCategory::Global || (scanned && count > 0) {
                    results::results(ui, self);
                } else {
                    project_empty(ui, pal, lang, scanned, working);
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

fn project_empty(ui: &mut Ui<'_>, pal: Palette, lang: Lang, scanned: bool, working: bool) {
    let title = if working {
        lang.t("正在检查项目产物", "Checking build artifacts")
    } else if scanned {
        lang.t("未发现可清理的项目产物", "No build artifacts found")
    } else {
        lang.t("查看项目构建产物", "Find project build artifacts")
    };
    ui.row()
        .w_fill()
        .items_center()
        .px(24)
        .py(18)
        .gap(12)
        .bg(pal.hero_bg)
        .rounded(12)
        .children(|ui| {
            ui.column().w_fill().gap(6).children(|ui| {
                ui.heading(title).text_size(22).text_color(pal.hero_ink);
                ui.text(lang.t(
                    "按项目清单识别可重新生成的依赖目录和编译输出。",
                    "Project manifests identify generated dependencies and build outputs.",
                ))
                .text_size(13)
                .text_color(pal.hero_sub);
            });
            scan_art(ui, Icon::Folders, pal.accent_tint, pal.hero_bg);
        });
}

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
