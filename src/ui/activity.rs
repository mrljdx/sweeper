use super::*;
use cpui::{Color, Rect, Ui};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum ActivityView {
    #[default]
    History,
    Session,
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
            .map(|(i, _)| i)
            .collect();
        if self.batch_filter.is_some() {
            ui.row().w_fill().items_center().children(|ui| {
                ui.text(lang.t("当前批次的文件与操作", "Files in Selected Batch"))
                    .font_medium()
                    .text_color(pal.ink);
                ui.spacer();
                if ui
                    .button(lang.t("显示全部明细", "Show All"))
                    .small()
                    .ghost()
                    .clicked()
                {
                    self.batch_filter = None;
                }
            });
        }
        if indices.is_empty() {
            empty(
                ui,
                pal,
                Icon::History,
                lang.t("本次运行暂无明细", "No Session Activity Yet"),
                lang.t(
                    "完成扫描或清理后，可在这里核对文件路径与原因。",
                    "Scan and cleanup details from this session will appear here.",
                ),
            );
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
                    .row_height(65)
                    .show(|ui, row| {
                        let index = indices[row];
                        let record = &self.records[index];
                        ui.key(index, |ui| {
                            ui.column().w_fill().children(|ui| {
                                ui.row()
                                    .w_fill()
                                    .h(63)
                                    .px(14)
                                    .items_center()
                                    .gap(12)
                                    .children(|ui| {
                                        ui.icon(if record.warning {
                                            Icon::Info
                                        } else {
                                            Icon::Check
                                        })
                                        .size(17)
                                        .text_color(if record.warning {
                                            pal.ochre
                                        } else {
                                            pal.accent
                                        });
                                        ui.column().w_fill().gap(4).children(|ui| {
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
        let compact = ui.available_width() < 740.;
        let moved = self.history.moved;
        let deleted = self.history.deleted;
        let handled = moved.bytes.saturating_add(deleted.bytes);
        ui.column()
            .fill()
            .p(if compact { 18 } else { 26 })
            .gap(if compact { 10 } else { 14 })
            .children(|ui| {
                ui.row().w_fill().items_center().gap(12).children(|ui| {
                    ui.heading(lang.t("清理成效", "Cleanup Activity"))
                        .text_size(if compact { 24 } else { 28 })
                        .text_color(pal.ink);
                    ui.spacer();
                    ui.icon(Icon::History).size(15).text_color(pal.muted);
                    let batches_text = if lang.is_en() {
                        format!("{} runs", self.history.batches.len())
                    } else {
                        format!("共 {} 次清理", self.history.batches.len())
                    };
                    ui.text(batches_text).text_sm().text_color(pal.muted);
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
                ui.row()
                    .w_fill()
                    .px(22)
                    .py(if compact { 14 } else { 20 })
                    .items_center()
                    .gap(20)
                    .rounded(14)
                    .bg(pal.hero_bg)
                    .children(|ui| {
                        ui.column().w_fill().gap(3).children(|ui| {
                            ui.text(lang.t("累计处理占用", "TOTAL PROCESSED"))
                                .text_color(pal.mint)
                                .font_semibold()
                                .text_size(12);
                            ui.text(format_bytes(handled))
                                .text_color(pal.hero_ink)
                                .text_size(if compact { 32 } else { 38 })
                                .font_bold();
                            let sub = if lang.is_en() {
                                format!(
                                    "{}  ·  {}",
                                    lang.count_items(moved.items.saturating_add(deleted.items) as usize),
                                    lang.count_files(moved.files.saturating_add(deleted.files))
                                )
                            } else {
                                format!(
                                    "{} 项清理对象  ·  {} 个文件",
                                    moved.items.saturating_add(deleted.items),
                                    moved.files.saturating_add(deleted.files)
                                )
                            };
                            ui.text(sub).text_color(pal.hero_sub).text_sm();
                        });
                        if !self.history.batches.is_empty() {
                            let values: Vec<_> = self
                                .history
                                .batches
                                .iter()
                                .take(8)
                                .rev()
                                .map(|b| b.moved.bytes.saturating_add(b.deleted.bytes))
                                .collect();
                            ui.column()
                                .w(if compact { 130 } else { 176 })
                                .gap(6)
                                .children(|ui| {
                                    let chart_title = if lang.is_en() {
                                        format!("Last {} batches", values.len())
                                    } else {
                                        format!("最近 {} 批处理量", values.len())
                                    };
                                    ui.text(chart_title).text_color(pal.mint).text_sm();
                                    ui.canvas(cpui::Sizing::FILL, 40).paint(|p| {
                                        let (w, h) = p.size();
                                        let step = w / 8.;
                                        let max = values.iter().copied().max().unwrap_or(0).max(1);
                                        for n in 0..8 {
                                            p.rounded(
                                                Rect::new(
                                                    n as f32 * step,
                                                    h - 2.,
                                                    (step - 4.).max(1.),
                                                    2.,
                                                ),
                                                1.,
                                                Color::hex(0x537065),
                                            );
                                        }
                                        for (i, &bytes) in values.iter().enumerate() {
                                            if bytes == 0 {
                                                continue;
                                            }
                                            let height = (bytes as f64 / max as f64 * h as f64)
                                                .max(3.)
                                                as f32;
                                            let x = (8 - values.len() + i) as f32 * step;
                                            p.rounded(
                                                Rect::new(
                                                    x,
                                                    h - height,
                                                    (step - 4.).max(1.),
                                                    height,
                                                ),
                                                2.,
                                                if i + 1 == values.len() {
                                                    pal.mint
                                                } else {
                                                    Color::hex(0x87b59a)
                                                },
                                            );
                                        }
                                    });
                                });
                        } else {
                            ui.icon(Icon::Layers).size(38).text_color(pal.mint);
                        }
                    });
                ui.row().w_fill().items_stretch().gap(10).children(|ui| {
                    stat(
                        ui,
                        pal,
                        Icon::Trash,
                        lang.t("累计移入回收站", "Moved to Trash"),
                        moved.bytes,
                        lang.t("清空回收站后才可能释放", "Freed after emptying Trash"),
                        pal.accent,
                    );
                    stat(
                        ui,
                        pal,
                        Icon::HardDrive,
                        lang.t("永久删除估算释放", "Permanently Deleted"),
                        deleted.bytes,
                        lang.t("按永久删除文件的占用估算", "Estimated from deleted files"),
                        pal.blue,
                    );
                });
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
                            lang.t("保存在本机", "Stored locally")
                        } else {
                            lang.t("仅本次运行", "Current session only")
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
                                        "每次清理完成后，占用和磁盘空间变化会自动保存在这里。",
                                        "Each completed cleanup batch and disk space change will be saved here.",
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
                                    .row_height(64)
                                    .show(|ui, row| {
                                        let batch = &self.history.batches[row];
                                        if batch_row(ui, pal, lang, batch) {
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

fn batch_row(ui: &mut Ui<'_>, pal: Palette, lang: Lang, batch: &Batch) -> bool {
    let bytes = batch.moved.bytes.saturating_add(batch.deleted.bytes);
    let incomplete = batch.failed.saturating_add(batch.skipped);
    let success = batch.moved.items > 0 || batch.deleted.items > 0;
    let mut open = false;
    ui.key(&batch.id, |ui| {
        ui.column().w_fill().children(|ui| {
            let (_, row) = ui
                .row()
                .w_fill()
                .h(63)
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
                        pal.paper,
                        34,
                    );
                    ui.column().w_fill().gap(3).children(|ui| {
                        ui.text(local_date_time(batch.at))
                            .font_semibold()
                            .text_color(pal.ink);
                        let mut summary = if lang.is_en() {
                            format!(
                                "{} trashed · {} deleted",
                                batch.moved.items, batch.deleted.items
                            )
                        } else {
                            format!(
                                "已回收 {} 项 · 永久删除 {} 项",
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
                        let proc_text = if lang.is_en() {
                            format!("Processed {}", format_bytes(bytes))
                        } else {
                            format!("处理 {}", format_bytes(bytes))
                        };
                        ui.text(proc_text).font_semibold().text_color(pal.accent);
                        if let Some(delta) = batch.space_change {
                            let sp_text = if lang.is_en() {
                                format!("Free {}", space_label(Some(delta), lang))
                            } else {
                                format!("可用空间 {}", space_label(Some(delta), lang))
                            };
                            ui.text(sp_text)
                                .text_sm()
                                .text_color(pal.muted)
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

fn stat(
    ui: &mut Ui<'_>,
    pal: Palette,
    icon: Icon,
    label: &str,
    bytes: u64,
    hint: &str,
    color: Color,
) {
    ui.column()
        .w_fill()
        .px(16)
        .py(12)
        .gap(3)
        .rounded(12)
        .border(1, pal.line)
        .bg(pal.surface)
        .children(|ui| {
            ui.row().items_center().gap(7).children(|ui| {
                ui.icon(icon).size(15).text_color(color);
                ui.text(label)
                    .text_sm()
                    .font_medium()
                    .text_color(pal.ink);
            });
            ui.text(format_bytes(bytes))
                .font_bold()
                .text_size(21)
                .text_color(pal.ink);
            ui.text(hint).text_color(pal.muted).text_sm();
        });
}
