use super::*;
use crate::model::{AiToolKind, DetectedAgent};
use crate::scanner::english_agent_reason;

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum Page {
    #[default]
    Tools,
    Files(Option<AiToolKind>),
}

#[derive(Default)]
pub(super) struct AiView {
    page: Page,
    focus_target: Option<Page>,
}

impl AiView {
    pub(super) fn tool(&self) -> Option<AiToolKind> {
        match self.page {
            Page::Files(tool) => tool,
            Page::Tools => None,
        }
    }
}

#[derive(Default)]
struct Usage {
    items: usize,
    files: u64,
    bytes: u64,
    selected: usize,
}

impl SweeperApp {
    pub(super) fn ai_browser(&mut self, ui: &mut Ui<'_>, scanned: bool) {
        let lang = self.prefs.lang;
        let pal = self.palette();
        if !scanned {
            empty(
                ui,
                pal,
                Icon::Sparkle,
                lang.t("检测本机 AI 工具", "Discover local AI tools"),
                lang.t(
                    "检查应用、命令行工具和已知数据目录。",
                    "Checking applications, command-line tools and known data locations.",
                ),
            );
            return;
        }
        let Some(snap) = &self.snapshot else { return };
        let agents = &snap.detected_agents;
        let mut usage: HashMap<_, Usage> = HashMap::new();
        for item in &snap.ai_temps {
            let count = usage.entry(item.tool).or_default();
            count.items += 1;
            count.bytes = count.bytes.saturating_add(item.size_bytes);
            count.files = count.files.saturating_add(item.file_count);
            count.selected += usize::from(self.checked_paths.contains(&item.path));
        }
        let mut sorted: Vec<_> = agents.iter().collect();
        sorted.sort_by_key(|a| {
            (
                !usage.contains_key(&a.tool),
                std::cmp::Reverse(usage.get(&a.tool).map_or(0, |u| u.bytes)),
                a.tool.label(),
            )
        });

        if self
            .ai_view
            .tool()
            .is_some_and(|t| !agents.iter().any(|a| a.tool == t))
        {
            self.ai_view.page = Page::Tools;
            self.browse.clear_ai_search();
        }
        let mut next = self.ai_view.page;
        let mut focus = self.ai_view.focus_target.take();
        match self.ai_view.page {
            Page::Tools => {
                if agents.is_empty() {
                    empty(
                        ui,
                        pal,
                        Icon::Search,
                        lang.t("未检测到支持的 AI 工具", "No supported AI tools detected"),
                        "Codex · Claude · Gemini · Cursor · Windsurf · Antigravity",
                    );
                    return;
                }
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    ui.heading(lang.t("已检测工具", "Detected tools"))
                        .text_size(16)
                        .text_color(pal.ink);
                    ui.text(agents.len()).text_color(pal.muted);
                    ui.spacer();
                    let all = ui
                        .button(lang.t("查看全部候选", "All candidates"))
                        .small()
                        .outline()
                        .icon_end(Icon::ArrowRight)
                        .disabled(snap.ai_temps.is_empty())
                        .response();
                    if focus == Some(Page::Files(None)) {
                        ui.focus(&all);
                    }
                    if all.clicked() {
                        next = Page::Files(None);
                    }
                });
                ui.column()
                    .fill()
                    .max_h((sorted.len() * 66 + 2) as i32)
                    .bg(pal.surface)
                    .border(1, pal.line)
                    .rounded(10)
                    .overflow_hidden()
                    .children(|ui| {
                        let list = ui
                            .list(sorted.len())
                            .fill()
                            .row_height(66)
                            .show(|ui, index| {
                                let agent = sorted[index];
                                let blank = Usage::default();
                                let page = Page::Files(Some(agent.tool));
                                let restore = focus == Some(page);
                                if ui.key(agent.tool, |ui| {
                                    tool_row(
                                        ui,
                                        pal,
                                        lang,
                                        agent,
                                        usage.get(&agent.tool).unwrap_or(&blank),
                                        restore,
                                    )
                                }) {
                                    next = page;
                                }
                                if restore {
                                    focus = None;
                                }
                            });
                        if let Some(Page::Files(Some(tool))) = focus
                            && let Some(i) = sorted.iter().position(|a| a.tool == tool)
                        {
                            ui.scroll_to_row(&list, i);
                            self.ai_view.focus_target = focus;
                        }
                    });
            }
            Page::Files(tool) => {
                let mut scope = tool;
                ui.row().w_fill().gap(7).items_center().children(|ui| {
                    let back = ui
                        .button(lang.t("工具列表", "Tools"))
                        .small()
                        .ghost()
                        .icon(Icon::ArrowLeft)
                        .aria_label(lang.t("返回工具列表", "Back to tools"))
                        .response();
                    if focus == Some(Page::Tools) {
                        ui.focus(&back);
                    }
                    if back.clicked() {
                        next = Page::Tools;
                    }
                    ui.column().size(1, 16).bg(pal.line).children(|_| {});
                    let mut options = vec![(None, lang.t("全部工具", "All tools"))];
                    options.extend(sorted.iter().map(|a| (Some(a.tool), lang.ai_tool(a.tool))));
                    if ui
                        .select(&mut scope, &options)
                        .small()
                        .w(142)
                        .aria_label(lang.t("切换工具", "Switch tool"))
                        .changed()
                    {
                        next = Page::Files(scope);
                    }
                    ui.spacer();
                    if tool.is_some()
                        && ui
                            .button(lang.t("检测依据", "Detection evidence"))
                            .small()
                            .outline()
                            .icon(Icon::Info)
                            .clicked()
                    {
                        ui.open_dialog("agent-evidence");
                    }
                });
                let has_files = tool.map_or(!snap.ai_temps.is_empty(), |t| usage.contains_key(&t));
                if has_files {
                    results::results(ui, self);
                } else {
                    let title = match tool {
                        Some(t) if lang.is_en() => format!("No eligible {} files", lang.ai_tool(t)),
                        Some(t) => format!("{} 暂无可清理文件", lang.ai_tool(t)),
                        None => lang
                            .t("暂无可清理的 AI 文件", "No eligible AI files")
                            .into(),
                    };
                    ui.column().fill().center().px(24).gap(10).children(|ui| {
                        tile(ui, Icon::ClipboardCheck, pal.accent, pal.accent_tint, 40);
                        ui.heading(&title)
                            .w_fill()
                            .text_align(cpui::Align::Center)
                            .text_size(18)
                            .text_color(pal.ink);
                        ui.column().w_fill().max_w(430).children(|ui| {
                            ui.text(lang.t("缓存和任务文件须来源明确，并且至少 24 小时未修改。",
                                "Only known caches and task files left unchanged for at least 24 hours are eligible."))
                                .w_fill().text_align(cpui::Align::Center).text_color(pal.muted);
                        });
                    });
                }
            }
        }
        if next != self.ai_view.page {
            self.browse.clear_ai_search();
            if self.ai_view.page == Page::Tools || next == Page::Tools {
                self.ai_view.focus_target = Some(self.ai_view.page);
            }
            self.ai_view.page = next;
            ui.request_repaint();
        }
        if ui.is_dialog_open("agent-evidence") {
            if let Some(agent) = self.snapshot.as_ref().and_then(|s| {
                s.detected_agents
                    .iter()
                    .find(|a| Some(a.tool) == self.ai_view.tool())
            }) {
                evidence_dialog(ui, pal, lang, agent);
            } else {
                ui.close_dialog("agent-evidence");
            }
        }
    }
}

fn tool_row(
    ui: &mut Ui<'_>,
    pal: Palette,
    lang: Lang,
    agent: &DetectedAgent,
    usage: &Usage,
    restore: bool,
) -> bool {
    let name = lang.ai_tool(agent.tool);
    let detection = detection_types(agent, lang);
    let summary = format!(
        "{} · {}",
        lang.count_items(usage.items),
        lang.count_files(usage.files)
    );
    let (row, action) = ui.column().fill().children(|ui| {
        let (action, row) = ui
            .row()
            .w_fill()
            .h(65)
            .px(12)
            .gap(11)
            .items_center()
            .hover(|s| s.bg(pal.paper))
            .children_with_response(|ui| {
                tile(ui, Icon::Terminal, pal.blue, pal.blue_tint, 32);
                ui.column().w_fill().gap(3).children(|ui| {
                    ui.text(name)
                        .font_semibold()
                        .text_size(15)
                        .text_color(pal.ink);
                    ui.text(&detection)
                        .w_fill()
                        .truncate()
                        .tooltip(&detection)
                        .text_size(12)
                        .text_color(pal.muted);
                });
                ui.column().items_end().gap(3).children(|ui| {
                    if usage.items == 0 {
                        ui.text(lang.t("暂无候选", "No candidates"))
                            .text_sm()
                            .text_color(pal.muted);
                    } else {
                        ui.text(format_bytes(usage.bytes))
                            .font_semibold()
                            .text_color(pal.ink);
                        let text = if usage.selected == 0 {
                            summary
                        } else if lang.is_en() {
                            format!("{summary} · {} selected", usage.selected)
                        } else {
                            format!("{summary} · 已选 {} 项", usage.selected)
                        };
                        ui.text(text).text_sm().text_color(if usage.selected > 0 {
                            pal.accent
                        } else {
                            pal.muted
                        });
                    }
                });
                let label = format!("{} · {name}", lang.t("查看工具", "Open tool"));
                ui.button(&label)
                    .small()
                    .ghost()
                    .icon(Icon::ChevronRight)
                    .icon_only()
                    .aria_label(&label)
                    .tooltip(&label)
                    .response()
            });
        ui.separator();
        (row, action)
    });
    if restore {
        ui.focus(&action);
    }
    if row.hovered() {
        ui.set_cursor(cpui::CursorIcon::Pointer);
    }
    row.clicked() || action.clicked()
}

fn reason(kind: &str, lang: Lang) -> &str {
    if lang.is_en() {
        english_agent_reason(kind)
    } else {
        kind
    }
}

fn detection_types(agent: &DetectedAgent, lang: Lang) -> String {
    let mut kinds = Vec::new();
    for evidence in &agent.evidence {
        let kind = reason(evidence.kind, lang);
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    kinds.join(" · ")
}

fn evidence_dialog(ui: &mut Ui<'_>, pal: Palette, lang: Lang, agent: &DetectedAgent) {
    let title = format!(
        "{} · {}",
        lang.ai_tool(agent.tool),
        lang.t("检测依据", "Detection evidence")
    );
    ui.dialog("agent-evidence").title(&title).children(|ui| {
        ui.text(lang.t("本次扫描通过以下位置识别工具。清理清单只包含你勾选的候选。",
            "These locations identified the tool during the scan. Only selected candidates enter the review queue."))
            .w_fill().text_color(pal.muted);
        ui.scroll().w_fill().h((agent.evidence.len() * 62).clamp(74, 248) as i32).gap(8).children(|ui| {
            for evidence in &agent.evidence {
                let path = evidence.path.display().to_string();
                ui.column().w_fill().gap(4).py(4).children(|ui| {
                    ui.text(reason(evidence.kind, lang)).font_medium().text_color(pal.ink);
                    ui.text(&path).w_fill().mono().text_size(12).selectable().text_color(pal.muted);
                });
            }
        });
        ui.row().w_fill().justify_end().children(|ui| {
            if ui.button(lang.t("完成", "Done")).primary().clicked() { ui.close_dialog("agent-evidence"); }
        });
    });
}
