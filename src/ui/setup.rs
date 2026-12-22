use super::*;
use cpui::{Align, CursorIcon, FileDialog, IconName as Icon, Ui};

struct CategoryOverview {
    category: ScanCategory,
    count: usize,
    bytes: u64,
    selected_count: usize,
    selected_bytes: u64,
    review_count: usize,
    review_bytes: u64,
    readonly_count: usize,
    readonly_bytes: u64,
}

impl SweeperApp {
    pub(super) fn setup(&mut self, ui: &mut Ui<'_>) {
        if self.snapshot.is_some() {
            self.setup_dashboard(ui);
        } else {
            self.setup_initial(ui);
        }
    }

    fn setup_dashboard(&mut self, ui: &mut Ui<'_>) {
        let pal = self.palette();
        let lang = self.prefs.lang;
        let compact = ui.available_width() < 760.;
        let padding = if compact { 20 } else { 28 };
        let all_failed = self.all_selected_failed();

        let (
            cleanable_bytes,
            total_items,
            scan_duration,
            cards,
            selected_count,
            selected_bytes,
            review_count,
            review_bytes,
            readonly_count,
            readonly_bytes,
            has_custom_selection,
        ) = {
            let Some(snap) = self.snapshot.as_ref() else {
                return;
            };
            let mut cards = Vec::with_capacity(3);
            let mut sel_count = 0usize;
            let mut sel_bytes = 0u64;
            let mut rev_count = 0usize;
            let mut rev_bytes = 0u64;
            let (ro_count, ro_bytes) = snap.inspect_only_global_stats();
            for category in ScanCategory::ALL {
                let (mut count, mut bytes, mut c_sel, mut b_sel) = (0usize, 0u64, 0usize, 0u64);
                for (path, stamp) in snap.entries_in(category) {
                    let sz = stamp.size_bytes();
                    count += 1;
                    bytes = bytes.saturating_add(sz);
                    if self.checked_paths.contains(path) {
                        c_sel += 1;
                        b_sel = b_sel.saturating_add(sz);
                    }
                }
                let (rc, rb) = snap.manual_review_stats(category);
                sel_count += c_sel;
                sel_bytes = sel_bytes.saturating_add(b_sel);
                rev_count += rc;
                rev_bytes = rev_bytes.saturating_add(rb);
                cards.push(CategoryOverview {
                    category,
                    count,
                    bytes,
                    selected_count: c_sel,
                    selected_bytes: b_sel,
                    review_count: rc,
                    review_bytes: rb,
                    readonly_count: if category == ScanCategory::Global {
                        ro_count
                    } else {
                        0
                    },
                    readonly_bytes: if category == ScanCategory::Global {
                        ro_bytes
                    } else {
                        0
                    },
                });
            }
            let total_items: usize = cards.iter().map(|c| c.count).sum();
            let custom_sel = !self.failed.is_empty()
                || (!self.checked_paths.is_empty()
                    && self.checked_paths != snap.safe_default_paths());
            (
                snap.cleanable_total_bytes(),
                total_items,
                snap.scan_duration,
                cards,
                sel_count,
                sel_bytes,
                rev_count,
                rev_bytes,
                ro_count,
                ro_bytes,
                custom_sel,
            )
        };

        let mut rescan = false;
        let mut confirm_rescan = false;
        let mut open_trash = false;
        let mut target_tab: Option<Tab> = None;

        ui.scroll().fill().p(padding).items_center().children(|ui| {
            ui.column().w_fill().max_w(1040).gap(18).children(|ui| {
                self.guard_anomaly_banner(ui, pal, lang);
                // Hero overview card
                ui.row()
                    .w_fill()
                    .items_center()
                    .px(if compact { 20 } else { 26 })
                    .py(20)
                    .gap(16)
                    .rounded(14)
                    .bg(pal.hero_bg)
                    .children(|ui| {
                        ui.column().w_fill().gap(6).children(|ui| {
                            let eyebrow = if lang.is_en() {
                                format!(
                                    "One-click scan complete · Took {}",
                                    lang.duration_short(scan_duration)
                                )
                            } else {
                                format!(
                                    "一键全盘扫描完成 · 耗时 {}",
                                    lang.duration_short(scan_duration)
                                )
                            };
                            ui.text(eyebrow)
                                .text_size(12)
                                .font_semibold()
                                .text_color(pal.mint);

                            let headline = if total_items == 0 {
                                if readonly_count > 0 {
                                    lang.t("无可清理项", "No Cleanable Items").to_owned()
                                } else {
                                    lang.t("磁盘状态良好", "All Clean").to_owned()
                                }
                            } else {
                                format_bytes(cleanable_bytes)
                            };
                            ui.heading(headline)
                                .font_bold()
                                .text_size(if compact { 30 } else { 36 })
                                .text_color(pal.hero_ink);

                            let mut summary = if total_items == 0 {
                                if readonly_count > 0 {
                                    if lang.is_en() {
                                        format!(
                                            "No cleanable caches found · {} read-only dev caches ({}) detected for inspection.",
                                            readonly_count,
                                            format_bytes(readonly_bytes),
                                        )
                                    } else {
                                        format!(
                                            "未发现可清理缓存 · 另有 {readonly_count} 项仅供查看的开发缓存（{}）。",
                                            format_bytes(readonly_bytes),
                                        )
                                    }
                                } else {
                                    lang.t(
                                        "未发现可清理的构建产物、开发缓存或 AI 临时文件。",
                                        "No reclaimable build artifacts, dev caches, or AI temp files found.",
                                    )
                                    .to_owned()
                                }
                            } else if selected_count > 0 && review_count > 0 {
                                if lang.is_en() {
                                    format!(
                                        "{} safe items pre-selected ({}) · {} manual-review items ({}) unchecked",
                                        selected_count,
                                        format_bytes(selected_bytes),
                                        review_count,
                                        format_bytes(review_bytes),
                                    )
                                } else {
                                    format!(
                                        "已智能勾选 {selected_count} 项安全项（{}）· 另有 {review_count} 项高风险或近期项（{}）留待手动确认",
                                        format_bytes(selected_bytes),
                                        format_bytes(review_bytes),
                                    )
                                }
                            } else if selected_count > 0 {
                                if lang.is_en() {
                                    format!(
                                        "{} safe items pre-selected ({}) · Restorable from Trash",
                                        selected_count,
                                        format_bytes(selected_bytes),
                                    )
                                } else {
                                    format!(
                                        "已智能勾选 {selected_count} 项安全项（{}）· 移入回收站后仍可恢复",
                                        format_bytes(selected_bytes),
                                    )
                                }
                            } else if review_count > 0 {
                                if lang.is_en() {
                                    format!(
                                        "{} items ({}) require manual review before cleaning.",
                                        review_count,
                                        format_bytes(review_bytes),
                                    )
                                } else {
                                    format!(
                                        "发现 {review_count} 项高风险或近期项（{}），请点击下方分类自行勾选。",
                                        format_bytes(review_bytes),
                                    )
                                }
                            } else if lang.is_en() {
                                format!(
                                    "{} found across all categories. Select items below to clean.",
                                    lang.count_items(total_items)
                                )
                            } else {
                                format!("共发现 {total_items} 项可清理内容，可点击下方分类勾选。")
                            };
                            if total_items > 0 && readonly_count > 0 {
                                if lang.is_en() {
                                    summary.push_str(&format!(
                                        " · {} inspect-only ({})",
                                        readonly_count,
                                        format_bytes(readonly_bytes)
                                    ));
                                } else {
                                    summary.push_str(&format!(
                                        " · 另有 {readonly_count} 项仅查看（{}）",
                                        format_bytes(readonly_bytes)
                                    ));
                                }
                            }
                            ui.text(summary)
                                .text_size(13)
                                .text_color(pal.hero_sub);

                            ui.row().pt(8).gap(10).children(|ui| {
                                if all_failed {
                                    if ui
                                        .button(lang.t("前往清单重试", "Review & Retry"))
                                        .primary()
                                        .icon_end(Icon::ArrowRight)
                                        .clicked()
                                    {
                                        target_tab = Some(Tab::Queue);
                                    }
                                } else {
                                    let clean_label = if selected_count > 0 {
                                        if lang.is_en() {
                                            format!(
                                                "One-Click Clean ({})",
                                                format_bytes(selected_bytes)
                                            )
                                        } else {
                                            format!("一键清理 ({})", format_bytes(selected_bytes))
                                        }
                                    } else {
                                        lang.t("一键清理", "One-Click Clean").to_owned()
                                    };
                                    if ui
                                        .button(clean_label)
                                        .primary()
                                        .icon(Icon::Trash)
                                        .disabled(selected_count == 0)
                                        .clicked()
                                    {
                                        open_trash = true;
                                    }
                                }
                                if ui
                                    .button(lang.t("重新扫描", "Rescan"))
                                    .icon(Icon::Refresh)
                                    .clicked()
                                {
                                    if has_custom_selection {
                                        confirm_rescan = true;
                                    } else {
                                        rescan = true;
                                    }
                                }
                            });
                        });
                        if !compact {
                            storage_illustration(ui, pal);
                        }
                    });

                // 3-Column Category Overview Grid
                ui.column().w_fill().gap(10).children(|ui| {
                    ui.row().w_fill().items_center().children(|ui| {
                        ui.heading(lang.t("分类概览", "Categories"))
                            .text_size(16)
                            .text_color(pal.ink);
                        ui.spacer();
                        ui.text(lang.t(
                            "点击卡片查看明细或勾选高风险项",
                            "Click a card to inspect details or select manual-review items",
                        ))
                        .text_size(12)
                        .text_color(pal.muted);
                    });

                    if compact {
                        ui.column().w_fill().gap(10).children(|ui| {
                            for card in &cards {
                                if category_card(ui, pal, lang, card, true) {
                                    target_tab = Some(Tab::from(card.category));
                                }
                            }
                        });
                    } else {
                        ui.row().w_fill().items_stretch().gap(12).children(|ui| {
                            for card in &cards {
                                if category_card(ui, pal, lang, card, false) {
                                    target_tab = Some(Tab::from(card.category));
                                }
                            }
                        });
                    }
                });

                if self.active_guard_strip(ui, pal, lang) {
                    target_tab = Some(Tab::Guard);
                }

                // Compact Workspace Bar
                self.workspace_bar(ui, pal, lang, &mut rescan);
            });
        });

        // Bottom Sticky Action Bar
        ui.separator();
        ui.row()
            .w_fill()
            .items_center()
            .bg(pal.surface)
            .px(padding)
            .py(12)
            .gap(10)
            .children(|ui| {
                ui.icon(Icon::ShieldCheck).text_color(pal.accent).size(17);
                let footer_text = if all_failed {
                    lang.t(
                        "所选项目上一次移入回收站失败，请前往清单核对或重试。",
                        "Previous Trash attempt failed for selected items. Review or retry in Queue.",
                    )
                    .to_owned()
                } else if selected_count > 0 {
                    if lang.is_en() {
                        format!(
                            "{} selected · {} (safe items pre-selected, restorable from Trash)",
                            lang.count_items(selected_count),
                            format_bytes(selected_bytes),
                        )
                    } else {
                        format!(
                            "已选 {selected_count} 项 · {}（默认仅勾选安全项，移入回收站可恢复）",
                            format_bytes(selected_bytes),
                        )
                    }
                } else {
                    lang.t(
                        "高风险项默认不勾选，可进入各分类自主选择。",
                        "High-risk items stay unchecked by default; review each category to select.",
                    )
                    .to_owned()
                };
                ui.column().w_fill().children(|ui| {
                    ui.text(footer_text)
                        .text_color(pal.muted)
                        .text_size(13)
                        .truncate();
                });
                if ui
                    .button(if all_failed {
                        lang.t("前往清单重试", "Review & Retry")
                    } else {
                        lang.t("查看清单", "Review Queue")
                    })
                    .outline()
                    .icon_end(Icon::ArrowRight)
                    .disabled(selected_count == 0)
                    .clicked()
                {
                    target_tab = Some(Tab::Queue);
                }
                if !all_failed
                    && ui
                        .button(lang.t("一键清理", "One-Click Clean"))
                        .primary()
                        .icon(Icon::Trash)
                        .disabled(selected_count == 0)
                        .clicked()
                {
                    open_trash = true;
                }
            });

        if let Some(tab) = target_tab {
            self.tab = tab;
        }
        if open_trash {
            ui.open_dialog("trash");
        }
        if confirm_rescan {
            ui.open_dialog("replace-selection");
        } else if rescan {
            self.start_scan(ui);
        }
    }

    fn setup_initial(&mut self, ui: &mut Ui<'_>) {
        let pal = self.palette();
        let lang = self.prefs.lang;
        let compact = ui.available_width() < 720.;
        let padding = if compact { 20 } else { 28 };
        let mut rescan = false;
        let mut target_tab: Option<Tab> = None;

        ui.scroll().fill().p(padding).items_center().children(|ui| {
            ui.column().w_fill().max_w(1040).gap(18).children(|ui| {
                self.guard_anomaly_banner(ui, pal, lang);
                ui.row()
                    .w_fill()
                    .items_center()
                    .px(if compact { 20 } else { 26 })
                    .py(20)
                    .gap(16)
                    .rounded(16)
                    .bg(pal.hero_bg)
                    .children(|ui| {
                        ui.column().w_fill().gap(6).children(|ui| {
                            ui.text(lang.t("开发与 AI 空间体检", "Dev & AI Storage Check"))
                                .text_size(12)
                                .font_semibold()
                                .text_color(pal.mint);
                            ui.heading(lang.t("一键全盘扫描", "One-Click Full Scan"))
                                .font_bold()
                                .text_size(if compact { 26 } else { 32 })
                                .text_color(pal.hero_ink);
                            ui.text(lang.t(
                                "一次扫描项目产物、工具链缓存与 AI 临时文件，自动区分安全项与高风险项。",
                                "Scan build artifacts, dev caches, and AI temp files in one pass with smart risk tiers.",
                            ))
                            .text_size(13)
                            .text_color(pal.hero_sub);
                            ui.row().pt(8).gap(8).children(|ui| {
                                if ui
                                    .button(lang.t("一键扫描", "Scan Now"))
                                    .primary()
                                    .icon(Icon::Refresh)
                                    .disabled(
                                        self.manual_path.is_some()
                                            || (self.root.is_none()
                                                && !self.options.include_ai
                                                && !self.options.include_global),
                                    )
                                    .clicked()
                                {
                                    rescan = true;
                                }
                            });
                        });
                        if !compact {
                            storage_illustration(ui, pal);
                        }
                    });

                if self.active_guard_strip(ui, pal, lang) {
                    target_tab = Some(Tab::Guard);
                }

                self.workspace_bar(ui, pal, lang, &mut rescan);

                ui.column().w_fill().gap(10).children(|ui| {
                    ui.heading(lang.t("扫描范围", "Scan Scope"))
                        .text_size(17)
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
                                    "项目文件夹中的依赖与构建输出（闲置 14 天以上默认勾选）",
                                    "Dependencies and build outputs (idle 14+ days pre-selected)",
                                ),
                                |ui, _| {
                                    let label = if self.root.is_some() {
                                        lang.t("已启用", "Enabled")
                                    } else {
                                        lang.t("未选择目录", "No folder")
                                    };
                                    ui.text(label).text_sm().text_color(pal.muted);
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
                                    ui.switch(&mut self.options.include_global, "")
                                        .aria_label(title);
                                },
                            );
                            ui.separator();
                            scope_row(
                                ui,
                                pal,
                                lang,
                                ScanCategory::Ai,
                                lang.t(
                                    "本机 AI 缓存、Codex /tmp 临时目录与 Gemini 任务备份",
                                    "Local AI caches, Codex /tmp project dirs, and Gemini task backups",
                                ),
                                |ui, title| {
                                    ui.switch(&mut self.options.include_ai, "")
                                        .aria_label(title);
                                },
                            );
                        });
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
                        "扫描完成后自动勾选安全项，高风险项留待您手动确认。",
                        "Safe items are pre-selected after scan; high-risk items require manual confirmation.",
                    ))
                    .text_color(pal.muted)
                    .text_size(13);
                });
                if ui
                    .button(lang.t("开始扫描", "Start Scan"))
                    .icon_end(Icon::ArrowRight)
                    .primary()
                    .disabled(
                        self.manual_path.is_some()
                            || (self.root.is_none()
                                && !self.options.include_ai
                                && !self.options.include_global),
                    )
                    .clicked()
                {
                    rescan = true;
                }
            });

        if let Some(tab) = target_tab {
            self.tab = tab;
        }
        if rescan {
            self.start_scan(ui);
        }
    }

    fn workspace_bar(&mut self, ui: &mut Ui<'_>, pal: Palette, lang: Lang, rescan: &mut bool) {
        ui.column().w_fill().gap(8).children(|ui| {
            ui.row()
                .w_fill()
                .px(16)
                .py(12)
                .gap(12)
                .items_center()
                .rounded(12)
                .bg(pal.surface)
                .border(1, pal.line)
                .children(|ui| {
                    tile(ui, Icon::Folder, pal.accent, pal.accent_tint, 34);
                    ui.column().w_fill().gap(2).children(|ui| {
                        ui.text(lang.t("项目工作区", "Project Workspace"))
                            .text_size(13)
                            .font_semibold()
                            .text_color(pal.ink);
                        let hint = self
                            .root
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| {
                                lang.t(
                                    "未指定项目文件夹（当前仅扫描开发缓存与 AI 缓存，可拖入文件夹）",
                                    "No workspace folder set (scanning dev & AI caches only; drop a folder here)",
                                )
                                .into()
                            });
                        ui.text(&hint)
                            .text_size(12)
                            .text_color(pal.muted)
                            .truncate()
                            .tooltip(&hint);
                    });
                    let btn_label = if self.root.is_some() {
                        lang.t("更换文件夹", "Change Folder")
                    } else {
                        lang.t("选择文件夹", "Choose Folder")
                    };
                    if ui
                        .button(btn_label)
                        .small()
                        .outline()
                        .icon(Icon::FolderOpen)
                        .clicked()
                    {
                        let mut dialog = FileDialog::open_folder().title(
                            lang.t("选择项目扫描文件夹", "Choose Project Workspace Folder"),
                        );
                        if let Some(p) = &self.root {
                            dialog = dialog.directory(p);
                        }
                        ui.show_file_dialog("root-folder", dialog);
                    }
                    if ui
                        .button(lang.t("添加目录", "Add Folder"))
                        .small()
                        .outline()
                        .icon(Icon::Plus)
                        .tooltip(lang.t(
                            "添加额外项目工作区以扩大活跃依赖保护范围",
                            "Add extra workspace folders for broader dependency protection",
                        ))
                        .clicked()
                    {
                        let mut dialog = FileDialog::open_folder().title(
                            lang.t("添加额外项目工作区", "Add Extra Workspace Folder"),
                        );
                        if let Some(p) = &self.root {
                            dialog = dialog.directory(p);
                        }
                        ui.show_file_dialog("add-extra-workspace", dialog);
                    }
                    if ui
                        .button(lang.t("输入路径", "Enter Path"))
                        .small()
                        .ghost()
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

            if !self.prefs.extra_workspaces.is_empty() {
                let mut remove_idx = None;
                ui.row().w_fill().gap(6).items_center().children(|ui| {
                    ui.text(lang.t("附加工作区：", "Extra workspaces:"))
                        .text_size(11.5)
                        .text_color(pal.muted);
                    for (idx, extra) in self.prefs.extra_workspaces.iter().enumerate() {
                        let label = prefs::prettify_home_path(extra);
                        ui.row()
                            .px(8)
                            .py(3)
                            .gap(4)
                            .items_center()
                            .rounded(999)
                            .bg(pal.surface)
                            .border(1, pal.line)
                            .children(|ui| {
                                ui.text(&label)
                                    .mono()
                                    .text_size(11.5)
                                    .text_color(pal.ink)
                                    .tooltip(extra.display());
                                if ui
                                    .button(lang.t("移除", "Remove"))
                                    .small()
                                    .ghost()
                                    .icon(Icon::Close)
                                    .icon_only()
                                    .clicked()
                                {
                                    remove_idx = Some(idx);
                                }
                            });
                    }
                });
                if let Some(idx) = remove_idx {
                    self.prefs.extra_workspaces.remove(idx);
                    self.save_preferences();
                    *rescan = true;
                }
            }

            if let Some(input) = &mut self.manual_path {
                let mut use_path = None;
                let mut cancel = false;
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    ui.text_input(input)
                        .autofocus()
                        .placeholder(lang.t("文件夹路径", "Folder path"))
                        .aria_label(lang.t("扫描路径", "Scan path"));
                    if ui.button(lang.t("使用路径", "Use Path")).small().clicked() {
                        use_path = Some(PathBuf::from(&*input));
                    }
                    cancel = ui.button(lang.t("取消", "Cancel")).small().ghost().clicked();
                });
                if cancel {
                    self.manual_path = None;
                }
                if let Some(p) = use_path
                    && self.set_root(p)
                {
                    *rescan = true;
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
                lang.t("正在一键全盘扫描", "Scanning All Categories")
                    .to_owned()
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

fn category_card(
    ui: &mut Ui<'_>,
    pal: Palette,
    lang: Lang,
    card: &CategoryOverview,
    compact: bool,
) -> bool {
    let (icon, title, accent, tint) = category::info(card.category, lang, pal);
    let (primary_line, primary_color) = if card.count == 0 {
        (lang.t("未发现可清理项", "Nothing to clean").to_owned(), pal.muted)
    } else if card.selected_count > 0 {
        let text = if lang.is_en() {
            format!("{} selected · {}", card.selected_count, format_bytes(card.selected_bytes))
        } else {
            format!("已选 {} 项 · {}", card.selected_count, format_bytes(card.selected_bytes))
        };
        (text, pal.accent)
    } else {
        (lang.t("未勾选条目", "None selected").to_owned(), pal.muted)
    };

    let (secondary_line, secondary_color) = if card.review_count > 0 {
        let text = if lang.is_en() {
            format!("{} manual review · {}", card.review_count, format_bytes(card.review_bytes))
        } else {
            format!("{} 项需手动确认 · {}", card.review_count, format_bytes(card.review_bytes))
        };
        (text, pal.ochre)
    } else if card.readonly_count > 0 {
        let text = if lang.is_en() {
            format!("{} protected · {}", card.readonly_count, format_bytes(card.readonly_bytes))
        } else {
            format!("{} 项受保护仅查看 · {}", card.readonly_count, format_bytes(card.readonly_bytes))
        };
        (text, pal.muted)
    } else if card.count == 0 {
        (lang.t("状态良好 · 点击查看详情", "All clean · Click to inspect").to_owned(), pal.muted)
    } else {
        (lang.t("点击进入核对明细", "Click to review items").to_owned(), pal.muted)
    };

    let mut container = ui
        .column()
        .w_fill()
        .p(16)
        .gap(10)
        .rounded(12)
        .bg(pal.surface)
        .border(1, pal.line)
        .hover(|s| s.border(1, accent));
    container = if compact { container.min_h(144) } else { container.h(156) };

    let (_, response) = container.children_with_response(|ui| {
        ui.row().w_fill().items_center().gap(10).children(|ui| {
            tile(ui, icon, accent, tint, 36);
            ui.column().w_fill().gap(2).children(|ui| {
                ui.text(title)
                    .text_size(15)
                    .font_semibold()
                    .text_color(pal.ink)
                    .truncate();
                ui.text(lang.count_items(card.count))
                    .text_size(12)
                    .text_color(pal.muted);
            });
            ui.icon(Icon::ChevronRight).size(15).text_color(pal.muted);
        });

        ui.text(format_bytes(card.bytes))
            .text_size(24)
            .font_bold()
            .text_color(if card.bytes > 0 { accent } else { pal.muted });

        ui.spacer();

        ui.column().w_fill().gap(3).children(|ui| {
            ui.text(primary_line)
                .text_size(12)
                .text_color(primary_color)
                .truncate();
            ui.text(secondary_line)
                .text_size(12)
                .text_color(secondary_color)
                .truncate();
        });
    });

    if response.hovered() {
        ui.set_cursor(CursorIcon::Pointer);
    }
    response.clicked()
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
