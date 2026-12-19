use super::*;
use cpui::{Align, Color, Rect, Ui};
use std::collections::HashSet;
use std::time::SystemTime;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum ActivityView {
    #[default]
    History,
    Session,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum SessionFilter {
    #[default]
    All,
    Cleaned,
    Issues,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct DayBucket {
    day_index: i64,
    month: u32,
    day: u32,
    bytes: u64,
    runs: usize,
    items: u64,
}

struct ActivitySummary {
    today_bytes: u64,
    today_runs: usize,
    week_bytes: u64,
    week_runs: usize,
    active_days: usize,
    daily_14: Vec<DayBucket>,
}

fn civil_to_days(y: i32, m: i32, d: i32) -> i64 {
    let y = i64::from(y) - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = (m + if m > 2 { -3 } else { 9 }) as u64;
    let doy = (153 * mp + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn local_day_tuple(time: SystemTime) -> Option<(i64, u32, u32)> {
    if let Some((y, mo, d, _, _, _)) = local_parts(time) {
        return Some((civil_to_days(y, mo, d), mo as u32, d as u32));
    }
    let secs = time.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let days = (secs / 86_400) as i64;
    let (_, mo, d) = days_to_civil(days);
    Some((days, mo, d))
}

fn days_to_civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

fn summarize_history(batches: &[Batch], now: SystemTime) -> ActivitySummary {
    let (today_idx, _, _) = local_day_tuple(now).unwrap_or((0, 1, 1));
    let mut daily_14 = Vec::with_capacity(14);
    for offset in (0..14).rev() {
        let idx = today_idx - offset;
        let (_, month, day) = days_to_civil(idx);
        daily_14.push(DayBucket {
            day_index: idx,
            month,
            day,
            bytes: 0,
            runs: 0,
            items: 0,
        });
    }

    let mut today_bytes = 0u64;
    let mut today_runs = 0usize;
    let mut week_bytes = 0u64;
    let mut week_runs = 0usize;
    let mut active_set = HashSet::new();

    for batch in batches {
        let bytes = batch.moved.bytes.saturating_add(batch.deleted.bytes);
        let items = batch.moved.items.saturating_add(batch.deleted.items);
        let Some((day_idx, _, _)) = local_day_tuple(batch.at) else {
            continue;
        };
        active_set.insert(day_idx);
        let diff = today_idx - day_idx;
        if diff == 0 {
            today_bytes = today_bytes.saturating_add(bytes);
            today_runs += 1;
        }
        if (0..7).contains(&diff) {
            week_bytes = week_bytes.saturating_add(bytes);
            week_runs += 1;
        }
        if (0..14).contains(&diff) {
            let slot = (13 - diff) as usize;
            daily_14[slot].bytes = daily_14[slot].bytes.saturating_add(bytes);
            daily_14[slot].runs += 1;
            daily_14[slot].items = daily_14[slot].items.saturating_add(items);
        }
    }

    ActivitySummary {
        today_bytes,
        today_runs,
        week_bytes,
        week_runs,
        active_days: active_set.len(),
        daily_14,
    }
}

fn relative_day_tag(time: SystemTime, today_idx: i64, lang: Lang) -> String {
    let Some((day_idx, month, day)) = local_day_tuple(time) else {
        return "—".into();
    };
    match today_idx - day_idx {
        0 => lang.t("今天", "Today").into(),
        1 => lang.t("昨天", "Yesterday").into(),
        _ => format!("{month:02}-{day:02}"),
    }
}

impl SweeperApp {
    fn session_list(&mut self, ui: &mut Ui<'_>) {
        let pal = self.palette();
        let lang = self.prefs.lang;
        let indices: Vec<_> = self
            .records
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, r)| self.batch_filter.is_none() || r.batch_id == self.batch_filter)
            .filter(|(_, r)| match self.session_filter {
                SessionFilter::All => true,
                SessionFilter::Cleaned => !r.warning,
                SessionFilter::Issues => r.warning,
            })
            .map(|(i, _)| i)
            .collect();
        ui.row().w_fill().items_center().gap(8).children(|ui| {
            ui.segmented(&mut self.session_filter)
                .small()
                .aria_label(lang.t("明细筛选", "Filter details"))
                .children(|group| {
                    group.item(SessionFilter::All, lang.t("全部", "All"));
                    group.item(SessionFilter::Cleaned, lang.t("正常完成", "Completed"));
                    group.item(SessionFilter::Issues, lang.t("跳过与警告", "Warnings"));
                });
            if self.batch_filter.is_some() {
                ui.text(lang.t("· 仅显示所选批次", "· Filtered to selected batch"))
                    .text_sm()
                    .text_color(pal.accent);
                if ui
                    .button(lang.t("显示全部批次", "Show All Batches"))
                    .small()
                    .ghost()
                    .clicked()
                {
                    self.batch_filter = None;
                }
            }
            ui.spacer();
            ui.text(lang.count_items(indices.len()))
                .text_sm()
                .text_color(pal.muted);
        });
        if indices.is_empty() {
            ui.column()
                .fill()
                .bg(pal.surface)
                .border(1, pal.line)
                .rounded(12)
                .children(|ui| {
                    empty(
                        ui,
                        pal,
                        Icon::History,
                        lang.t("暂无匹配的本次明细", "No Matching Session Details"),
                        lang.t(
                            "完成扫描或清理后，可在这里核对每条文件路径与处理结果。",
                            "Scan and cleanup details from this session will appear here.",
                        ),
                    );
                });
            return;
        }
        ui.column()
            .fill()
            .bg(pal.surface)
            .border(1, pal.line)
            .rounded(12)
            .overflow_hidden()
            .children(|ui| {
                ui.list(indices.len())
                    .fill()
                    .row_height(64)
                    .show(|ui, row| {
                        let index = indices[row];
                        let record = &self.records[index];
                        ui.key(index, |ui| {
                            ui.column().w_fill().children(|ui| {
                                ui.row()
                                    .w_fill()
                                    .h(62)
                                    .px(14)
                                    .items_center()
                                    .gap(12)
                                    .children(|ui| {
                                        tile(
                                            ui,
                                            if record.warning {
                                                Icon::Info
                                            } else {
                                                Icon::Check
                                            },
                                            if record.warning {
                                                pal.ochre
                                            } else {
                                                pal.accent
                                            },
                                            if record.warning {
                                                pal.ochre_tint
                                            } else {
                                                pal.accent_tint
                                            },
                                            30,
                                        );
                                        ui.column().w_fill().gap(3).children(|ui| {
                                            ui.text(&record.title)
                                                .font_semibold()
                                                .text_color(pal.ink);
                                            ui.text(record.detail.lines().next().unwrap_or(""))
                                                .text_sm()
                                                .text_color(pal.muted)
                                                .truncate()
                                                .tooltip(&record.detail);
                                        });
                                        ui.text(&record.time)
                                            .mono()
                                            .text_sm()
                                            .text_color(pal.muted);
                                        #[cfg(target_os = "macos")]
                                        if let Some(location) = &record.trash_location
                                            && ui
                                                .button(lang.t("在废纸篓中显示", "Reveal in Trash"))
                                                .icon(Icon::FolderOpen)
                                                .icon_only()
                                                .small()
                                                .outline()
                                                .tooltip(lang.t(
                                                    "在访达的废纸篓中显示",
                                                    "Reveal in Finder Trash",
                                                ))
                                                .clicked()
                                        {
                                            let opened = std::process::Command::new("/usr/bin/open")
                                                .arg("-R")
                                                .arg(location)
                                                .status();
                                            if !opened.is_ok_and(|s| s.success()) {
                                                self.notices = Some(
                                                    lang.t(
                                                        "无法在访达中定位此项。可以打开废纸篓，按原文件名核对。",
                                                        "Could not reveal item in Finder. Open Trash to check by filename.",
                                                    )
                                                    .into(),
                                                );
                                            }
                                        }
                                        if ui
                                            .button(lang.t("记录详情", "Details"))
                                            .icon(Icon::ChevronRight)
                                            .icon_only()
                                            .tooltip(lang.t("记录详情", "Record details"))
                                            .small()
                                            .ghost()
                                            .clicked()
                                        {
                                            self.detail = Some((
                                                record.title.clone(),
                                                record.detail.clone(),
                                            ));
                                            ui.open_dialog("detail");
                                        }
                                    });
                                ui.separator();
                            });
                        });
                    });
            });
    }

    pub(super) fn activity(&mut self, ui: &mut Ui<'_>) {
        let pal = self.palette();
        let lang = self.prefs.lang;
        let compact = ui.available_width() < 760.;
        let now = SystemTime::now();
        let (today_idx, _, _) = local_day_tuple(now).unwrap_or((0, 1, 1));
        let summary = summarize_history(&self.history.batches, now);
        let moved = self.history.moved;
        let deleted = self.history.deleted;
        let handled = moved.bytes.saturating_add(deleted.bytes);
        let total_items = moved.items.saturating_add(deleted.items);
        let total_files = moved.files.saturating_add(deleted.files);
        let runs = self.history.batches.len();

        ui.column()
            .fill()
            .p(if compact { 18 } else { 24 })
            .gap(if compact { 12 } else { 14 })
            .children(|ui| {
                // Header
                ui.row().w_fill().items_center().gap(12).children(|ui| {
                    ui.heading(lang.t("清理成效", "Cleanup Activity"))
                        .text_size(if compact { 22 } else { 26 })
                        .text_color(pal.ink);
                    ui.spacer();
                    ui.icon(Icon::History).size(15).text_color(pal.muted);
                    let badge = if lang.is_en() {
                        format!(
                            "{runs} runs · {} active days",
                            summary.active_days
                        )
                    } else {
                        format!("累计 {runs} 次清理 · 活跃 {} 天", summary.active_days)
                    };
                    ui.text(badge).text_sm().text_color(pal.muted);
                });

                if let Some(msg) = &self.history_warning {
                    ui.text(msg).text_color(pal.ochre).text_sm();
                }
                if self.history.unreadable > 0 {
                    let msg = if lang.is_en() {
                        format!(
                            "{} history entries could not be read.",
                            self.history.unreadable
                        )
                    } else {
                        format!("{} 条历史记录暂时无法读取。", self.history.unreadable)
                    };
                    ui.text(msg).text_color(pal.ochre).text_sm();
                }

                // Hero + 14-day daily cleanup trend
                ui.row()
                    .w_fill()
                    .px(20)
                    .py(if compact { 14 } else { 18 })
                    .items_center()
                    .gap(20)
                    .rounded(14)
                    .bg(pal.hero_bg)
                    .children(|ui| {
                        ui.column().w_fill().gap(4).children(|ui| {
                            ui.text(lang.t("累计处理占用", "TOTAL RECLAIMED"))
                                .text_color(pal.mint)
                                .font_semibold()
                                .text_size(11.5);
                            ui.text(format_bytes(handled))
                                .text_color(pal.hero_ink)
                                .text_size(if compact { 30 } else { 36 })
                                .font_bold();
                            let sub = if lang.is_en() {
                                format!(
                                    "{} · {} · Trash {} / Permanent {}",
                                    lang.count_items(total_items as usize),
                                    lang.count_files(total_files),
                                    format_bytes(moved.bytes),
                                    format_bytes(deleted.bytes),
                                )
                            } else {
                                format!(
                                    "{total_items} 项对象 · {total_files} 个文件 · 废纸篓 {} / 永久删除 {}",
                                    format_bytes(moved.bytes),
                                    format_bytes(deleted.bytes),
                                )
                            };
                            ui.text(sub).text_color(pal.hero_sub).text_size(12.5);
                        });
                        if !compact {
                            daily_trend_chart(ui, pal, lang, &summary.daily_14);
                        }
                    });

                // Time-horizon KPI strip: Today / Last 7 Days / Trash vs Permanent
                ui.row().w_fill().items_stretch().gap(10).children(|ui| {
                    kpi_card(
                        ui,
                        pal,
                        Icon::Sparkle,
                        lang.t("今日清理", "Today"),
                        format_bytes(summary.today_bytes),
                        if summary.today_runs > 0 {
                            if lang.is_en() {
                                format!("{} runs today", summary.today_runs)
                            } else {
                                format!("今天已执行 {} 次清理", summary.today_runs)
                            }
                        } else {
                            lang.t("今日尚未清理", "No cleanups today").to_owned()
                        },
                        pal.accent,
                        pal.accent_tint,
                    );
                    kpi_card(
                        ui,
                        pal,
                        Icon::Clock,
                        lang.t("近 7 天清理", "Last 7 Days"),
                        format_bytes(summary.week_bytes),
                        if summary.week_runs > 0 {
                            if lang.is_en() {
                                format!("{} runs in past week", summary.week_runs)
                            } else {
                                format!("近一周共清理 {} 次", summary.week_runs)
                            }
                        } else {
                            lang.t("近一周暂无记录", "No cleanups this week").to_owned()
                        },
                        pal.blue,
                        pal.blue_tint,
                    );
                    if !compact {
                        kpi_card(
                            ui,
                            pal,
                            Icon::Trash,
                            lang.t("移入废纸篓", "Moved to Trash"),
                            format_bytes(moved.bytes),
                            lang.t("清空废纸篓后释放空间", "Freed after emptying Trash")
                                .to_owned(),
                            pal.ochre,
                            pal.ochre_tint,
                        );
                    }
                });

                // View switcher
                ui.row().w_fill().items_center().gap(10).children(|ui| {
                    let changed = ui
                        .segmented(&mut self.activity_view)
                        .small()
                        .aria_label(lang.t("记录类型", "Record type"))
                        .children(|group| {
                            group.item(ActivityView::History, lang.t("清理历史", "History"));
                            group.item(ActivityView::Session, lang.t("本次明细", "This Session"));
                        });
                    if changed {
                        self.batch_filter = None;
                    }
                    ui.spacer();
                    if !compact {
                        ui.text(if self.activity_view == ActivityView::History {
                            lang.t("按时间倒序 · 保存在本机", "Newest first · Stored locally")
                        } else {
                            lang.t("仅记录本次运行的文件路径", "Current session paths only")
                        })
                        .text_sm()
                        .text_color(pal.muted);
                    }
                });

                match self.activity_view {
                    ActivityView::Session => self.session_list(ui),
                    ActivityView::History if self.history.batches.is_empty() => {
                        ui.column()
                            .fill()
                            .border(1, pal.line)
                            .rounded(12)
                            .bg(pal.surface)
                            .children(|ui| {
                                empty(
                                    ui,
                                    pal,
                                    Icon::History,
                                    lang.t("暂无清理批次", "No Cleanup Batches Yet"),
                                    lang.t(
                                        "每次清理完成后，每日趋势、处理占用和可用空间变化会自动保存在这里。",
                                        "Completed cleanup batches, daily trends, and disk space changes will appear here.",
                                    ),
                                );
                            });
                    }
                    ActivityView::History => {
                        ui.column()
                            .fill()
                            .bg(pal.surface)
                            .rounded(12)
                            .border(1, pal.line)
                            .overflow_hidden()
                            .children(|ui| {
                                ui.list(self.history.batches.len())
                                    .fill()
                                    .row_height(68)
                                    .show(|ui, row| {
                                        let batch = &self.history.batches[row];
                                        if batch_row(ui, pal, lang, batch, today_idx) {
                                            self.viewed_batch = Some(batch.id.clone());
                                            ui.open_dialog("batch-detail");
                                        }
                                    });
                            });
                    }
                }
            });
        self.batch_dialog(ui);
    }

    fn batch_dialog(&mut self, ui: &mut Ui<'_>) {
        if !ui.is_dialog_open("batch-detail") {
            return;
        }
        let pal = self.palette();
        let lang = self.prefs.lang;
        let Some(b) = self
            .history
            .batches
            .iter()
            .find(|b| Some(&b.id) == self.viewed_batch.as_ref())
        else {
            return;
        };
        ui.dialog("batch-detail")
            .title(lang.t("清理批次详情", "Batch Details"))
            .children(|ui| {
                ui.column().w_fill().gap(12).children(|ui| {
                    ui.text(local_date_time(b.at)).text_color(pal.muted);
                    for (name, amount) in [
                        (lang.t("移入回收站", "Moved to Trash"), b.moved),
                        (lang.t("永久删除", "Deleted Permanently"), b.deleted),
                    ] {
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui.text(name).font_semibold().text_color(pal.ink);
                            ui.spacer();
                            ui.text(format!(
                                "{} · {}",
                                lang.count_items(amount.items as usize),
                                lang.count_files(amount.files)
                            ))
                            .text_sm()
                            .text_color(pal.muted);
                            ui.text(format_bytes(amount.bytes))
                                .font_semibold()
                                .text_color(pal.ink);
                        });
                    }
                    let skip_fail = if lang.is_en() {
                        format!("{} skipped  ·  {} failed", b.skipped, b.failed)
                    } else {
                        format!("跳过 {} 项  ·  失败 {} 项", b.skipped, b.failed)
                    };
                    ui.text(skip_fail).text_sm().text_color(pal.muted);
                    ui.separator();
                    ui.row().w_fill().items_center().children(|ui| {
                        ui.text(lang.t("操作期间可用空间变化", "Free Space Change"))
                            .font_medium()
                            .text_color(pal.ink);
                        ui.spacer();
                        ui.text(space_label(b.space_change, lang))
                            .font_semibold()
                            .text_color(pal.accent);
                    });
                    ui.text(lang.t(
                        "取受影响本地磁盘操作前后的可用空间差值，同时期其他应用的读写也会影响读数。",
                        "Measured from local volume free space before and after cleanup; concurrent disk activity may affect this reading.",
                    ))
                    .text_color(pal.muted)
                    .text_sm();
                    ui.row().w_fill().justify_end().gap(8).children(|ui| {
                        if self
                            .records
                            .iter()
                            .any(|r| r.batch_id.as_ref() == Some(&b.id))
                            && ui
                                .button(lang.t("查看本批明细", "View Session Details"))
                                .outline()
                                .clicked()
                        {
                            self.activity_view = ActivityView::Session;
                            self.batch_filter = Some(b.id.clone());
                            ui.close_dialog("batch-detail");
                        }
                        if ui.button(lang.t("完成", "Done")).primary().clicked() {
                            ui.close_dialog("batch-detail");
                        }
                    });
                });
            });
    }
}

fn daily_trend_chart(ui: &mut Ui<'_>, pal: Palette, lang: Lang, days: &[DayBucket]) {
    let max_bytes = days.iter().map(|d| d.bytes).max().unwrap_or(0);
    let active_in_14 = days.iter().filter(|d| d.bytes > 0).count();
    let start_label = days
        .first()
        .map(|d| format!("{:02}-{:02}", d.month, d.day))
        .unwrap_or_default();
    let mid_label = days
        .get(7)
        .map(|d| format!("{:02}-{:02}", d.month, d.day))
        .unwrap_or_default();
    let peak_text = if max_bytes > 0 {
        format_bytes(max_bytes)
    } else {
        lang.t("暂无数据", "No data").to_owned()
    };

    ui.column().w(268).gap(6).children(|ui| {
        ui.row().w_fill().items_center().children(|ui| {
            ui.text(lang.t("近 14 天每日趋势", "14-Day Daily Trend"))
                .text_color(pal.mint)
                .font_medium()
                .text_size(11.5);
            ui.spacer();
            ui.text(if active_in_14 > 0 {
                if lang.is_en() {
                    format!("Peak {peak_text}")
                } else {
                    format!("单日峰值 {peak_text}")
                }
            } else {
                peak_text
            })
            .text_color(pal.hero_sub)
            .text_size(11);
        });

        let values: Vec<u64> = days.iter().map(|d| d.bytes).collect();
        ui.canvas(cpui::Sizing::FILL, 48).paint(move |p| {
            let (w, h) = p.size();
            let count = values.len().max(1);
            let step = w / count as f32;
            let bar_w = (step - 4.0).max(3.0);
            let max_v = values.iter().copied().max().unwrap_or(0).max(1);

            // Subtle mid & baseline hairlines
            let guide = Color::hex(0x2d5144);
            p.rect(Rect::new(0., h * 0.5, w, 1.), guide);
            p.rect(Rect::new(0., h - 1., w, 1.), Color::hex(0x3e6858));

            for (i, &bytes) in values.iter().enumerate() {
                let x = i as f32 * step + (step - bar_w) * 0.5;
                if bytes == 0 {
                    p.rounded(Rect::new(x, h - 3., bar_w, 2.5), 1., Color::hex(0x3a5b4e));
                    continue;
                }
                let ratio = bytes as f64 / max_v as f64;
                let bar_h = ((h - 4.) as f64 * ratio).max(5.) as f32;
                let color = if i + 1 == count {
                    pal.mint
                } else {
                    Color::hex(0x74b898)
                };
                p.rounded(Rect::new(x, h - bar_h, bar_w, bar_h), 2.5, color);
            }
        });

        ui.row().w_fill().items_center().children(|ui| {
            ui.text(start_label)
                .text_size(10.5)
                .text_color(pal.hero_sub);
            ui.spacer();
            ui.text(mid_label).text_size(10.5).text_color(pal.hero_sub);
            ui.spacer();
            ui.text(lang.t("今天", "Today"))
                .text_size(10.5)
                .font_medium()
                .text_color(pal.mint);
        });
    });
}

fn space_label(change: Option<i64>, lang: Lang) -> String {
    match change {
        Some(0) => "0 B".into(),
        Some(delta) => format!(
            "{}{}",
            if delta > 0 { "+" } else { "−" },
            format_bytes(delta.unsigned_abs())
        ),
        None => lang.t("未获得读数", "Unavailable").into(),
    }
}

fn batch_row(
    ui: &mut Ui<'_>,
    pal: Palette,
    lang: Lang,
    batch: &Batch,
    today_idx: i64,
) -> bool {
    let bytes = batch.moved.bytes.saturating_add(batch.deleted.bytes);
    let files = batch.moved.files.saturating_add(batch.deleted.files);
    let incomplete = batch.failed.saturating_add(batch.skipped);
    let success = batch.moved.items > 0 || batch.deleted.items > 0;
    let day_tag = relative_day_tag(batch.at, today_idx, lang);
    let mut open = false;

    ui.key(&batch.id, |ui| {
        ui.column().w_fill().children(|ui| {
            let (_, row) = ui
                .row()
                .w_fill()
                .h(66)
                .px(14)
                .gap(12)
                .items_center()
                .hover(|s| s.bg(pal.accent_tint))
                .children_with_response(|ui| {
                    tile(
                        ui,
                        if success {
                            Icon::ClipboardCheck
                        } else {
                            Icon::Info
                        },
                        if success { pal.accent } else { pal.ochre },
                        if success {
                            pal.accent_tint
                        } else {
                            pal.ochre_tint
                        },
                        34,
                    );
                    ui.column().w_fill().gap(3).children(|ui| {
                        ui.row().items_center().gap(8).children(|ui| {
                            ui.text(local_date_time(batch.at))
                                .font_semibold()
                                .text_color(pal.ink);
                            ui.row()
                                .px(7)
                                .py(1)
                                .rounded(999)
                                .bg(pal.paper)
                                .border(1, pal.line)
                                .children(|ui| {
                                    ui.text(&day_tag)
                                        .text_size(11)
                                        .font_medium()
                                        .text_color(pal.muted);
                                });
                        });
                        let mut summary = if lang.is_en() {
                            format!(
                                "{} trashed · {} deleted · {}",
                                batch.moved.items,
                                batch.deleted.items,
                                lang.count_files(files)
                            )
                        } else {
                            format!(
                                "废纸篓 {} 项 · 永久删除 {} 项 · {files} 个文件",
                                batch.moved.items, batch.deleted.items
                            )
                        };
                        if incomplete > 0 {
                            if lang.is_en() {
                                summary.push_str(&format!(" · {incomplete} incomplete"));
                            } else {
                                summary.push_str(&format!(" · {incomplete} 项未完成"));
                            }
                        }
                        ui.text(summary).text_sm().text_color(pal.muted).truncate();
                    });
                    ui.column().items_end().gap(3).children(|ui| {
                        ui.text(format_bytes(bytes))
                            .font_semibold()
                            .text_size(14.5)
                            .text_color(pal.ink);
                        if let Some(delta) = batch.space_change {
                            let positive = delta > 0;
                            let sp_text = if lang.is_en() {
                                format!("Free {}", space_label(Some(delta), lang))
                            } else {
                                format!("可用空间 {}", space_label(Some(delta), lang))
                            };
                            ui.text(sp_text)
                                .text_size(11.5)
                                .font_medium()
                                .text_color(if positive { pal.accent } else { pal.muted })
                                .tooltip(lang.t(
                                    "该批次操作期间，受影响本地磁盘的可用空间变化",
                                    "Local volume free space delta during this batch",
                                ));
                        }
                    });
                    open = ui
                        .button(lang.t("批次详情", "Details"))
                        .small()
                        .ghost()
                        .icon(Icon::ChevronRight)
                        .icon_only()
                        .tooltip(lang.t("批次详情", "Batch details"))
                        .clicked();
                });
            if row.hovered() {
                ui.set_cursor(cpui::CursorIcon::Pointer);
            }
            open |= row.clicked();
            ui.separator();
        })
    });
    open
}

#[allow(clippy::too_many_arguments)]
fn kpi_card(
    ui: &mut Ui<'_>,
    pal: Palette,
    icon: Icon,
    label: &str,
    value: String,
    hint: String,
    color: Color,
    tint: Color,
) {
    ui.row()
        .w_fill()
        .px(14)
        .py(12)
        .gap(12)
        .items_center()
        .rounded(12)
        .border(1, pal.line)
        .bg(pal.surface)
        .children(|ui| {
            tile(ui, icon, color, tint, 34);
            ui.column().w_fill().gap(2).children(|ui| {
                ui.text(label)
                    .text_size(12)
                    .font_medium()
                    .text_color(pal.muted);
                ui.text(value)
                    .font_bold()
                    .text_size(19)
                    .text_color(pal.ink)
                    .text_align(Align::Start);
                ui.text(hint)
                    .text_size(11.5)
                    .text_color(pal.muted)
                    .truncate();
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::Amount;

    fn make_batch(id: &str, at: SystemTime, moved_bytes: u64, deleted_bytes: u64) -> Batch {
        Batch {
            id: id.into(),
            at,
            moved: Amount {
                bytes: moved_bytes,
                files: 10,
                items: 1,
            },
            deleted: Amount {
                bytes: deleted_bytes,
                files: 2,
                items: if deleted_bytes > 0 { 1 } else { 0 },
            },
            skipped: 0,
            failed: 0,
            space_change: None,
        }
    }

    #[test]
    fn summarize_history_aggregates_today_week_and_14_day_buckets() {
        let now = SystemTime::now();
        let day = Duration::from_secs(86_400);
        let batches = vec![
            make_batch("b1", now, 1_000, 200),
            make_batch("b2", now - day * 3, 5_000, 0),
            make_batch("b3", now - day * 10, 8_000, 0),
            make_batch("b4", now - day * 20, 9_000, 0),
        ];
        let summary = summarize_history(&batches, now);
        assert_eq!(summary.today_bytes, 1_200);
        assert_eq!(summary.today_runs, 1);
        assert_eq!(summary.week_bytes, 6_200);
        assert_eq!(summary.week_runs, 2);
        assert_eq!(summary.active_days, 4);
        assert_eq!(summary.daily_14.len(), 14);
        assert_eq!(summary.daily_14[13].bytes, 1_200);
        assert_eq!(summary.daily_14[10].bytes, 5_000);
        assert_eq!(summary.daily_14[3].bytes, 8_000);
    }

    #[test]
    fn activity_page_renders_kpi_cards_and_history_list_with_nonzero_bounds() {
        use cpui::{Context, Offscreen};

        let now = SystemTime::now();
        let mut app = SweeperApp {
            tab: Tab::Activity,
            ..Default::default()
        };
        app.prefs.lang = Lang::En;
        app.history.include(make_batch("b-now", now, 2_048_000, 0));

        let mut target = Offscreen::new(1280., 820., 1.).unwrap();
        let mut ctx = Context::new(app.palette().to_theme());
        ctx.frame(&mut target, &mut app);

        let nodes = ctx.accessibility().nodes;
        for expected in ["History", "This Session", "Details"] {
            let bounds = nodes
                .iter()
                .find(|(_, n)| n.label() == Some(expected))
                .and_then(|(_, n)| n.bounds())
                .unwrap_or_else(|| panic!("expected `{expected}` in Activity view"));
            assert!(
                bounds.x1 > bounds.x0 && bounds.y1 > bounds.y0,
                "control `{expected}` collapsed in Activity view: {bounds:?}"
            );
        }
    }
}
