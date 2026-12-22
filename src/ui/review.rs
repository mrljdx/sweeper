use super::*;
use crate::model::{CleanupImpactKind, CleanupTier};
use cpui::CursorIcon;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum QueueFilter {
    #[default]
    All,
    Category(ScanCategory),
    Failed,
}

struct Selected<'a> {
    category: ScanCategory,
    name: &'a str,
    path: &'a Path,
    bytes: u64,
    files: u64,
    source: &'a str,
    tier: CleanupTier,
    impact_kind: CleanupImpactKind,
    evidence: String,
}

impl SweeperApp {
    pub(super) fn all_selected_failed(&self) -> bool {
        !self.checked_paths.is_empty()
            && self
                .checked_paths
                .iter()
                .all(|p| self.failed.contains_key(p))
    }

    fn selection(&self) -> Vec<Selected<'_>> {
        let lang = self.prefs.lang;
        let mut items = Vec::with_capacity(self.checked_paths.len());
        if let Some(s) = &self.snapshot {
            let idle_days = s.effective_project_idle_days();
            for p in &s.projects {
                let is_active = p.last_modified.is_none() || p.days_since_modified < idle_days;
                for a in &p.artifacts {
                    if self.checked_paths.contains(&a.path) {
                        let (tier, impact_kind, evidence) = if is_active {
                            (
                                CleanupTier::Tier2ActiveHotCache,
                                CleanupImpactKind::RebuildSlowdown,
                                if lang.is_en() {
                                    format!("Active project ({}d ago) · Slows next build", p.days_since_modified)
                                } else {
                                    format!("活跃工程（{} 天前）· 删后下次编译变慢", p.days_since_modified)
                                },
                            )
                        } else {
                            (
                                CleanupTier::Tier1SafeCold,
                                CleanupImpactKind::ZeroSideEffect,
                                if lang.is_en() {
                                    format!("Idle {}d · Zero side-effect", p.days_since_modified)
                                } else {
                                    format!("项目已闲置 {} 天 · 零副作用", p.days_since_modified)
                                },
                            )
                        };
                        items.push(Selected {
                            category: ScanCategory::Projects,
                            name: &a.relative_label,
                            path: &a.path,
                            bytes: a.size_bytes,
                            files: a.file_count,
                            source: &p.name,
                            tier,
                            impact_kind,
                            evidence,
                        });
                    }
                }
            }
            for a in &s.ai_temps {
                if self.checked_paths.contains(&a.path) {
                    let (tier, impact_kind, evidence) = if a.needs_manual_review {
                        (
                            CleanupTier::Tier3HighRisk,
                            CleanupImpactKind::ProtectedResource,
                            lang.t("手动确认项 · AI 任务备份或临时目录", "Manual review · AI task backup/temp").to_owned(),
                        )
                    } else {
                        (
                            CleanupTier::Tier1SafeCold,
                            CleanupImpactKind::ZeroSideEffect,
                            lang.t("零副作用 AI 临时缓存", "Zero side-effect AI temp cache").to_owned(),
                        )
                    };
                    items.push(Selected {
                        category: ScanCategory::Ai,
                        name: &a.name,
                        path: &a.path,
                        bytes: a.size_bytes,
                        files: a.file_count,
                        source: lang.ai_tool(a.tool),
                        tier,
                        impact_kind,
                        evidence,
                    });
                }
            }
            for g in &s.global_caches {
                if self.checked_paths.contains(&g.path) {
                    let rule = crate::scanner::global::rule_for(&g.name);
                    let title = rule
                        .map(|r| super::dev_cache::title(r, lang))
                        .unwrap_or(&g.name);
                    let split = rule.is_some_and(|r| r.split);
                    items.push(Selected {
                        category: ScanCategory::Global,
                        name: if split {
                            g.path.file_name().and_then(|s| s.to_str()).unwrap_or(title)
                        } else {
                            title
                        },
                        path: &g.path,
                        bytes: g.size_bytes,
                        files: g.file_count,
                        source: if split { title } else { &g.ecosystem },
                        tier: g.impact.tier,
                        impact_kind: g.impact.impact_kind,
                        evidence: g.impact.evidence(lang.is_en()).to_owned(),
                    });
                }
            }
        }
        items.sort_unstable_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(b.path)));
        items
    }

    pub(super) fn browse_view(&mut self, ui: &mut Ui<'_>) {
        self.last_source = Some(self.tab);
        self.category_body(ui);
        let pal = self.palette();
        let lang = self.prefs.lang;
        let items = self.selection();
        let bytes: u64 = items.iter().map(|i| i.bytes).sum();
        let count = items.len();
        let all_failed = self.all_selected_failed();
        let busy = self.worker.is_some();
        ui.separator();
        ui.row()
            .px(24)
            .py(12)
            .w_fill()
            .items_center()
            .bg(pal.surface)
            .gap(10)
            .children(|ui| {
                ui.icon(Icon::ClipboardCheck)
                    .size(18)
                    .text_color(pal.accent);
                let sel_text = if lang.is_en() {
                    format!("{} selected", lang.count_items(count))
                } else {
                    format!("已选 {count} 项")
                };
                ui.text(sel_text).font_semibold().text_color(pal.ink);
                ui.text(format_bytes(bytes)).text_color(pal.muted);
                ui.spacer();
                if ui
                    .button(if all_failed {
                        lang.t("前往清单重试", "Review and Retry")
                    } else {
                        lang.t("查看清单", "Review Queue")
                    })
                    .icon_end(Icon::ArrowRight)
                    .outline()
                    .disabled(count == 0 || busy)
                    .clicked()
                {
                    self.tab = Tab::Queue;
                }
                if count > 0
                    && !all_failed
                    && ui
                        .button(lang.t("移入回收站", "Move to Trash"))
                        .primary()
                        .icon(Icon::Trash)
                        .disabled(busy)
                        .clicked()
                {
                    ui.open_dialog("trash");
                }
            });
    }

    pub(super) fn queue(&mut self, ui: &mut Ui<'_>) {
        let pal = self.palette();
        let lang = self.prefs.lang;
        let compact = ui.available_width() < 740.;
        let mut query = std::mem::take(&mut self.queue_query);
        let mut active_filter = self.queue_filter;
        let all_failed = self.all_selected_failed();
        let all_items = self.selection();
        let total_bytes: u64 = all_items.iter().map(|i| i.bytes).sum();
        let total_files: u64 = all_items.iter().map(|i| i.files).sum();
        let total_count = all_items.len();

        let mut cat_stats = [(0usize, 0u64); 3];
        let mut failed_count = 0usize;
        let mut failed_bytes = 0u64;
        for item in &all_items {
            let slot = item.category as usize;
            cat_stats[slot].0 += 1;
            cat_stats[slot].1 = cat_stats[slot].1.saturating_add(item.bytes);
            if self.failed.contains_key(item.path) {
                failed_count += 1;
                failed_bytes = failed_bytes.saturating_add(item.bytes);
            }
        }
        if matches!(active_filter, QueueFilter::Failed) && failed_count == 0 {
            active_filter = QueueFilter::All;
        }
        if let QueueFilter::Category(cat) = active_filter
            && cat_stats[cat as usize].0 == 0
        {
            active_filter = QueueFilter::All;
        }

        let needle = query.trim().to_lowercase();
        let filtered_indices: Vec<usize> = all_items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                let matches_filter = match active_filter {
                    QueueFilter::All => true,
                    QueueFilter::Category(cat) => item.category == cat,
                    QueueFilter::Failed => self.failed.contains_key(item.path),
                };
                if !matches_filter {
                    return false;
                }
                needle.is_empty()
                    || item.name.to_lowercase().contains(&needle)
                    || item.source.to_lowercase().contains(&needle)
                    || item
                        .path
                        .to_string_lossy()
                        .to_lowercase()
                        .contains(&needle)
            })
            .map(|(idx, _)| idx)
            .collect();

        let non_cold_count = all_items
            .iter()
            .filter(|i| i.tier != CleanupTier::Tier1SafeCold)
            .count();
        let mut remove = None;
        let mut remove_filtered = false;
        let mut keep_cold_only = false;
        let mut detail = None;
        let mut clear = false;
        let mut browse = false;
        let mut next_filter = active_filter;
        let pad = if compact { 18 } else { 24 };

        ui.column().fill().p(pad).gap(14).children(|ui| {
            // Header row
            ui.row().w_fill().items_center().gap(10).children(|ui| {
                ui.column().w_fill().gap(2).children(|ui| {
                    ui.heading(Tab::Queue.label(lang))
                        .text_size(if compact { 22 } else { 25 })
                        .text_color(pal.ink);
                    if total_count > 0 {
                        let sub = if lang.is_en() {
                            format!(
                                "{} · {} · {} — Items moved to Trash remain restorable",
                                lang.count_items(total_count),
                                lang.count_files(total_files),
                                format_bytes(total_bytes)
                            )
                        } else {
                            format!(
                                "共 {total_count} 项 · {} · {} — 移入废纸篓后仍可恢复",
                                lang.count_files(total_files),
                                format_bytes(total_bytes)
                            )
                        };
                        ui.text(sub).text_sm().text_color(pal.muted);
                    }
                });
                if total_count > 0 {
                    clear = ui
                        .button(lang.t("清空清单", "Clear Queue"))
                        .small()
                        .ghost()
                        .clicked();
                }
            });

            if all_items.is_empty() {
                ui.column()
                    .fill()
                    .bg(pal.surface)
                    .border(1, pal.line)
                    .rounded(12)
                    .children(|ui| {
                        empty(
                            ui,
                            pal,
                            Icon::ClipboardCheck,
                            lang.t("清单为空", "Queue is Empty"),
                            lang.t(
                                "勾选扫描结果中的文件或目录，即可在这里按分类核对并统一清理。",
                                "Select files or folders from scan results to review and clean them here.",
                            ),
                        );
                    });
                if ui
                    .button(if self.snapshot.is_some() {
                        lang.t("浏览扫描结果", "Browse Results")
                    } else {
                        lang.t("前往扫描中心", "Go to Scan Center")
                    })
                    .outline()
                    .clicked()
                {
                    browse = true;
                }
                return;
            }

            // Category breakdown filter cards
            ui.row().w_fill().gap(10).children(|ui| {
                if queue_filter_pill(
                    ui,
                    pal,
                    Icon::Layers,
                    lang.t("全部已选", "All Selected"),
                    total_count,
                    total_bytes,
                    pal.accent,
                    pal.accent_tint,
                    active_filter == QueueFilter::All,
                ) {
                    next_filter = QueueFilter::All;
                }
                for category in ScanCategory::ALL {
                    let (c_count, c_bytes) = cat_stats[category as usize];
                    if c_count == 0 {
                        continue;
                    }
                    let (icon, label, accent, tint) = category::info(category, lang, pal);
                    if queue_filter_pill(
                        ui,
                        pal,
                        icon,
                        label,
                        c_count,
                        c_bytes,
                        accent,
                        tint,
                        active_filter == QueueFilter::Category(category),
                    ) {
                        next_filter = QueueFilter::Category(category);
                    }
                }
                if failed_count > 0
                    && queue_filter_pill(
                        ui,
                        pal,
                        Icon::Info,
                        lang.t("回收失败", "Trash Failed"),
                        failed_count,
                        failed_bytes,
                        pal.ochre,
                        pal.ochre_tint,
                        active_filter == QueueFilter::Failed,
                    )
                {
                    next_filter = QueueFilter::Failed;
                }
            });

            // Search & batch uncheck bar
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                let prompt = lang.t("筛选待清理路径或来源", "Filter paths or sources");
                ui.text_input(&mut query)
                    .icon(Icon::Search)
                    .clearable()
                    .placeholder(prompt)
                    .aria_label(prompt);
                if (active_filter != QueueFilter::All || !needle.is_empty())
                    && !filtered_indices.is_empty()
                    && ui
                        .button(if lang.is_en() {
                            format!("Remove {} shown", filtered_indices.len())
                        } else {
                            format!("移出当前 {} 项", filtered_indices.len())
                        })
                        .small()
                        .outline()
                        .clicked()
                {
                    remove_filtered = true;
                }
            });

            // Main list container
            ui.column()
                .fill()
                .bg(pal.surface)
                .border(1, pal.line)
                .rounded(12)
                .overflow_hidden()
                .children(|ui| {
                    if filtered_indices.is_empty() {
                        empty(
                            ui,
                            pal,
                            Icon::Search,
                            lang.t("没有匹配的待清理条目", "No Matching Queue Items"),
                            lang.t(
                                "尝试清除搜索词或切换上方分类筛选。",
                                "Try clearing the search query or switching the category filter.",
                            ),
                        );
                        return;
                    }
                    ui.list(filtered_indices.len())
                        .row_height(74)
                        .fill()
                        .show(|ui, row| {
                            let i = &all_items[filtered_indices[row]];
                            let reason = self.failed.get(i.path).map(|f| f.reason.as_str());
                            let (cat_icon, _, cat_color, cat_tint) =
                                category::info(i.category, lang, pal);
                            ui.key(i.path, |ui| {
                                ui.column().w_fill().gap(0).children(|ui| {
                                    ui.row()
                                        .h(72)
                                        .w_fill()
                                        .px(14)
                                        .gap(10)
                                        .items_center()
                                        .children(|ui| {
                                            let mut selected = true;
                                            if ui
                                                .checkbox(&mut selected, "")
                                                .aria_label(i.name)
                                                .changed()
                                            {
                                                remove = Some(i.path.to_path_buf());
                                            }
                                            tile(ui, cat_icon, cat_color, cat_tint, 32);
                                            ui.column().w_fill().gap(2).children(|ui| {
                                                ui.row().w_fill().items_center().gap(8).children(
                                                    |ui| {
                                                        ui.text(format!(
                                                            "{}  /  {}",
                                                            i.source, i.name
                                                        ))
                                                        .font_semibold()
                                                        .text_color(pal.ink)
                                                        .truncate();
                                                        let (badge_label, badge_fg, badge_bg) = match i.tier {
                                                            CleanupTier::Tier1SafeCold => (
                                                                lang.t("零副作用", "Zero cost"),
                                                                pal.accent,
                                                                pal.accent_tint,
                                                            ),
                                                            CleanupTier::Tier2ActiveHotCache => match i.impact_kind {
                                                                CleanupImpactKind::NetworkRedownload => (
                                                                    lang.t("需重下", "Re-download"),
                                                                    pal.blue,
                                                                    pal.blue_tint,
                                                                ),
                                                                _ => (
                                                                    lang.t("重编变慢", "Slower rebuild"),
                                                                    pal.ochre,
                                                                    pal.ochre_tint,
                                                                ),
                                                            },
                                                            CleanupTier::Tier3HighRisk | CleanupTier::Tier0Protected => (
                                                                lang.t("手动确认", "Manual review"),
                                                                pal.ochre,
                                                                pal.ochre_tint,
                                                            ),
                                                        };
                                                        ui.row()
                                                            .px(6)
                                                            .py(1)
                                                            .rounded(999)
                                                            .bg(badge_bg)
                                                            .children(|ui| {
                                                                ui.text(badge_label)
                                                                    .text_size(10.5)
                                                                    .font_medium()
                                                                    .text_color(badge_fg);
                                                            });
                                                    },
                                                );
                                                let sub_line = if !i.evidence.is_empty() {
                                                    format!("{} · {}", i.evidence, i.path.display())
                                                } else {
                                                    i.path.display().to_string()
                                                };
                                                ui.text(&sub_line)
                                                    .text_size(11.5)
                                                    .text_color(pal.muted)
                                                    .truncate()
                                                    .tooltip(&sub_line);
                                                if let Some(msg) = reason {
                                                    let prefix =
                                                        lang.t("回收失败", "Trash failed");
                                                    ui.text(format!("{prefix} · {msg}"))
                                                        .text_size(11.5)
                                                        .text_color(pal.ochre)
                                                        .truncate()
                                                        .tooltip(msg);
                                                }
                                            });
                                            ui.column().items_end().gap(2).children(|ui| {
                                                ui.text(format_bytes(i.bytes))
                                                    .font_semibold()
                                                    .text_color(pal.ink);
                                                ui.text(lang.count_files(i.files))
                                                    .text_size(11.5)
                                                    .text_color(pal.muted);
                                            });
                                            if ui
                                                .button(lang.t("复制路径", "Copy Path"))
                                                .icon(Icon::Copy)
                                                .icon_only()
                                                .ghost()
                                                .small()
                                                .tooltip(lang.t("复制完整路径", "Copy full path"))
                                                .clicked()
                                            {
                                                ui.copy_text(i.path.to_string_lossy().as_ref());
                                            }
                                            if ui
                                                .button(lang.t("查看完整路径", "Full Path"))
                                                .icon(Icon::Info)
                                                .icon_only()
                                                .ghost()
                                                .small()
                                                .tooltip(lang.t(
                                                    "查看完整路径",
                                                    "Inspect full path",
                                                ))
                                                .clicked()
                                            {
                                                let mut details = i.path.display().to_string();
                                                if let Some(msg) = reason {
                                                    details.push_str(&format!("\n\n{msg}"));
                                                }
                                                detail = Some((i.name.to_owned(), details));
                                            }
                                        });
                                    ui.separator();
                                });
                            });
                        });
                });
        });
        if total_count > 0 {
            ui.separator();
            ui.row()
                .w_fill()
                .px(pad)
                .py(12)
                .bg(pal.surface)
                .gap(10)
                .items_center()
                .children(|ui| {
                    let has_hot_or_risk = !all_failed && non_cold_count > 0;
                    ui.icon(if all_failed || has_hot_or_risk {
                        Icon::Info
                    } else {
                        Icon::ShieldCheck
                    })
                    .size(17)
                    .text_color(if all_failed || has_hot_or_risk {
                        pal.ochre
                    } else {
                        pal.accent
                    });
                    let bar_msg = if all_failed {
                        lang.t(
                            "所选项目上一次回收失败，可重试或确认永久删除",
                            "Previous Trash attempt failed. Retry or confirm permanent deletion.",
                        )
                        .to_owned()
                    } else if has_hot_or_risk {
                        if lang.is_en() {
                            format!(
                                "Contains {non_cold_count} active hot caches or manual-review items (may slow rebuilds or require re-download)"
                            )
                        } else {
                            format!(
                                "注意：包含 {non_cold_count} 项活跃热缓存或手动确认项，清理可能导致重下依赖或编译变慢"
                            )
                        }
                    } else {
                        lang.t(
                            "当前全部为零副作用安全项，清理后不影响活跃项目构建与联网下载（移入废纸篓可恢复）",
                            "All selected items are zero-side-effect safe caches; active builds stay unaffected.",
                        )
                        .to_owned()
                    };
                    ui.column().w_fill().children(|ui| {
                        ui.text(&bar_msg)
                            .text_sm()
                            .text_color(if has_hot_or_risk { pal.ochre } else { pal.muted })
                            .truncate()
                            .tooltip(&bar_msg);
                    });
                    if has_hot_or_risk
                        && ui
                            .button(lang.t("仅保留零副作用安全项", "Keep Safe Cold Only"))
                            .small()
                            .outline()
                            .clicked()
                    {
                        keep_cold_only = true;
                    }
                    if all_failed
                        && ui
                            .button(lang.t("永久删除…", "Delete Permanently…"))
                            .outline()
                            .clicked()
                    {
                        ui.open_dialog("permanent");
                    }
                    let btn_text = if all_failed {
                        lang.t("重试移入回收站", "Retry Move to Trash").to_owned()
                    } else if lang.is_en() {
                        format!("Move to Trash ({})", format_bytes(total_bytes))
                    } else {
                        format!("移入回收站 ({})", format_bytes(total_bytes))
                    };
                    if ui
                        .button(btn_text)
                        .primary()
                        .icon(Icon::Trash)
                        .clicked()
                    {
                        ui.open_dialog("trash");
                    }
                });
        }
        let to_remove: Vec<PathBuf> = if keep_cold_only {
            all_items
                .iter()
                .filter(|item| item.tier != CleanupTier::Tier1SafeCold)
                .map(|item| item.path.to_path_buf())
                .collect()
        } else if remove_filtered {
            filtered_indices
                .into_iter()
                .map(|idx| all_items[idx].path.to_path_buf())
                .collect()
        } else {
            Vec::new()
        };
        drop(all_items);

        self.queue_query = query;
        self.queue_filter = next_filter;
        for path in to_remove {
            self.checked_paths.remove(&path);
        }
        if let Some(path) = remove {
            self.checked_paths.remove(&path);
        }
        if clear {
            self.checked_paths.clear();
            self.queue_query.clear();
            self.queue_filter = QueueFilter::All;
        }
        if browse {
            self.tab = if self.snapshot.is_some() {
                self.last_source.unwrap_or(Tab::Setup)
            } else {
                Tab::Setup
            };
        }
        if let Some(d) = detail {
            self.detail = Some(d);
            ui.open_dialog("detail");
        }
    }

    pub(super) fn dialogs(&mut self, ui: &mut Ui<'_>) {
        let lang = self.prefs.lang;
        if ui.is_dialog_open("disable-gemini-backup")
            && ui
                .alert_dialog(
                    "disable-gemini-backup",
                    lang.t(
                        "关闭 Gemini 自动备份拦截？",
                        "Disable Gemini Backup Interception?",
                    ),
                )
                .description(lang.t(
                    "关闭后将停用后台拦截并移除现有 0 字节占位文件，恢复 Gemini 默认备份能力。这可能导致 Gemini 在执行任务时向 ~/.gemini/tasks/c_*/backup 拷贝大量项目文件并迅速占用磁盘空间。确定要关闭吗？",
                    "Disabling this stops background interception and removes existing 0-byte placeholders, restoring Gemini's default backup behavior. Gemini may copy large amounts of project files into ~/.gemini/tasks/c_*/backup and quickly fill disk space. Are you sure you want to disable it?",
                ))
                .cancel(lang.t("保持开启", "Keep Enabled"))
                .confirm(lang.t("确认关闭", "Confirm Disable"))
                .danger()
                .confirmed()
        {
            self.confirm_disable_gemini_backup(ui);
        }
        if ui.is_dialog_open("replace-selection")
            && ui
                .alert_dialog(
                    "replace-selection",
                    lang.t("重新扫描并更新清单？", "Rescan and Replace Queue?"),
                )
                .description(if lang.is_en() {
                    format!(
                        "{} currently selected will be updated after the new scan completes.",
                        lang.count_items(self.checked_paths.len())
                    )
                } else {
                    format!(
                        "新扫描完成后，当前勾选的 {} 项将按最新结果重新计算。",
                        self.checked_paths.len()
                    )
                })
                .cancel(lang.t("保留清单", "Keep Queue"))
                .confirm(lang.t("开始扫描", "Start Scan"))
                .confirmed()
        {
            self.start_scan(ui);
        }
        for (key, job) in [("trash", Job::Trash), ("permanent", Job::Delete)] {
            if !ui.is_dialog_open(key) {
                continue;
            }
            let items = self.selection();
            let total = items.iter().map(|i| i.bytes).sum();
            let count = items.len();
            let dialog = ui.alert_dialog(
                key,
                if job == Job::Trash {
                    lang.t("将所选项目移入回收站？", "Move Selected Items to Trash?")
                } else {
                    lang.t(
                        "永久删除这些回收失败的项目？",
                        "Permanently Delete Failed Items?",
                    )
                },
            );
            let confirmed = if job == Job::Trash {
                let desc = if lang.is_en() {
                    format!(
                        "{}, totaling {}. You can restore them later from Trash.",
                        lang.count_items(count),
                        format_bytes(total)
                    )
                } else {
                    format!(
                        "共 {count} 项，合计 {}。之后可以从系统回收站恢复。",
                        format_bytes(total)
                    )
                };
                dialog
                    .description(desc)
                    .cancel(lang.t("取消", "Cancel"))
                    .confirm(lang.t("确认移入", "Move to Trash"))
                    .confirmed()
            } else {
                let desc = if lang.is_en() {
                    format!(
                        "{} · {}. Sweeper will retry Trash first; if that fails again, items will be permanently deleted.",
                        lang.count_items(count),
                        format_bytes(total)
                    )
                } else {
                    format!(
                        "{count} 项 · {}。将再次尝试回收。若仍失败，将永久删除，无法从回收站恢复。",
                        format_bytes(total)
                    )
                };
                dialog
                    .description(desc)
                    .cancel(lang.t("保留文件", "Keep Files"))
                    .confirm(lang.t("确认永久删除", "Delete Permanently"))
                    .danger()
                    .confirmed()
            };
            if confirmed {
                self.start_clean(ui, job);
            }
        }
        if let Some((title, detail)) = &mut self.detail {
            ui.dialog("detail").title(title.as_str()).children(|ui| {
                ui.column().w_fill().gap(14).children(|ui| {
                    ui.textarea(detail)
                        .read_only()
                        .multiline(5)
                        .aria_label(lang.t("完整信息", "Full details"));
                    ui.row().w_fill().justify_end().gap(8).children(|ui| {
                        if ui
                            .button(lang.t("复制", "Copy"))
                            .icon(Icon::Copy)
                            .outline()
                            .clicked()
                        {
                            ui.copy_text(detail.as_str());
                        }
                        if ui.button(lang.t("完成", "Done")).primary().clicked() {
                            ui.close_dialog("detail");
                        }
                    });
                });
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn queue_filter_pill(
    ui: &mut Ui<'_>,
    pal: Palette,
    icon: Icon,
    label: &str,
    count: usize,
    bytes: u64,
    accent: cpui::Color,
    tint: cpui::Color,
    active: bool,
) -> bool {
    let (_, resp) = ui
        .row()
        .w_fill()
        .px(12)
        .py(9)
        .gap(9)
        .items_center()
        .rounded(10)
        .bg(if active { tint } else { pal.surface })
        .border(1, if active { accent } else { pal.line })
        .hover(|s| s.border(1, accent))
        .children_with_response(|ui| {
            tile(ui, icon, accent, if active { pal.surface } else { tint }, 28);
            ui.column().w_fill().gap(1).children(|ui| {
                ui.text(label)
                    .text_size(12)
                    .font_semibold()
                    .text_color(if active { accent } else { pal.ink })
                    .truncate();
                ui.text(format!("{count} · {}", format_bytes(bytes)))
                    .text_size(11.5)
                    .text_color(pal.muted)
                    .truncate();
            });
        });
    if resp.hovered() {
        ui.set_cursor(CursorIcon::Pointer);
    }
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::scan_category;
    use cpui::accesskit::{Action, ActionRequest, Role, TreeId};
    use cpui::{Context, Offscreen};
    use std::fs;

    #[test]
    fn browse_trash_opens_confirmation_and_keeps_selection() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("sweeper-review-test-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("Cargo.toml"), "").unwrap();
        fs::create_dir(root.join("target")).unwrap();
        fs::write(root.join("target/output"), "fixture").unwrap();
        let snapshot = scan_category(ScanCategory::Projects, Some(&root), Arc::default());
        fs::remove_dir_all(&root).unwrap();
        let selected = HashSet::from([root.join("target")]);
        let mut app = SweeperApp {
            tab: Tab::Projects,
            snapshot: Some(snapshot.unwrap()),
            checked_paths: selected.clone(),
            ..Default::default()
        };
        app.prefs.lang = Lang::En;
        let mut target = Offscreen::new(820., 600., 1.).unwrap();
        let mut ctx = Context::new(app.palette().to_theme());
        ctx.frame(&mut target, &mut app);
        let button = ctx
            .accessibility()
            .nodes
            .into_iter()
            .find(|(_, node)| node.role() == Role::Button && node.label() == Some("Move to Trash"))
            .expect("browse page has a direct Trash action")
            .0;
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: button,
            data: None,
        }));
        ctx.frame(&mut target, &mut app);
        assert!(
            ctx.accessibility()
                .nodes
                .iter()
                .any(|(_, node)| node.label() == Some("Move Selected Items to Trash?"))
        );
        assert!(matches!(app.tab, Tab::Projects));
        assert!(app.worker.is_none());
        assert_eq!(app.checked_paths, selected);
    }
}
