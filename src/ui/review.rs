use super::*;

struct Selected<'a> {
    name: &'a str,
    path: &'a Path,
    bytes: u64,
    source: &'a str,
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
                        source: lang.ai_tool(a.tool),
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
                        name: if split {
                            g.path.file_name().and_then(|s| s.to_str()).unwrap_or(title)
                        } else {
                            title
                        },
                        path: &g.path,
                        bytes: g.size_bytes,
                        source: if split { title } else { &g.ecosystem },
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
        let items = self.selection();
        let bytes: u64 = items.iter().map(|i| i.bytes).sum();
        let count = items.len();
        let mut remove = None;
        let mut detail = None;
        let mut clear = false;
        let mut browse = false;
        let all_failed = self.all_selected_failed();
        ui.column().fill().p(24).gap(14).children(|ui| {
            ui.heading(Tab::Queue.label(lang))
                .text_size(25)
                .text_color(pal.ink);
            if items.is_empty() {
                empty(
                    ui,
                    pal,
                    Icon::ClipboardCheck,
                    lang.t("清单为空", "Queue is Empty"),
                    lang.t(
                        "勾选扫描结果中的文件或目录，即可在这里核对。",
                        "Select files or folders from scan results to review them here.",
                    ),
                );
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
            ui.row()
                .w_fill()
                .px(18)
                .py(14)
                .bg(pal.accent_tint)
                .rounded(12)
                .gap(12)
                .items_center()
                .children(|ui| {
                    ui.icon(Icon::ShieldCheck).text_color(pal.accent);
                    ui.column().w_fill().gap(3).children(|ui| {
                        let summary = if lang.is_en() {
                            format!("{} selected  ·  {}", lang.count_items(count), format_bytes(bytes))
                        } else {
                            format!("已选 {count} 项  ·  {}", format_bytes(bytes))
                        };
                        ui.text(summary).font_bold().text_color(pal.accent);
                        ui.text(lang.t(
                            "移入回收站后仍可恢复。清空系统回收站后，空间才会释放。",
                            "Items moved to Trash can still be restored. Disk space is freed once you empty Trash.",
                        ))
                        .text_sm()
                        .text_color(pal.muted);
                    });
                    clear = ui
                        .button(lang.t("取消全选", "Clear All"))
                        .small()
                        .ghost()
                        .clicked();
                });
            ui.column()
                .fill()
                .bg(pal.surface)
                .border(1, pal.line)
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
                                            .aria_label(i.name)
                                            .changed()
                                        {
                                            remove = Some(i.path.to_path_buf());
                                        }
                                        ui.column().w_fill().gap(3).children(|ui| {
                                            ui.text(format!("{}  /  {}", i.source, i.name))
                                                .font_semibold()
                                                .text_color(pal.ink)
                                                .truncate();
                                            ui.text(i.path.display())
                                                .mono()
                                                .text_sm()
                                                .text_color(pal.muted)
                                                .truncate()
                                                .tooltip(i.path.display());
                                            if let Some(msg) = reason {
                                                let prefix = lang.t("回收失败", "Trash failed");
                                                ui.text(format!("{prefix} · {msg}"))
                                                    .text_sm()
                                                    .text_color(pal.ochre)
                                                    .truncate()
                                                    .tooltip(msg);
                                            }
                                        });
                                        ui.text(format_bytes(i.bytes))
                                            .font_medium()
                                            .text_color(pal.ink);
                                        if ui.button(lang.t("复制路径", "Copy Path")).icon(Icon::Copy).icon_only().ghost().small()
                                            .tooltip(lang.t("复制完整路径", "Copy full path")).clicked() {
                                            ui.copy_text(i.path.to_string_lossy().as_ref());
                                        }
                                        if ui
                                            .button(lang.t("查看完整路径", "Full Path"))
                                            .icon(Icon::Info)
                                            .icon_only()
                                            .ghost()
                                            .small()
                                            .tooltip(lang.t("查看完整路径", "Inspect full path"))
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
                .px(24)
                .py(12)
                .bg(pal.surface)
                .gap(10)
                .items_center()
                .children(|ui| {
                    ui.text(if all_failed {
                        lang.t(
                            "所选项目上一次回收失败",
                            "Previous attempt to move these items to Trash failed",
                        )
                    } else {
                        lang.t("逐项核对后再继续", "Review each path before continuing")
                    })
                    .text_sm()
                    .text_color(pal.muted);
                    ui.spacer();
                    if all_failed
                        && ui
                            .button(lang.t("永久删除…", "Delete Permanently…"))
                            .outline()
                            .clicked()
                    {
                        ui.open_dialog("permanent");
                    }
                    if ui
                        .button(if all_failed {
                            lang.t("重试移入回收站", "Retry Move to Trash")
                        } else {
                            lang.t("移入回收站", "Move to Trash")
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
        if ui.is_dialog_open("replace-selection")
            && ui
                .alert_dialog(
                    "replace-selection",
                    lang.t("重新扫描并更新清单？", "Rescan and Replace Queue?"),
                )
                .description(if lang.is_en() {
                    format!(
                        "{} currently selected will be cleared after the new scan completes.",
                        lang.count_items(self.checked_paths.len())
                    )
                } else {
                    format!(
                        "新扫描完成后，当前勾选的 {} 项将从清单移除。",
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

#[cfg(test)]
mod tests {
    use super::*;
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
