use super::i18n::Lang;
use super::visual::{Palette, empty, tile};
use crate::model::{CleanupImpactKind, CleanupTier, GlobalCacheEntry, ScanSnapshot, format_bytes};
use crate::scanner::global::{CacheLanguage, DetectedTool, Rule, rule_for};
use cpui::{Color, CursorIcon, IconName as Icon, Ui};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;

pub(super) fn title(rule: &Rule, lang: Lang) -> &'static str {
    lang.t(rule.name, rule.english_name)
}

pub(super) fn purpose(rule: &Rule, lang: Lang) -> &'static str {
    lang.t(rule.purpose[0], rule.purpose[1])
}

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Hash)]
enum Family {
    Known(CacheLanguage),
    Other,
}

impl Family {
    fn label(self, lang: Lang) -> &'static str {
        match self {
            Self::Known(family) => family.label(lang.is_en()),
            Self::Other => lang.t("其他工具链", "Other Toolchains"),
        }
    }
}

struct Entry<'a> {
    cache: &'a GlobalCacheEntry,
    rule: Option<&'static Rule>,
}

impl Entry<'_> {
    fn source(&self, lang: Lang) -> &str {
        self.rule
            .map(|r| title(r, lang))
            .unwrap_or(&self.cache.name)
    }

    fn tool(&self) -> &str {
        self.rule.map(|r| r.tool).unwrap_or(&self.cache.ecosystem)
    }

    fn group_key(&self) -> String {
        format!(
            "{}::{}::{}",
            self.tool(),
            self.cache.name,
            if self.cache.inspect_only() { "ro" } else { "rw" }
        )
    }
}

#[derive(Default)]
struct Group<'a> {
    entries: Vec<Entry<'a>>,
    tools: BTreeSet<&'a str>,
    bytes: u64,
    safe_bytes: u64,
    hot_bytes: u64,
    inspect_bytes: u64,
    files: u64,
}

struct RuleGroup<'a> {
    key: String,
    title: String,
    purpose: String,
    safe_command: Option<&'static str>,
    read_only: bool,
    safe_bytes: u64,
    hot_bytes: u64,
    bytes: u64,
    files: u64,
    entries: Vec<&'a Entry<'a>>,
}

fn groups(snapshot: &ScanSnapshot) -> Vec<(Family, Group<'_>)> {
    let mut families: BTreeMap<Family, Group<'_>> = BTreeMap::new();
    for cache in &snapshot.global_caches {
        let rule = rule_for(&cache.name);
        let family = rule
            .map(|r| Family::Known(r.language))
            .unwrap_or(Family::Other);
        let group = families.entry(family).or_default();
        group
            .tools
            .insert(rule.map(|r| r.tool).unwrap_or(&cache.ecosystem));
        group.bytes = group.bytes.saturating_add(cache.size_bytes);
        group.files = group.files.saturating_add(cache.file_count);
        if cache.inspect_only() {
            group.inspect_bytes = group.inspect_bytes.saturating_add(cache.size_bytes);
        } else if cache.is_auto_selectable() {
            group.safe_bytes = group.safe_bytes.saturating_add(cache.size_bytes);
        } else {
            group.hot_bytes = group.hot_bytes.saturating_add(cache.size_bytes);
        }
        group.entries.push(Entry { cache, rule });
    }
    let mut groups: Vec<_> = families.into_iter().collect();
    groups.sort_by(|(a, ga), (b, gb)| gb.bytes.cmp(&ga.bytes).then_with(|| a.cmp(b)));
    groups
}

#[derive(Default)]
pub(super) struct Browser {
    family: Option<Family>,
    tool: String,
    query: String,
    sort_by_name: bool,
    expanded: HashSet<String>,
    initialized: bool,
}

type Inspection = (String, PathBuf, String);

impl Browser {
    fn select(&mut self, family: Option<Family>) {
        self.family = family;
        self.tool.clear();
        self.query.clear();
        self.sort_by_name = false;
        self.expanded.clear();
        self.initialized = false;
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui<'_>,
        pal: Palette,
        lang: Lang,
        snap: &ScanSnapshot,
        checked: &mut HashSet<PathBuf>,
    ) -> Option<Inspection> {
        let groups = groups(snap);
        if groups.is_empty() {
            self.select(None);
            if snap.detected_dev_tools.is_empty() {
                empty(
                    ui,
                    pal,
                    Icon::Database,
                    lang.t("没有可计量的开发缓存", "No Measured Dev Caches"),
                    lang.t(
                        "构建项目或下载依赖后可重新扫描。",
                        "Rescan after building a project or downloading dependencies.",
                    ),
                );
            } else {
                ui.text(lang.t(
                    "已识别工具，暂无可计量的缓存项。",
                    "Tools were detected, but there are no measured cache items.",
                ))
                .text_color(pal.muted);
                let tools = snap.detected_dev_tools.iter().collect::<Vec<_>>();
                status_list(ui, pal, lang, &tools);
            }
            return None;
        }
        if let Some(index) = groups.iter().position(|(key, _)| Some(*key) == self.family) {
            return self.folders(ui, pal, lang, &groups, index, checked);
        }
        self.family = None;
        let others: Vec<_> = snap
            .detected_dev_tools
            .iter()
            .filter(|tool| {
                tool.unavailable
                    || !groups.iter().any(|(family, group)| {
                        *family == Family::Known(tool.language) && group.tools.contains(tool.tool)
                    })
            })
            .collect();
        if let Some(family) = overview(ui, pal, lang, &groups, &others) {
            self.select(Some(family));
        }
        None
    }

    fn folders(
        &mut self,
        ui: &mut Ui<'_>,
        pal: Palette,
        lang: Lang,
        families: &[(Family, Group<'_>)],
        index: usize,
        checked: &mut HashSet<PathBuf>,
    ) -> Option<Inspection> {
        let (family, group) = &families[index];
        let mut current = *family;
        let options: Vec<_> = families
            .iter()
            .map(|(key, _)| (*key, key.label(lang)))
            .collect();
        let mut back = false;
        let narrow = ui.available_width() < 640.;
        ui.row().w_fill().items_center().gap(6).children(|ui| {
            back = ui
                .button(lang.t("占用总览", "Storage Overview"))
                .icon(Icon::ChevronLeft)
                .small()
                .ghost()
                .clicked();
            ui.icon(Icon::ChevronRight).size(12).text_color(pal.muted);
            ui.select(&mut current, &options)
                .w(if narrow { 150 } else { 190 })
                .aria_label(lang.t("切换语言或生态", "Switch Language or Ecosystem"));
            ui.spacer();
            ui.text(format_bytes(group.bytes))
                .mono()
                .font_semibold()
                .text_color(pal.ink);
            if !narrow {
                ui.text(format!("· {}", lang.count_files(group.files)))
                    .text_sm()
                    .text_color(pal.muted);
            }
        });
        if back || current != *family {
            self.select(if back { None } else { Some(current) });
            ui.request_repaint();
            return None;
        }
        if !self.tool.is_empty() && !group.tools.contains(self.tool.as_str()) {
            self.tool.clear();
        }
        let mut tools = vec![(String::new(), lang.t("全部工具", "All Tools"))];
        tools.extend(group.tools.iter().map(|&tool| (tool.to_owned(), tool)));
        let mut changed = false;
        ui.row().w_fill().items_center().gap(6).children(|ui| {
            let hint = lang.t("搜索目录、缓存或路径", "Search folders, caches or paths");
            changed |= ui
                .text_input(&mut self.query)
                .icon(Icon::Search)
                .clearable()
                .placeholder(hint)
                .aria_label(hint)
                .changed();
            changed |= ui
                .select(&mut self.tool, &tools)
                .w(if narrow { 104 } else { 138 })
                .aria_label(lang.t("筛选工具", "Filter Tools"))
                .changed();
            changed |= ui
                .select(
                    &mut self.sort_by_name,
                    &[
                        (false, lang.t("占用最大", "Largest First")),
                        (true, lang.t("按名称", "By Name")),
                    ],
                )
                .w(if narrow { 104 } else { 119 })
                .aria_label(lang.t("目录排序", "Folder Order"))
                .changed();
        });

        let needle = self.query.trim().to_lowercase();
        let mut matches: Vec<&Entry<'_>> = group
            .entries
            .iter()
            .filter(|e| {
                (self.tool.is_empty() || e.tool() == self.tool)
                    && (needle.is_empty()
                        || e.cache
                            .path
                            .to_string_lossy()
                            .to_lowercase()
                            .contains(&needle)
                        || e.source(lang).to_lowercase().contains(&needle)
                        || e.tool().to_lowercase().contains(&needle))
            })
            .collect();
        matches.sort_unstable_by(|a, b| {
            let (a, b) = (a.cache, b.cache);
            if self.sort_by_name {
                a.path.file_name().cmp(&b.path.file_name())
            } else {
                b.size_bytes.cmp(&a.size_bytes)
            }
            .then_with(|| a.path.cmp(&b.path))
        });

        // Group entries by (Tool, Cache Rule, ReadOnly) into collapsible tree sections
        let mut by_rule: BTreeMap<String, RuleGroup<'_>> = BTreeMap::new();
        for entry in &matches {
            let key = entry.group_key();
            let rg = by_rule.entry(key.clone()).or_insert_with(|| {
                let reason = if entry.cache.custom_location {
                    lang.t(
                        "自定义环境变量位置，受保护仅查看。",
                        "Custom environment override; protected inspect-only.",
                    )
                    .to_owned()
                } else if let Some(r) = entry.rule {
                    purpose(r, lang).to_owned()
                } else {
                    entry.source(lang).to_owned()
                };
                RuleGroup {
                    key,
                    title: entry.source(lang).to_owned(),
                    purpose: reason,
                    safe_command: entry.rule.and_then(|r| r.safe_command),
                    read_only: entry.cache.inspect_only(),
                    safe_bytes: 0,
                    hot_bytes: 0,
                    bytes: 0,
                    files: 0,
                    entries: Vec::new(),
                }
            });
            rg.bytes = rg.bytes.saturating_add(entry.cache.size_bytes);
            rg.files = rg.files.saturating_add(entry.cache.file_count);
            if !entry.cache.inspect_only() {
                if entry.cache.is_auto_selectable() {
                    rg.safe_bytes = rg.safe_bytes.saturating_add(entry.cache.size_bytes);
                } else {
                    rg.hot_bytes = rg.hot_bytes.saturating_add(entry.cache.size_bytes);
                }
            }
            rg.entries.push(entry);
        }
        let mut rule_groups: Vec<RuleGroup<'_>> = by_rule.into_values().collect();
        rule_groups.sort_by(|a, b| {
            a.read_only
                .cmp(&b.read_only)
                .then_with(|| b.bytes.cmp(&a.bytes))
                .then_with(|| a.title.cmp(&b.title))
        });

        if !self.initialized {
            if rule_groups.len() <= 3 {
                for rg in &rule_groups {
                    self.expanded.insert(rg.key.clone());
                }
            } else if let Some(first) = rule_groups.first() {
                self.expanded.insert(first.key.clone());
            }
            self.initialized = true;
        }
        if changed && !needle.is_empty() {
            for rg in &rule_groups {
                self.expanded.insert(rg.key.clone());
            }
        }

        let shown_bytes = matches.iter().map(|e| e.cache.size_bytes).sum::<u64>();
        let inspect_bytes = matches
            .iter()
            .filter(|e| e.cache.inspect_only())
            .map(|e| e.cache.size_bytes)
            .sum::<u64>();
        let selectable_paths: Vec<PathBuf> = matches
            .iter()
            .filter(|e| !e.cache.inspect_only())
            .map(|e| e.cache.path.clone())
            .collect();

        let mut inspect = None;
        ui.column()
            .fill()
            .bg(pal.surface)
            .border(1, pal.line)
            .rounded(12)
            .overflow_hidden()
            .children(|ui| {
                ui.row()
                    .h(40)
                    .w_fill()
                    .items_center()
                    .px(14)
                    .gap(8)
                    .children(|ui| {
                        ui.text(if lang.is_en() {
                            format!(
                                "{} groups · {} items",
                                rule_groups.len(),
                                matches.len()
                            )
                        } else {
                            format!("{} 类缓存 · {} 项", rule_groups.len(), matches.len())
                        })
                        .text_size(12.5)
                        .font_semibold()
                        .text_color(pal.ink);
                        if shown_bytes > inspect_bytes {
                            ui.text(format!(
                                "{} {}",
                                lang.t("可选清理", "Cleanable"),
                                format_bytes(shown_bytes.saturating_sub(inspect_bytes))
                            ))
                            .text_size(12)
                            .text_color(pal.accent);
                        }
                        if inspect_bytes > 0 {
                            ui.text(format!(
                                "{} {}",
                                lang.t("受保护仅查看", "Protected"),
                                format_bytes(inspect_bytes)
                            ))
                            .text_size(12)
                            .text_color(pal.ochre);
                        }
                        ui.spacer();
                        let more = ui
                            .button(lang.t("批量操作", "Actions"))
                            .small()
                            .ghost()
                            .icon_end(Icon::ChevronDown)
                            .disabled(rule_groups.is_empty())
                            .response();
                        ui.dropdown_menu(&more).children(|ui| {
                            if ui
                                .menu_item(lang.t("展开全部缓存组", "Expand All Groups"))
                                .clicked()
                            {
                                for rg in &rule_groups {
                                    self.expanded.insert(rg.key.clone());
                                }
                            }
                            if ui
                                .menu_item(lang.t("折叠全部缓存组", "Collapse All"))
                                .clicked()
                            {
                                self.expanded.clear();
                            }
                            if !selectable_paths.is_empty() {
                                ui.menu_separator();
                                let all_selected =
                                    selectable_paths.iter().all(|p| checked.contains(p));
                                if ui
                                    .menu_item(lang.t(
                                        "勾选当前全部可清理项",
                                        "Select All Cleanable Items",
                                    ))
                                    .disabled(all_selected)
                                    .clicked()
                                {
                                    checked.extend(selectable_paths.iter().cloned());
                                }
                            }
                        });
                    });
                ui.separator();
                if rule_groups.is_empty() {
                    ui.column().fill().center().gap(8).children(|ui| {
                        ui.text(lang.t("没有匹配的缓存项", "No Matching Caches"))
                            .text_color(pal.muted);
                        if ui
                            .button(lang.t("清除筛选", "Clear Filters"))
                            .small()
                            .outline()
                            .clicked()
                        {
                            self.tool.clear();
                            self.query.clear();
                        }
                    });
                    return;
                }

                // Flatten tree into (group_idx, Option<child_idx>) rows for virtualized list
                let mut rows: Vec<(usize, Option<usize>)> = Vec::new();
                for (gi, rg) in rule_groups.iter().enumerate() {
                    rows.push((gi, None));
                    if self.expanded.contains(&rg.key) {
                        for ci in 0..rg.entries.len() {
                            rows.push((gi, Some(ci)));
                        }
                    }
                }

                ui.key((*family, self.tool.as_str()), |ui| {
                    let list = ui.list(rows.len()).fill().row_height(72).show(|ui, row| {
                        let (gi, child) = rows[row];
                        let rg = &rule_groups[gi];
                        if let Some(ci) = child {
                            let entry = rg.entries[ci];
                            ui.key(&entry.cache.path, |ui| {
                                if let Some(detail) = entry_row(ui, pal, lang, entry, checked) {
                                    inspect = Some(detail);
                                }
                            });
                        } else {
                            ui.key(&rg.key, |ui| {
                                rule_group_row(ui, pal, lang, rg, &mut self.expanded, checked);
                            });
                        }
                    });
                    if changed {
                        ui.scroll_to_row(&list, 0);
                    }
                });
            });
        inspect
    }
}

fn rule_group_row(
    ui: &mut Ui<'_>,
    pal: Palette,
    lang: Lang,
    rg: &RuleGroup<'_>,
    expanded: &mut HashSet<String>,
    checked: &mut HashSet<PathBuf>,
) {
    let open = expanded.contains(&rg.key);
    let total = rg.entries.len();
    let selected = if rg.read_only {
        0
    } else {
        rg.entries
            .iter()
            .filter(|e| checked.contains(&e.cache.path))
            .count()
    };
    let mut all = !rg.read_only && total > 0 && selected == total;
    let mut used_control = false;

    ui.column().fill().children(|ui| {
        let (_, row) = ui
            .row()
            .h(71)
            .w_fill()
            .px(12)
            .gap(8)
            .items_center()
            .bg(if selected > 0 {
                pal.accent_tint
            } else {
                pal.paper.mix(pal.surface, 0.5)
            })
            .children_with_response(|ui| {
                if rg.read_only {
                    tile(ui, Icon::ShieldCheck, pal.ochre, pal.ochre_tint, 24);
                } else if ui
                    .checkbox(&mut all, "")
                    .indeterminate(selected > 0 && selected < total)
                    .aria_label(&rg.title)
                    .changed()
                {
                    used_control = true;
                    for e in &rg.entries {
                        if all {
                            checked.insert(e.cache.path.clone());
                        } else {
                            checked.remove(&e.cache.path);
                        }
                    }
                }

                let toggle_label = if open {
                    lang.t("折叠缓存组", "Collapse group")
                } else {
                    lang.t("展开缓存组", "Expand group")
                };
                if ui
                    .button(toggle_label)
                    .small()
                    .ghost()
                    .icon(if open {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    })
                    .icon_only()
                    .aria_label(toggle_label)
                    .clicked()
                {
                    used_control = true;
                    if !expanded.remove(&rg.key) {
                        expanded.insert(rg.key.clone());
                    }
                }

                ui.column().w_fill().gap(2).children(|ui| {
                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                        ui.text(&rg.title)
                            .font_semibold()
                            .text_size(13.5)
                            .text_color(pal.ink)
                            .truncate();
                        ui.text(format!("· {}", lang.count_items(total)))
                            .text_size(12)
                            .text_color(pal.muted);
                        if rg.read_only {
                            ui.row()
                                .px(6)
                                .py(1)
                                .rounded(999)
                                .bg(pal.paper)
                                .border(1, pal.line)
                                .children(|ui| {
                                    ui.text(lang.t("受保护 · 仅查看", "Protected · Inspect only"))
                                        .text_size(11)
                                        .font_medium()
                                        .text_color(pal.muted);
                                });
                        } else if rg.safe_bytes > 0 && rg.hot_bytes == 0 {
                            ui.row()
                                .px(6)
                                .py(1)
                                .rounded(999)
                                .bg(pal.accent_tint)
                                .children(|ui| {
                                    ui.text(lang.t("零副作用冷缓存", "Safe cold cache"))
                                        .text_size(11)
                                        .font_medium()
                                        .text_color(pal.accent);
                                });
                        } else if rg.hot_bytes > 0 && rg.safe_bytes == 0 {
                            ui.row()
                                .px(6)
                                .py(1)
                                .rounded(999)
                                .bg(pal.ochre_tint)
                                .children(|ui| {
                                    ui.text(lang.t("活跃热缓存 · 默认保留", "Active hot · Kept by default"))
                                        .text_size(11)
                                        .font_medium()
                                        .text_color(pal.ochre);
                                });
                        } else {
                            ui.row()
                                .px(6)
                                .py(1)
                                .rounded(999)
                                .bg(pal.blue_tint)
                                .children(|ui| {
                                    ui.text(format!(
                                        "{} {} / {} {}",
                                        lang.t("安全", "Safe"),
                                        format_bytes(rg.safe_bytes),
                                        lang.t("活跃", "Hot"),
                                        format_bytes(rg.hot_bytes)
                                    ))
                                    .text_size(11)
                                    .font_medium()
                                    .text_color(pal.blue);
                                });
                        }
                    });
                    ui.text(&rg.purpose)
                        .text_size(11.5)
                        .text_color(pal.muted)
                        .w_fill()
                        .truncate()
                        .tooltip(&rg.purpose);
                });

                if let Some(cmd) = rg.safe_command {
                    ui.row()
                        .px(8)
                        .py(4)
                        .gap(6)
                        .items_center()
                        .rounded(7)
                        .bg(pal.surface)
                        .border(1, pal.line)
                        .children(|ui| {
                            ui.text(cmd)
                                .mono()
                                .text_size(11.5)
                                .text_color(pal.ink);
                            let copy_label = lang.t("复制官方清理命令", "Copy cleanup command");
                            if ui
                                .button(copy_label)
                                .small()
                                .ghost()
                                .icon(Icon::Copy)
                                .icon_only()
                                .tooltip(format!("{copy_label}: {cmd}"))
                                .aria_label(copy_label)
                                .clicked()
                            {
                                used_control = true;
                                ui.copy_text(cmd);
                            }
                        });
                }

                ui.column().w(92).items_end().gap(2).children(|ui| {
                    ui.text(format_bytes(rg.bytes))
                        .mono()
                        .font_semibold()
                        .text_color(pal.ink);
                    ui.text(lang.count_files(rg.files))
                        .text_size(11.5)
                        .text_color(pal.muted);
                });
            });
        if row.hovered() {
            ui.set_cursor(CursorIcon::Pointer);
        }
        if row.clicked() && !used_control && !expanded.remove(&rg.key) {
            expanded.insert(rg.key.clone());
        }
        ui.separator();
    });
}

fn hue(index: usize, pal: Palette) -> Color {
    let accents = if pal.dark {
        [
            0xc89572, 0x68ad9f, 0x85a9dc, 0xbb9fd4, 0x9cac78, 0xd099a5, 0x88b8c5,
        ]
    } else {
        [
            0xa9663f, 0x418b7f, 0x527ea7, 0x8f70a5, 0x78904f, 0xac6c7d, 0x638893,
        ]
    };
    Color::hex(accents[index % accents.len()])
}

fn overview(
    ui: &mut Ui<'_>,
    pal: Palette,
    lang: Lang,
    groups: &[(Family, Group<'_>)],
    others: &[&DetectedTool],
) -> Option<Family> {
    let total_bytes = groups.iter().map(|(_, g)| g.bytes).sum::<u64>();
    let safe_bytes = groups.iter().map(|(_, g)| g.safe_bytes).sum::<u64>();
    let hot_bytes = groups.iter().map(|(_, g)| g.hot_bytes).sum::<u64>();
    let inspect_bytes = groups.iter().map(|(_, g)| g.inspect_bytes).sum::<u64>();
    let files = groups.iter().map(|(_, g)| g.files).sum::<u64>();
    let count = groups.iter().map(|(_, g)| g.entries.len()).sum::<usize>();
    let width = ui.available_width();
    ui.column()
        .w_fill()
        .px(16)
        .py(13)
        .gap(8)
        .bg(pal.surface)
        .border(1, pal.line)
        .rounded(12)
        .children(|ui| {
            ui.row().w_fill().items_center().gap(10).children(|ui| {
                ui.column().w_fill().gap(1).children(|ui| {
                    ui.text(lang.t("缓存总占用", "Cache Footprint"))
                        .text_size(12)
                        .text_color(pal.muted);
                    ui.text(format_bytes(total_bytes))
                        .text_size(26)
                        .font_bold()
                        .text_color(pal.ink);
                });
                ui.column()
                    .w(if width > 665. { 124 } else { 84 })
                    .gap(2)
                    .children(|ui| {
                        ui.text(lang.t("缓存项", "Cache Items"))
                            .text_size(12)
                            .text_color(pal.muted);
                        ui.text(count)
                            .mono()
                            .text_size(17)
                            .font_semibold()
                            .text_color(pal.ink);
                    });
                ui.column()
                    .w(if width > 665. { 134 } else { 95 })
                    .gap(2)
                    .children(|ui| {
                        ui.text(lang.t("文件", "Files"))
                            .text_size(12)
                            .text_color(pal.muted);
                        ui.text(files)
                            .mono()
                            .text_size(17)
                            .font_semibold()
                            .text_color(pal.ink);
                    });
            });
            ui.row().w_fill().gap(14).items_center().children(|ui| {
                ui.text(format!(
                    "{} {}",
                    lang.t("推荐安全清理", "Safe Cold"),
                    format_bytes(safe_bytes)
                ))
                .text_size(12)
                .font_medium()
                .text_color(pal.accent);
                ui.text(format!(
                    "{} {}",
                    lang.t("活跃加速与依赖缓存（默认不选）", "Active Hot (kept by default)"),
                    format_bytes(hot_bytes)
                ))
                .text_size(12)
                .font_medium()
                .text_color(pal.ochre);
                ui.text(format!(
                    "{} {}",
                    lang.t("受保护仅查看", "Protected"),
                    format_bytes(inspect_bytes)
                ))
                .text_size(12)
                .text_color(pal.muted);
            });
            ui.canvas(cpui::Sizing::FILL, 7).paint(|p| {
                let w = p.size().0;
                p.rounded(cpui::Rect::new(0., 0., w, 7.), 3.5, pal.line);
                if total_bytes > 0 {
                    let mut offset = 0u64;
                    for (seg_bytes, color) in [
                        (safe_bytes, pal.accent),
                        (hot_bytes, pal.ochre),
                        (inspect_bytes, pal.muted),
                    ] {
                        if seg_bytes == 0 {
                            continue;
                        }
                        let start = (offset as f64 / total_bytes as f64 * w as f64) as f32;
                        offset = offset.saturating_add(seg_bytes);
                        let end = (offset as f64 / total_bytes as f64 * w as f64) as f32;
                        if end - start > 0.6 {
                            p.rounded(
                                cpui::Rect::new(start, 0., (end - start - 1.).max(0.6), 7.),
                                2.5,
                                color,
                            );
                        }
                    }
                }
            });
        });
    let mut open = None;
    ui.column()
        .fill()
        .bg(pal.surface)
        .border(1, pal.line)
        .rounded(12)
        .overflow_hidden()
        .children(|ui| {
            ui.row()
                .w_fill()
                .h(38)
                .items_center()
                .px(14)
                .gap(8)
                .children(|ui| {
                    ui.text(lang.t("按语言与生态", "Languages & Ecosystems"))
                        .w_fill()
                        .font_semibold()
                        .text_size(13)
                        .text_color(pal.ink);
                    ui.text(lang.t("点击展开目录树与安全清理指引", "Click to expand tree & cleanup options"))
                        .text_size(12)
                        .text_color(pal.muted);
                });
            ui.separator();
            ui.list(groups.len()).row_height(68).fill().show(|ui, i| {
                let (family, g) = &groups[i];
                let label = family.label(lang);
                let action = format!("{} · {label}", lang.t("查看缓存", "Browse Caches"));
                let cleanable = g.bytes.saturating_sub(g.inspect_bytes);
                ui.key(*family, |ui| {
                    ui.column().fill().children(|ui| {
                        let (_, row) = ui
                            .row()
                            .w_fill()
                            .h(67)
                            .items_center()
                            .px(14)
                            .gap(10)
                            .hover(|s| s.bg(pal.paper))
                            .children_with_response(|ui| {
                                ui.column()
                                    .size(5, 26)
                                    .rounded(3)
                                    .bg(hue(i, pal))
                                    .children(|_| {});
                                ui.column().w_fill().gap(3).children(|ui| {
                                    ui.row().items_center().gap(8).children(|ui| {
                                        ui.text(label)
                                            .truncate()
                                            .text_color(pal.ink)
                                            .font_semibold();
                                        if cleanable > 0 {
                                            ui.row()
                                                .px(6)
                                                .py(1)
                                                .rounded(999)
                                                .bg(pal.accent_tint)
                                                .children(|ui| {
                                                    ui.text(format!(
                                                        "{} {}",
                                                        lang.t("可清理", "Cleanable"),
                                                        format_bytes(cleanable)
                                                    ))
                                                    .text_size(11)
                                                    .font_medium()
                                                    .text_color(pal.accent);
                                                });
                                        }
                                        if g.inspect_bytes > 0 {
                                            ui.row()
                                                .px(6)
                                                .py(1)
                                                .rounded(999)
                                                .bg(pal.ochre_tint)
                                                .children(|ui| {
                                                    ui.text(lang.t("受保护", "Protected"))
                                                        .text_size(11)
                                                        .font_medium()
                                                        .text_color(pal.ochre);
                                                });
                                        }
                                    });
                                    let tools =
                                        g.tools.iter().copied().collect::<Vec<_>>().join(" · ");
                                    let subtitle = if width < 660. {
                                        format!(
                                            "{} · {} · {}",
                                            tools,
                                            lang.count_items(g.entries.len()),
                                            lang.count_files(g.files)
                                        )
                                    } else {
                                        tools
                                    };
                                    ui.text(&subtitle)
                                        .tooltip(&subtitle)
                                        .w_fill()
                                        .truncate()
                                        .text_size(12)
                                        .text_color(pal.muted);
                                });
                                if width >= 660. {
                                    ui.column().w(100).gap(3).items_end().children(|ui| {
                                        ui.text(lang.count_items(g.entries.len()))
                                            .text_size(13)
                                            .text_color(pal.ink);
                                        ui.text(lang.count_files(g.files))
                                            .text_size(12)
                                            .text_color(pal.muted);
                                    });
                                }
                                ui.column().w(88).gap(2).items_end().children(|ui| {
                                    ui.text(format_bytes(g.bytes))
                                        .mono()
                                        .font_semibold()
                                        .text_color(pal.ink);
                                    let pct = if total_bytes == 0 {
                                        0.
                                    } else {
                                        100. * g.bytes as f64 / total_bytes as f64
                                    };
                                    ui.text(format!("{pct:.1}%"))
                                        .mono()
                                        .text_size(12)
                                        .text_color(pal.muted);
                                });
                                if ui
                                    .button(&action)
                                    .icon(Icon::ChevronRight)
                                    .icon_only()
                                    .small()
                                    .ghost()
                                    .tooltip(&action)
                                    .aria_label(&action)
                                    .clicked()
                                {
                                    open = Some(*family);
                                }
                            });
                        if row.hovered() {
                            ui.set_cursor(CursorIcon::Pointer);
                        }
                        if row.clicked() {
                            open = Some(*family);
                        }
                        ui.separator();
                    });
                });
            });
        });
    if !others.is_empty() {
        let caption = if lang.is_en() {
            format!("Detection notes · {} tools", others.len())
        } else {
            format!("另有 {} 个工具需查看检测状态", others.len())
        };
        if ui
            .button(&caption)
            .small()
            .ghost()
            .icon(Icon::Info)
            .icon_end(Icon::ChevronRight)
            .clicked()
        {
            ui.open_dialog("dev-detection");
        }
        if ui.is_dialog_open("dev-detection") {
            ui.dialog("dev-detection")
                .title(lang.t("工具检测状态", "Tool Detection Status"))
                .children(|ui| {
                    ui.column()
                        .h(238)
                        .w_fill()
                        .children(|ui| status_list(ui, pal, lang, others));
                    ui.row().w_fill().justify_end().children(|ui| {
                        if ui.button(lang.t("完成", "Done")).primary().clicked() {
                            ui.close_dialog("dev-detection");
                        }
                    });
                });
        }
    }
    open
}

fn entry_row(
    ui: &mut Ui<'_>,
    pal: Palette,
    lang: Lang,
    entry: &Entry<'_>,
    checked: &mut HashSet<PathBuf>,
) -> Option<Inspection> {
    let e = entry.cache;
    let path = &e.path;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let source = entry.source(lang);
    let read_only = e.inspect_only();
    let mut on = !read_only && checked.contains(path);
    let mut check_changed = false;
    let mut details = false;
    let mut used_control = false;
    ui.column().fill().children(|ui| {
        let (_, row) = ui
            .row()
            .h(71)
            .w_fill()
            .pl(42)
            .pr(12)
            .gap(8)
            .items_center()
            .bg(if on { pal.accent_tint } else { pal.surface })
            .children_with_response(|ui| {
                if read_only {
                    ui.icon(Icon::Eye).size(15).text_color(pal.muted);
                } else {
                    check_changed = ui.checkbox(&mut on, "").aria_label(name.as_ref()).changed();
                }
                ui.icon(Icon::Folder).size(15).text_color(pal.muted);
                let (badge_text, badge_color, badge_bg) = match e.impact.tier {
                    CleanupTier::Tier0Protected => (
                        lang.t("受保护", "Protected"),
                        pal.muted,
                        pal.paper,
                    ),
                    CleanupTier::Tier1SafeCold => (
                        lang.t("零副作用", "Zero cost"),
                        pal.accent,
                        pal.accent_tint,
                    ),
                    CleanupTier::Tier2ActiveHotCache => match e.impact.impact_kind {
                        CleanupImpactKind::NetworkRedownload => (
                            lang.t("需重新下载", "Re-download"),
                            pal.blue,
                            pal.blue_tint,
                        ),
                        _ => (lang.t("重编变慢", "Slower rebuild"), pal.ochre, pal.ochre_tint),
                    },
                    CleanupTier::Tier3HighRisk => (
                        lang.t("需确认", "Confirm"),
                        pal.ochre,
                        pal.ochre_tint,
                    ),
                };
                let evidence = e.impact.evidence(lang.is_en());
                ui.column().w_fill().gap(2).children(|ui| {
                    ui.row().w_fill().items_center().gap(6).children(|ui| {
                        ui.text(name.as_ref())
                            .font_medium()
                            .text_color(pal.ink)
                            .truncate()
                            .tooltip(name.as_ref());
                        ui.row()
                            .px(6)
                            .py(1)
                            .rounded(999)
                            .bg(badge_bg)
                            .children(|ui| {
                                ui.text(badge_text)
                                    .text_size(10.5)
                                    .font_medium()
                                    .text_color(badge_color);
                            });
                    });
                    let subtitle = if !evidence.is_empty() {
                        format!("{evidence} · {}", path.display())
                    } else {
                        path.display().to_string()
                    };
                    ui.text(&subtitle)
                        .text_size(11.5)
                        .text_color(pal.muted)
                        .w_fill()
                        .truncate()
                        .tooltip(&subtitle);
                });
                ui.column().w(92).items_end().gap(3).children(|ui| {
                    ui.text(format_bytes(e.size_bytes))
                        .mono()
                        .font_semibold()
                        .text_color(pal.ink);
                    ui.text(lang.count_files(e.file_count))
                        .text_size(12)
                        .text_color(pal.muted);
                });
                #[cfg(target_os = "macos")]
                if ui
                    .button(lang.t("在访达中显示", "Reveal in Finder"))
                    .icon(Icon::FolderOpen)
                    .small()
                    .ghost()
                    .icon_only()
                    .tooltip(lang.t("在访达中显示", "Reveal in Finder"))
                    .clicked()
                {
                    used_control = true;
                    let _ = std::process::Command::new("/usr/bin/open")
                        .arg("-R")
                        .arg(path)
                        .spawn();
                }
                let action = format!("{} · {name}", lang.t("查看详情", "Inspect"));
                details = ui
                    .button(&action)
                    .icon(Icon::Info)
                    .small()
                    .ghost()
                    .icon_only()
                    .aria_label(&action)
                    .tooltip(lang.t("浏览缓存内容和占用", "Inspect cache contents and sizes"))
                    .clicked();
            });
        if row.hovered() {
            ui.set_cursor(CursorIcon::Pointer);
        }
        if row.clicked() && !check_changed && !details && !used_control {
            if read_only {
                details = true;
            } else {
                on = !on;
                check_changed = true;
            }
        }
        if check_changed {
            if on {
                checked.insert(path.to_owned());
            } else {
                checked.remove(path);
            }
        }
        ui.separator();
    });
    details.then(|| {
        let description = entry.rule.map(|r| purpose(r, lang)).unwrap_or(source);
        let mut meta = format!(
            "{} · {} · {}\n{}",
            source,
            format_bytes(e.size_bytes),
            lang.count_files(e.file_count),
            description
        );
        if let Some(cmd) = entry.rule.and_then(|r| r.safe_command) {
            meta.push_str(&format!(
                "\n{}: {cmd}",
                lang.t("推荐官方清理命令", "Recommended CLI command")
            ));
        }
        let meta = if e.custom_location {
            format!(
                "{} · {meta}",
                lang.t(
                    "自定义缓存位置，仅查看",
                    "Custom cache location, inspect only"
                )
            )
        } else if read_only {
            format!("{} · {meta}", lang.t("受保护仅查看", "Protected inspect-only"))
        } else {
            meta
        };
        (name.into_owned(), path.to_owned(), meta)
    })
}

fn status_list(ui: &mut Ui<'_>, pal: Palette, lang: Lang, tools: &[&DetectedTool]) {
    ui.list(tools.len()).fill().row_height(56).show(|ui, i| {
        let item = tools[i];
        let state = if item.unavailable {
            lang.t(
                "部分位置无法完整计量",
                "Some locations could not be measured",
            )
        } else {
            lang.t(
                "此次未发现可计量的缓存项",
                "No measurable cache items in this scan",
            )
        };
        ui.column().fill().children(|ui| {
            ui.row()
                .h(55)
                .w_fill()
                .gap(9)
                .items_center()
                .px(10)
                .children(|ui| {
                    ui.icon(if item.unavailable {
                        Icon::Info
                    } else {
                        Icon::Package
                    })
                    .size(16)
                    .text_color(pal.muted);
                    ui.column().w_fill().gap(2).children(|ui| {
                        ui.text(format!(
                            "{} · {}",
                            item.language.label(lang.is_en()),
                            item.tool
                        ))
                        .w_fill()
                        .truncate()
                        .font_medium()
                        .text_color(pal.ink);
                        ui.text(state)
                            .w_fill()
                            .truncate()
                            .text_sm()
                            .text_color(pal.muted);
                    });
                });
            ui.separator();
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleaner::PathStamp;
    use crate::scanner::global::RULES;

    #[test]
    fn language_totals_count_shared_and_inspect_only_entries_once() {
        let shared = RULES
            .iter()
            .find(|r| r.tool == "Gradle" && !r.inspect_only)
            .unwrap();
        let read_only = RULES
            .iter()
            .find(|r| r.inspect_only && r.language != shared.language)
            .unwrap();
        let exe = std::env::current_exe().unwrap().canonicalize().unwrap();
        let (stamp, _, _) = PathStamp::inspect(&exe, &|_, _| true).unwrap();
        let mut snap = ScanSnapshot::default();
        for (label, rule, bytes, files) in [
            ("a", shared, 24, 3),
            ("b", shared, 36, 5),
            ("c", read_only, 75, 6),
        ] {
            snap.global_caches.push(GlobalCacheEntry {
                name: rule.name.into(),
                custom_location: false,
                ecosystem: rule.ecosystem.into(),
                size_bytes: bytes,
                file_count: files,
                days_since_modified: 45,
                impact: Default::default(),
                path: exe.with_file_name(label),
                stamp: stamp.clone(),
            });
        }
        let groups = groups(&snap);
        assert_eq!(groups.len(), 2);
        let rows: Vec<_> = groups
            .iter()
            .map(|(_, g)| (g.bytes, g.inspect_bytes, g.files, g.entries.len()))
            .collect();
        assert_eq!(rows, [(75, 75, 6, 1), (60, 0, 8, 2)]);
        assert_eq!(groups[1].1.tools.len(), 1);
    }

    #[test]
    fn protected_tool_rules_expose_verified_safe_cli_commands() {
        for (tool, expected_cmd) in [
            ("uv", "uv cache prune"),
            ("pnpm", "pnpm store prune"),
            ("pub", "dart pub cache clean"),
            ("NuGet", "dotnet nuget locals http-cache --clear"),
        ] {
            let rule = RULES
                .iter()
                .find(|r| r.tool == tool && r.inspect_only)
                .unwrap_or_else(|| panic!("expected inspect_only rule for {tool}"));
            assert_eq!(rule.safe_command, Some(expected_cmd));
        }
    }
}
