use super::*;

struct Selected<'a> {
    name: &'a str,
    path: &'a Path,
    bytes: u64,
    source: &'a str,
}

impl SweeperApp {
    fn selection(&self) -> Vec<Selected<'_>> {
        let mut items = Vec::with_capacity(self.checked_paths.len());
        if let Some(s) = &self.snapshot {
            for p in &s.projects {
                for a in &p.artifacts {
                    if self.checked_paths.contains(&a.path) {
                        items.push(Selected {
                            name: &a.relative_label,
                            path: &a.path,
                            bytes: a.size_bytes,
                            source: &p.name,
                        });
                    }
                }
            }
            for a in &s.ai_temps {
                if self.checked_paths.contains(&a.path) {
                    items.push(Selected {
                        name: &a.name,
                        path: &a.path,
                        bytes: a.size_bytes,
                        source: a.tool.label(),
                    });
                }
            }
            for g in &s.global_caches {
                if self.checked_paths.contains(&g.path) {
                    items.push(Selected {
                        name: &g.name,
                        path: &g.path,
                        bytes: g.size_bytes,
                        source: &g.ecosystem,
                    });
                }
            }
        }
        items.sort_unstable_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(b.path)));
        items
    }

    pub(super) fn browse_view(&mut self, ui: &mut Ui<'_>) {
        self.category_body(ui);
        let bytes: u64 = self.selection().iter().map(|i| i.bytes).sum();
        ui.separator();
        ui.row()
            .px(22)
            .py(12)
            .w_fill()
            .items_center()
            .bg(SURFACE)
            .gap(10)
            .children(|ui| {
                ui.icon(Icon::ClipboardCheck).size(18).text_color(GREEN);
                ui.text(format!("已选 {} 项", self.checked_paths.len()))
                    .font_semibold();
                ui.text(format_bytes(bytes)).text_color(MUTED);
                ui.spacer();
                if ui
                    .button("查看清单")
                    .icon_end(Icon::ArrowRight)
                    .primary()
                    .disabled(self.checked_paths.is_empty())
                    .clicked()
                {
                    self.tab = Tab::Queue;
                }
            });
    }

    pub(super) fn queue(&mut self, ui: &mut Ui<'_>) {
        let items = self.selection();
        let bytes: u64 = items.iter().map(|i| i.bytes).sum();
        let count = items.len();
        let mut remove = None;
        let mut detail = None;
        let mut clear = false;
        let mut browse = false;
        let all_failed = count > 0 && items.iter().all(|i| self.failed.contains_key(i.path));
        ui.column().fill().p(22).gap(14).children(|ui| {
            ui.heading("清理清单").text_size(25);
            if items.is_empty() {
                empty(
                    ui,
                    Icon::ClipboardCheck,
                    "清单为空",
                    "勾选扫描结果中的文件或目录，即可在这里核对。",
                );
                if ui
                    .button(if self.snapshot.is_some() {
                        "浏览扫描结果"
                    } else {
                        "选择扫描位置"
                    })
                    .outline()
                    .clicked()
                {
                    browse = true;
                }
                return;
            }
            ui.row()
                .w_fill()
                .px(18)
                .py(14)
                .bg(PALE)
                .rounded(12)
                .gap(12)
                .items_center()
                .children(|ui| {
                    ui.icon(Icon::ShieldCheck).text_color(GREEN);
                    ui.column().w_fill().gap(3).children(|ui| {
                        ui.text(format!("已选 {count} 项  ·  {}", format_bytes(bytes)))
                            .font_bold()
                            .text_color(GREEN);
                        ui.text("移入回收站后仍可恢复。清空系统回收站后，空间才会释放。")
                            .text_sm()
                            .text_color(MUTED);
                    });
                    clear = ui.button("取消全选").small().ghost().clicked();
                });
            ui.column()
                .fill()
                .bg(SURFACE)
                .border(1, LINE)
                .rounded(12)
                .overflow_hidden()
                .children(|ui| {
                    ui.list(count).row_height(78).fill().show(|ui, index| {
                        let i = &items[index];
                        let reason = self.failed.get(i.path).map(|f| f.reason.as_str());
                        ui.key(i.path, |ui| {
                            ui.column().w_fill().gap(0).children(|ui| {
                                ui.row()
                                    .h(76)
                                    .w_fill()
                                    .px(14)
                                    .gap(10)
                                    .items_center()
                                    .children(|ui| {
                                        let mut selected = true;
                                        if ui
                                            .checkbox(&mut selected, "")
                                            .aria_label(format!("保留 {}", i.name))
                                            .changed()
                                        {
                                            remove = Some(i.path.to_path_buf());
                                        }
                                        ui.column().w_fill().gap(3).children(|ui| {
                                            ui.text(format!("{}  /  {}", i.source, i.name))
                                                .font_semibold()
                                                .truncate();
                                            ui.text(i.path.display())
                                                .mono()
                                                .text_sm()
                                                .muted()
                                                .truncate()
                                                .tooltip(i.path.display());
                                            if let Some(msg) = reason {
                                                ui.text(format!("回收失败 · {msg}"))
                                                    .text_sm()
                                                    .text_color(OCHRE)
                                                    .truncate()
                                                    .tooltip(msg);
                                            }
                                        });
                                        ui.text(format_bytes(i.bytes)).font_medium();
                                        if ui
                                            .button("查看完整路径")
                                            .icon(Icon::Info)
                                            .icon_only()
                                            .ghost()
                                            .small()
                                            .tooltip("查看完整路径")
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
        if count > 0 {
            ui.separator();
            ui.row()
                .w_fill()
                .px(22)
                .py(12)
                .bg(SURFACE)
                .gap(10)
                .items_center()
                .children(|ui| {
                    ui.text(if all_failed {
                        "所选项目上一次回收失败"
                    } else {
                        "逐项核对后再继续"
                    })
                    .text_sm()
                    .muted();
                    ui.spacer();
                    if all_failed && ui.button("永久删除…").outline().clicked() {
                        ui.open_dialog("permanent");
                    }
                    if ui
                        .button(if all_failed {
                            "重试移入回收站"
                        } else {
                            "移入回收站"
                        })
                        .primary()
                        .icon(Icon::Trash)
                        .clicked()
                    {
                        ui.open_dialog("trash");
                    }
                });
        }
        if let Some(path) = remove {
            self.checked_paths.remove(&path);
        }
        if clear {
            self.checked_paths.clear();
        }
        if browse {
            self.tab = if self.snapshot.is_some() {
                Tab::Projects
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
        if ui.is_dialog_open("replace-selection")
            && ui
                .alert_dialog("replace-selection", "重新扫描并更新清单？")
                .description(format!(
                    "新扫描完成后，当前勾选的 {} 项将从清单移除。",
                    self.checked_paths.len()
                ))
                .cancel("保留清单")
                .confirm("开始扫描")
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
                    "将所选项目移入回收站？"
                } else {
                    "永久删除这些回收失败的项目？"
                },
            );
            let confirmed = if job == Job::Trash {
                dialog
                    .description(format!(
                        "共 {count} 项，合计 {}。之后可以从系统回收站恢复。",
                        format_bytes(total)
                    ))
                    .cancel("返回清单")
                    .confirm("确认移入")
                    .confirmed()
            } else {
                dialog
                    .description(format!(
                        "{count} 项 · {}。将再次尝试回收。若仍失败，将永久删除，无法从回收站恢复。",
                        format_bytes(total)
                    ))
                    .cancel("保留文件")
                    .confirm("确认永久删除")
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
                        .aria_label("完整信息");
                    ui.row().w_fill().justify_end().gap(8).children(|ui| {
                        if ui.button("复制").icon(Icon::Copy).outline().clicked() {
                            ui.copy_text(detail.as_str());
                        }
                        if ui.button("完成").primary().clicked() {
                            ui.close_dialog("detail");
                        }
                    });
                });
            });
        }
    }
}
