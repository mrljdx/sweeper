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
                ui.text("当前批次的文件与操作").font_medium();
                ui.spacer();
                if ui.button("显示全部明细").small().ghost().clicked() {
                    self.batch_filter = None;
                }
            });
        }
        if indices.is_empty() {
            empty(
                ui,
                Icon::History,
                "本次运行暂无明细",
                "完成扫描或清理后，可在这里核对文件路径与原因。",
            );
            return;
        }
        ui.column()
                .fill()
                .bg(SURFACE)
                .border(1, LINE)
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
                                            .text_color(if record.warning { OCHRE } else { GREEN });
                                            ui.column().w_fill().gap(4).children(|ui| {
                                                ui.text(&record.title).font_semibold();
                                                ui.text(record.detail.lines().next().unwrap_or(""))
                                                    .text_sm()
                                                    .muted()
                                                    .truncate()
                                                    .tooltip(&record.detail);
                                            });
                                            ui.text(&record.time).mono().text_sm().muted();
                                            #[cfg(target_os = "macos")]
                                            if let Some(location) = &record.trash_location
                                                && ui.button("在废纸篓中显示").icon(Icon::FolderOpen)
                                                    .icon_only().small().outline().tooltip("在访达的废纸篓中显示").clicked()
                                            {
                                                let opened = std::process::Command::new("/usr/bin/open")
                                                    .arg("-R").arg(location).status();
                                                if !opened.is_ok_and(|s| s.success()) {
                                                    self.notices = Some("无法在访达中定位此项。可以打开废纸篓，按原文件名核对。".into());
                                                }
                                            }
                                            if ui
                                                .button("记录详情")
                                                .icon(Icon::ChevronRight)
                                                .icon_only().tooltip("记录详情")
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
}
impl SweeperApp {
    pub(super) fn activity(&mut self, ui: &mut Ui<'_>) {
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
                    ui.heading("清理成效")
                        .text_size(if compact { 24 } else { 28 });
                    ui.spacer();
                    ui.icon(Icon::History).size(15).text_color(MUTED);
                    ui.text(format!("共 {} 次清理", self.history.batches.len()))
                        .text_sm()
                        .muted();
                });
                if let Some(msg) = &self.history_warning {
                    ui.text(msg).text_color(OCHRE).text_sm();
                }
                if self.history.unreadable > 0 {
                    ui.text(format!(
                        "{} 条历史记录暂时无法读取。",
                        self.history.unreadable
                    ))
                    .text_color(OCHRE)
                    .text_sm();
                }
                ui.row()
                    .w_fill()
                    .px(20)
                    .py(if compact { 12 } else { 18 })
                    .items_center()
                    .gap(20)
                    .rounded(14)
                    .bg(FOREST)
                    .children(|ui| {
                        ui.column().w_fill().gap(2).children(|ui| {
                            ui.text("累计处理占用")
                                .text_color(MINT)
                                .font_semibold()
                                .text_size(13);
                            ui.text(format_bytes(handled))
                                .text_color(SURFACE)
                                .text_size(if compact { 33 } else { 40 })
                                .font_bold();
                            ui.text(format!(
                                "{} 项清理对象  ·  {} 个文件",
                                moved.items.saturating_add(deleted.items),
                                moved.files.saturating_add(deleted.files)
                            ))
                            .text_color(Color::hex(0xd1e0d6))
                            .text_sm();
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
                                    ui.text(format!("最近 {} 批处理量", values.len()))
                                        .text_color(MINT)
                                        .text_sm();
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
                                                    MINT
                                                } else {
                                                    Color::hex(0x87b59a)
                                                },
                                            );
                                        }
                                    });
                                });
                        } else {
                            ui.icon(Icon::Layers).size(40).text_color(MINT);
                        }
                    });
                ui.row().w_fill().items_stretch().gap(10).children(|ui| {
                    stat(
                        ui,
                        Icon::Trash,
                        "累计移入回收站",
                        moved.bytes,
                        "清空回收站后才可能释放",
                        GREEN,
                    );
                    stat(
                        ui,
                        Icon::HardDrive,
                        "永久删除估算释放",
                        deleted.bytes,
                        "按永久删除文件的占用估算",
                        BLUE,
                    );
                });
                ui.row().w_fill().items_center().gap(10).children(|ui| {
                    let changed = ui
                        .segmented(&mut self.activity_view)
                        .small()
                        .aria_label("记录类型")
                        .children(|group| {
                            group.item(ActivityView::History, "清理历史");
                            group.item(ActivityView::Session, "本次明细");
                        });
                    if changed {
                        self.batch_filter = None;
                    }
                    ui.spacer();
                    if !compact {
                        ui.text(if self.activity_view == ActivityView::History {
                            "保存在本机"
                        } else {
                            "仅本次运行"
                        })
                        .text_sm()
                        .muted();
                    }
                });
                match self.activity_view {
                    ActivityView::Session => self.session_list(ui),
                    ActivityView::History if self.history.batches.is_empty() => {
                        ui.column()
                            .fill()
                            .border(1, LINE)
                            .rounded(12)
                            .bg(SURFACE)
                            .children(|ui| {
                                empty(
                                    ui,
                                    Icon::History,
                                    "暂无清理批次",
                                    "每次清理完成后，占用和磁盘空间变化会自动保存在这里。",
                                );
                            });
                    }
                    ActivityView::History => {
                        ui.column()
                            .fill()
                            .bg(SURFACE)
                            .rounded(12)
                            .border(1, LINE)
                            .overflow_hidden()
                            .children(|ui| {
                                ui.list(self.history.batches.len())
                                    .fill()
                                    .row_height(64)
                                    .show(|ui, row| {
                                        let batch = &self.history.batches[row];
                                        if batch_row(ui, batch) {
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
        let Some(b) = self
            .history
            .batches
            .iter()
            .find(|b| Some(&b.id) == self.viewed_batch.as_ref())
        else {
            return;
        };
        ui.dialog("batch-detail").title("清理批次详情").children(|ui|{
            ui.column().w_fill().gap(12).children(|ui|{
                ui.text(local_date_time(b.at)).muted();
                for (name,amount) in [("移入回收站",b.moved),("永久删除",b.deleted)] {
                    ui.row().w_fill().gap(8).items_center().children(|ui|{
                        ui.text(name).font_semibold();
                        ui.spacer();
                        ui.text(format!("{} 项 · {} 个文件",amount.items,amount.files)).text_sm().muted();
                        ui.text(format_bytes(amount.bytes)).font_semibold();
                    });
                }
                ui.text(format!("跳过 {} 项  ·  失败 {} 项",b.skipped,b.failed)).text_sm().muted();
                ui.separator();
                ui.row().w_fill().items_center().children(|ui|{
                    ui.text("操作期间可用空间变化").font_medium();ui.spacer();
                    ui.text(space_label(b.space_change)).font_semibold().text_color(GREEN);
                });
                ui.text("取受影响本地磁盘操作前后的可用空间差值，同时期其他应用的读写也会影响读数。").muted().text_sm();
                ui.row().w_fill().justify_end().gap(8).children(|ui|{
                    if self.records.iter().any(|r| r.batch_id.as_ref()==Some(&b.id)) && ui.button("查看本批明细").outline().clicked(){
                        self.activity_view=ActivityView::Session;self.batch_filter=Some(b.id.clone());ui.close_dialog("batch-detail");
                    }
                    if ui.button("完成").primary().clicked(){ui.close_dialog("batch-detail");}
                });
            });
        });
    }
}

fn space_label(change: Option<i64>) -> String {
    match change {
        Some(0) => "0 B".into(),
        Some(delta) => format!(
            "{}{}",
            if delta > 0 { "+" } else { "−" },
            format_bytes(delta.unsigned_abs())
        ),
        None => "未获得读数".into(),
    }
}

fn batch_row(ui: &mut Ui<'_>, batch: &Batch) -> bool {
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
                .hover(|s| s.bg(PALE))
                .children_with_response(|ui| {
                    tile(
                        ui,
                        if success {
                            Icon::ClipboardCheck
                        } else {
                            Icon::Info
                        },
                        if success { GREEN } else { OCHRE },
                        PAPER,
                        34,
                    );
                    ui.column().w_fill().gap(3).children(|ui| {
                        ui.text(local_date_time(batch.at)).font_semibold();
                        let mut summary = format!(
                            "已回收 {} 项 · 永久删除 {} 项",
                            batch.moved.items, batch.deleted.items
                        );
                        if incomplete > 0 {
                            summary.push_str(&format!(" · {} 项未完成", incomplete));
                        }
                        ui.text(summary).text_sm().muted().truncate();
                    });
                    ui.column().items_end().gap(3).children(|ui| {
                        ui.text(format!("处理 {}", format_bytes(bytes)))
                            .font_semibold()
                            .text_color(GREEN);
                        if let Some(delta) = batch.space_change {
                            ui.text(format!("可用空间 {}", space_label(Some(delta))))
                                .text_sm()
                                .muted()
                                .tooltip("该批次操作期间，受影响本地磁盘的可用空间变化");
                        }
                    });
                    open = ui
                        .button("批次详情")
                        .small()
                        .ghost()
                        .icon(Icon::ChevronRight)
                        .icon_only()
                        .tooltip("批次详情")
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

fn stat(ui: &mut Ui<'_>, icon: Icon, label: &str, bytes: u64, hint: &str, color: Color) {
    ui.column()
        .w_fill()
        .px(14)
        .py(10)
        .gap(3)
        .rounded(10)
        .border(1, LINE)
        .bg(SURFACE)
        .children(|ui| {
            ui.row().items_center().gap(7).children(|ui| {
                ui.icon(icon).size(15).text_color(color);
                ui.text(label).text_sm().font_medium();
            });
            ui.text(format_bytes(bytes))
                .font_bold()
                .text_size(21)
                .text_color(INK);
            ui.text(hint).muted().text_sm();
        });
}
