mod detail;
use detail::Detail;
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use cpui::{Align, CursorIcon, IconName, Ui};

use super::i18n::Lang;
use super::visual::{Palette, empty};
use super::{SweeperApp, Tab};
use crate::model::{ArtifactEntry, ProjectReport, ScanSnapshot, format_bytes, format_date_ymd};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Order {
    #[default]
    Largest,
    Oldest,
    Newest,
}

#[derive(Default)]
struct Filter {
    query: String,
    scope: String,
    order: Order,
}

#[derive(Default)]
pub(super) struct BrowseState {
    projects: Filter,
    ai: Filter,
    dev: super::dev_cache::Browser,
    expanded: HashSet<PathBuf>,
    initialized: bool,
    detail: Option<Detail>,
}

impl BrowseState {
    pub(super) fn clear_ai_search(&mut self) {
        self.ai.query.clear();
    }

    pub(super) fn clear_scopes(&mut self) {
        self.projects.scope.clear();
    }

    pub(super) fn reset_unavailable_filters(
        &mut self,
        category: crate::model::ScanCategory,
        snap: &ScanSnapshot,
        lang: Lang,
    ) {
        use crate::model::ScanCategory;
        let (valid, filter) = match category {
            ScanCategory::Projects => (
                snap.projects
                    .iter()
                    .any(|p| lang.project_lang(p.lang) == self.projects.scope),
                &mut self.projects,
            ),
            ScanCategory::Ai => {
                self.clear_ai_search();
                return;
            }
            ScanCategory::Global => return,
        };
        if !valid {
            filter.scope.clear();
        }
        if category == ScanCategory::Projects {
            self.expanded
                .retain(|path| snap.projects.iter().any(|p| &p.root_path == path));
            self.initialized = !self.expanded.is_empty();
        }
    }
}

struct Group<'a> {
    project: &'a ProjectReport,
    matches: Vec<&'a ArtifactEntry>,
    bytes: u64,
}

struct Item<'a> {
    name: &'a str,
    path: &'a Path,
    source: &'a str,
    category: &'a str,
    icon: IconName,
    bytes: u64,
    files: u64,
    age: Option<u64>,
    allow_vcs: bool,
    needs_manual_review: bool,
}

impl Item<'_> {
    fn source_description(&self) -> String {
        if self.age.is_some() && self.category.starts_with(self.source) {
            self.category.to_owned()
        } else {
            format!("{}  ·  {}", self.source, self.category)
        }
    }
}

pub(super) fn results(ui: &mut Ui<'_>, app: &mut SweeperApp) {
    let pal = app.palette();
    let lang = app.prefs.lang;
    let Some(snap) = app.snapshot.as_ref() else {
        return;
    };
    let state = &mut app.browse;
    match app.tab {
        Tab::Projects => ui.key("project-browser", |ui| {
            projects(ui, pal, lang, snap, state, &mut app.checked_paths);
        }),
        Tab::Ai => ui.key("agent-browser", |ui| {
            let tool = app.ai_view.tool();
            let items = snap
                .ai_temps
                .iter()
                .filter(|item| tool.is_none_or(|t| t == item.tool))
                .map(|item| Item {
                    name: &item.name,
                    path: &item.path,
                    source: lang.ai_tool(item.tool),
                    category: if lang.is_en() {
                        crate::scanner::english_agent_reason(&item.category)
                    } else {
                        &item.category
                    },
                    icon: if item.is_dir {
                        IconName::Folder
                    } else {
                        IconName::File
                    },
                    bytes: item.size_bytes,
                    files: item.file_count,
                    age: Some(item.days_since_modified),
                    allow_vcs: item.stamp.allows_vcs(),
                    needs_manual_review: item.needs_manual_review,
                });
            ui.key(tool, |ui| {
                ai_files(
                    ui,
                    pal,
                    lang,
                    items,
                    &mut state.ai,
                    &mut state.detail,
                    &mut app.checked_paths,
                )
            });
        }),
        Tab::Global => ui.key("global-browser", |ui| {
            if let Some((name, path, meta)) =
                state.dev.show(ui, pal, lang, snap, &mut app.checked_paths)
            {
                state.detail = Some(Detail::new(name, &path, meta));
                ui.open_dialog("result-detail");
            }
        }),
        _ => (),
    }
    if ui.is_dialog_open("result-detail") {
        if let Some(detail) = &mut state.detail {
            detail.show(ui, lang, pal);
        }
    } else {
        state.detail = None;
    }
}

fn age_sorts(lang: Lang) -> [(Order, &'static str); 3] {
    [
        (Order::Largest, lang.t("占用最大", "Largest First")),
        (Order::Oldest, lang.t("最久未更新", "Oldest First")),
        (Order::Newest, lang.t("最近更新", "Newest First")),
    ]
}

fn controls<'a>(
    ui: &mut Ui<'_>,
    lang: Lang,
    filter: &mut Filter,
    prompt: &str,
    all: &str,
    scopes: impl Iterator<Item = &'a str>,
    orders: &[(Order, &str)],
) -> bool {
    let mut options = vec![(String::new(), all)];
    options.extend(
        scopes
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|name| (name.to_owned(), name)),
    );
    let width = ui.available_width();
    let mut changed = false;
    ui.row()
        .gap(8)
        .w_fill()
        .when(width < 460.0, |row| row.flex_wrap())
        .children(|ui| {
            changed |= ui
                .text_input(&mut filter.query)
                .icon(IconName::Search)
                .clearable()
                .placeholder(prompt)
                .aria_label(prompt)
                .changed();
            changed |= ui
                .select(&mut filter.scope, &options)
                .w(if lang.is_en() { 142 } else { 118 })
                .aria_label(all)
                .changed();
            changed |= ui
                .select(&mut filter.order, orders)
                .w(if lang.is_en() { 136 } else { 120 })
                .aria_label(lang.t("排序", "Sort"))
                .changed();
        });
    changed
}

fn contains(text: &str, needle: &str) -> bool {
    needle.is_empty() || text.to_lowercase().contains(needle)
}

fn project_groups<'a>(snap: &'a ScanSnapshot, lang: Lang, filter: &Filter) -> Vec<Group<'a>> {
    let needle = filter.query.trim().to_lowercase();
    let mut groups = Vec::new();
    for project in &snap.projects {
        let lang_label = lang.project_lang(project.lang);
        if !filter.scope.is_empty() && filter.scope != lang_label {
            continue;
        }
        let all = needle.is_empty()
            || contains(&project.root_path.to_string_lossy(), &needle)
            || contains(lang_label, &needle);
        let matches: Vec<_> = project
            .artifacts
            .iter()
            .filter(|artifact| all || contains(&artifact.relative_label, &needle))
            .collect();
        if !matches.is_empty() {
            let bytes = matches.iter().map(|a| a.size_bytes).sum();
            groups.push(Group {
                project,
                matches,
                bytes,
            });
        }
    }
    groups.sort_by(|a, b| {
        let by_age = match (a.project.last_modified, b.project.last_modified) {
            (Some(a), Some(b)) if filter.order == Order::Oldest => a.cmp(&b),
            (Some(a), Some(b)) => b.cmp(&a),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            _ => Ordering::Equal,
        };
        match filter.order {
            Order::Oldest | Order::Newest => by_age,
            _ => Ordering::Equal,
        }
        .then_with(|| b.bytes.cmp(&a.bytes))
        .then_with(|| a.project.root_path.cmp(&b.project.root_path))
    });
    groups
}

fn projects(
    ui: &mut Ui<'_>,
    pal: Palette,
    lang: Lang,
    snap: &ScanSnapshot,
    state: &mut BrowseState,
    checked: &mut HashSet<PathBuf>,
) {
    if snap.projects.is_empty() {
        empty(
            ui,
            pal,
            IconName::Folders,
            lang.t("未发现项目产物", "No Build Artifacts Found"),
            lang.t(
                "可以更换扫描目录，或在构建项目后重新扫描。",
                "Try choosing another workspace folder or rescanning after a build.",
            ),
        );
        return;
    }
    let sorts = age_sorts(lang);
    let changed = controls(
        ui,
        lang,
        &mut state.projects,
        lang.t("搜索项目或产物路径", "Filter projects or paths"),
        lang.t("全部语言", "All Languages"),
        snap.projects.iter().map(|p| lang.project_lang(p.lang)),
        &sorts,
    );
    let groups = project_groups(snap, lang, &state.projects);
    if !state.initialized {
        if let Some(first) = groups.first() {
            state.expanded.insert(first.project.root_path.clone());
        }
        state.initialized = true;
    }
    if changed && !state.projects.query.trim().is_empty() {
        state
            .expanded
            .extend(groups.iter().map(|g| g.project.root_path.clone()));
    }
    let count: usize = groups.iter().map(|g| g.matches.len()).sum();
    let mut reset = false;
    ui.column()
        .border(1, pal.line)
        .rounded(12)
        .bg(pal.surface)
        .overflow_hidden()
        .fill()
        .children(|ui| {
            ui.row()
                .h(44)
                .px(14)
                .gap(8)
                .w_fill()
                .items_center()
                .children(|ui| {
                    let proj_label = if lang.is_en() {
                        format!("{} projects", groups.len())
                    } else {
                        format!("{} 个项目", groups.len())
                    };
                    let art_label = if lang.is_en() {
                        format!("{count} artifacts")
                    } else {
                        format!("共 {count} 项产物")
                    };
                    ui.text(proj_label)
                        .font_semibold()
                        .text_size(13)
                        .text_color(pal.ink);
                    ui.text(art_label).text_size(12).text_color(pal.muted);
                    ui.spacer();
                    let more = ui
                        .button(lang.t("批量操作", "Actions"))
                        .small()
                        .ghost()
                        .icon_end(IconName::ChevronDown)
                        .disabled(groups.is_empty())
                        .response();
                    ui.dropdown_menu(&more).children(|ui| {
                        if ui
                            .menu_item(lang.t("展开所有匹配项目", "Expand All Matching"))
                            .clicked()
                        {
                            state
                                .expanded
                                .extend(groups.iter().map(|g| g.project.root_path.clone()));
                        }
                        if ui
                            .menu_item(lang.t("折叠所有匹配项目", "Collapse All"))
                            .clicked()
                        {
                            for g in &groups {
                                state.expanded.remove(&g.project.root_path);
                            }
                        }
                        ui.menu_separator();
                        let cold = groups.iter().filter(|g| {
                            g.project.last_modified.is_some() && g.project.days_since_modified >= 14
                        });
                        let disabled = cold
                            .clone()
                            .all(|g| g.matches.iter().all(|a| checked.contains(&a.path)));
                        if ui
                            .menu_item(
                                lang.t(
                                    "勾选闲置满 14 天的匹配产物",
                                    "Select Idle Items (14+ Days)",
                                ),
                            )
                            .disabled(disabled)
                            .clicked()
                        {
                            for g in cold {
                                checked.extend(g.matches.iter().map(|a| a.path.clone()));
                            }
                        }
                    });
                });
            ui.separator();
            if groups.is_empty() {
                filtered_empty(ui, pal, lang, &mut reset);
                return;
            }
            let mut rows = Vec::new();
            for (index, group) in groups.iter().enumerate() {
                rows.push((index, None));
                if state.expanded.contains(&group.project.root_path) {
                    rows.extend((0..group.matches.len()).map(|i| (index, Some(i))));
                }
            }
            let list = ui.list(rows.len()).row_height(64).fill().show(|ui, row| {
                let (index, child) = rows[row];
                let group = &groups[index];
                let project = group.project;
                if let Some(child) = child {
                    let a = group.matches[child];
                    let item = Item {
                        name: &a.relative_label,
                        path: &a.path,
                        source: lang.project_lang(project.lang),
                        category: &project.name,
                        icon: IconName::Folder,
                        bytes: a.size_bytes,
                        files: a.file_count,
                        age: None,
                        allow_vcs: false,
                        needs_manual_review: false,
                    };
                    ui.key(&a.path, |ui| {
                        item_row(ui, pal, lang, &item, true, checked, &mut state.detail)
                    });
                } else {
                    ui.key(&project.root_path, |ui| {
                        group_row(ui, pal, lang, group, &mut state.expanded, checked)
                    });
                }
            });
            if changed {
                ui.scroll_to_row(&list, 0);
            }
        });
    if reset {
        state.projects = Filter::default();
    }
}

fn group_row(
    ui: &mut Ui<'_>,
    pal: Palette,
    lang: Lang,
    group: &Group<'_>,
    expanded: &mut HashSet<PathBuf>,
    checked: &mut HashSet<PathBuf>,
) {
    let project = group.project;
    let open = expanded.contains(&project.root_path);
    let selected = group
        .matches
        .iter()
        .filter(|a| checked.contains(&a.path))
        .count();
    let count = group.matches.len();
    let mut all = selected == count;
    ui.column().fill().children(|ui| {
        ui.row()
            .px(12)
            .h_fill()
            .w_fill()
            .gap(6)
            .items_center()
            .bg(if selected > 0 {
                pal.accent_tint
            } else {
                pal.surface
            })
            .children(|ui| {
                if ui
                    .checkbox(&mut all, "")
                    .indeterminate(selected > 0 && selected < count)
                    .aria_label(&project.name)
                    .changed()
                {
                    for a in &group.matches {
                        set_checked(checked, &a.path, all);
                    }
                }
                let label = if open {
                    lang.t("折叠项目", "Collapse")
                } else {
                    lang.t("展开项目", "Expand")
                };
                let toggle = ui
                    .button(label)
                    .small()
                    .ghost()
                    .icon(if open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .icon_only()
                    .aria_label(label)
                    .tooltip(label)
                    .clicked();
                let (_, body) = ui
                    .row()
                    .w_fill()
                    .gap(11)
                    .items_center()
                    .children_with_response(|ui| {
                        ui.row()
                            .size(32, 32)
                            .rounded(8)
                            .bg(pal.accent_tint)
                            .center()
                            .children(|ui| {
                                ui.icon(if open {
                                    IconName::FolderOpen
                                } else {
                                    IconName::Folder
                                })
                                .size(17)
                                .text_color(pal.accent);
                            });
                        ui.column().w_fill().gap(3).children(|ui| {
                            ui.text(&project.name)
                                .font_semibold()
                                .text_color(pal.ink)
                                .w_fill()
                                .truncate();
                            let sub = if lang.is_en() {
                                format!(
                                    "{}  ·  {}",
                                    lang.project_lang(project.lang),
                                    lang.count_items(count)
                                )
                            } else {
                                format!("{}  ·  {} 项产物", lang.project_lang(project.lang), count)
                            };
                            ui.text(sub)
                                .text_size(12)
                                .text_color(pal.muted)
                                .w_fill()
                                .truncate()
                                .tooltip(project.root_path.display());
                        });
                        ui.column().w(116).gap(3).items_end().children(|ui| {
                            value(ui, pal, group.bytes);
                            let age = project
                                .last_modified
                                .map(|_| lang.days_ago(project.days_since_modified))
                                .unwrap_or_else(|| lang.t("日期未知", "Unknown").into());
                            ui.text(age)
                                .text_size(12)
                                .text_color(pal.muted)
                                .tooltip(format_date_ymd(project.last_modified));
                        });
                    });
                if body.hovered() {
                    ui.set_cursor(CursorIcon::Pointer);
                }
                if (toggle || body.clicked()) && !expanded.remove(&project.root_path) {
                    expanded.insert(project.root_path.clone());
                }
            });
        ui.separator();
    });
}

fn ai_files<'a>(
    ui: &mut Ui<'_>,
    pal: Palette,
    lang: Lang,
    items: impl Iterator<Item = Item<'a>>,
    filter: &mut Filter,
    detail: &mut Option<Detail>,
    checked: &mut HashSet<PathBuf>,
) {
    let mut items: Vec<_> = items.collect();
    let hint = lang.t("搜索名称或路径", "Search names or paths");
    let mut changed = false;
    ui.row().w_fill().gap(8).children(|ui| {
        changed |= ui
            .text_input(&mut filter.query)
            .clearable()
            .icon(IconName::Search)
            .placeholder(hint)
            .aria_label(hint)
            .changed();
        changed |= ui
            .select(&mut filter.order, &age_sorts(lang))
            .w(if lang.is_en() { 136 } else { 120 })
            .aria_label(lang.t("排序", "Sort"))
            .changed();
    });
    let needle = filter.query.trim().to_lowercase();
    items.retain(|item| {
        contains(item.name, &needle)
            || contains(item.category, &needle)
            || contains(item.source, &needle)
            || contains(&item.path.to_string_lossy(), &needle)
    });
    items.sort_by(|a, b| {
        match filter.order {
            Order::Largest => b.bytes.cmp(&a.bytes),
            Order::Oldest => b.age.cmp(&a.age),
            Order::Newest => a.age.cmp(&b.age),
        }
        .then_with(|| b.bytes.cmp(&a.bytes))
        .then_with(|| a.path.cmp(b.path))
    });
    let mut reset = false;
    ui.column()
        .border(1, pal.line)
        .rounded(12)
        .bg(pal.surface)
        .overflow_hidden()
        .fill()
        .children(|ui| {
            ui.row()
                .h(44)
                .px(14)
                .gap(8)
                .w_fill()
                .items_center()
                .children(|ui| {
                    let n = items
                        .iter()
                        .filter(|item| checked.contains(item.path))
                        .count();
                    let mut all = n > 0 && n == items.len();
                    if ui
                        .checkbox(&mut all, "")
                        .indeterminate(n > 0 && n < items.len())
                        .aria_label(lang.t("选择全部匹配条目", "Select all matching items"))
                        .tooltip(lang.t("选择全部匹配条目", "Select all matching items"))
                        .disabled(items.is_empty())
                        .changed()
                    {
                        for item in &items {
                            set_checked(checked, item.path, all);
                        }
                    }
                    let files = lang.count_files(items.iter().map(|a| a.files).sum());
                    let bytes = format_bytes(items.iter().map(|a| a.bytes).sum());
                    ui.text(format!(
                        "{} · {files} · {bytes}",
                        lang.count_items(items.len())
                    ))
                    .font_semibold()
                    .text_size(13)
                    .text_color(pal.ink);
                    ui.spacer();
                    if n > 0 {
                        let selected = format_bytes(
                            items
                                .iter()
                                .filter(|i| checked.contains(i.path))
                                .map(|i| i.bytes)
                                .sum(),
                        );
                        let summary = if lang.is_en() {
                            format!("{n} selected · {selected}")
                        } else {
                            format!("已选 {n} 项 · {selected}")
                        };
                        ui.text(summary).text_color(pal.accent).text_size(12);
                    }
                });
            ui.separator();
            if items.is_empty() {
                filtered_empty(ui, pal, lang, &mut reset);
                return;
            }
            let list = ui
                .list(items.len())
                .fill()
                .row_height(76)
                .show(|ui, index| {
                    let item = &items[index];
                    ui.key(item.path, |ui| {
                        item_row(ui, pal, lang, item, false, checked, detail)
                    });
                });
            if changed {
                ui.scroll_to_row(&list, 0);
            }
        });
    if reset {
        filter.query.clear();
    }
}

fn item_row(
    ui: &mut Ui<'_>,
    pal: Palette,
    lang: Lang,
    item: &Item<'_>,
    nested: bool,
    checked: &mut HashSet<PathBuf>,
    detail: &mut Option<Detail>,
) {
    let mut selected = checked.contains(item.path);
    let mut used_control = false;
    ui.column().fill().children(|ui| {
        let (_, row) = ui
            .row()
            .w_fill()
            .h_fill()
            .pl(if nested { 43 } else { 12 })
            .pr(12)
            .gap(8)
            .items_center()
            .bg(if selected {
                pal.accent_tint
            } else {
                pal.surface
            })
            .children_with_response(|ui| {
                if ui
                    .checkbox(&mut selected, "")
                    .aria_label(item.name)
                    .changed()
                {
                    used_control = true;
                    set_checked(checked, item.path, selected);
                }
                ui.icon(item.icon).size(16).text_color(pal.muted);
                ui.column().w_fill().gap(3).children(|ui| {
                    ui.text(item.name)
                        .font_medium()
                        .text_color(pal.ink)
                        .w_fill()
                        .truncate();
                    if item.age.is_some() && !nested {
                        let mut source = item.source_description();
                        if item.needs_manual_review {
                            source.push_str(lang.t("  ·  需手动确认", "  ·  Manual review"));
                        }
                        ui.text(&source)
                            .w_fill()
                            .truncate()
                            .tooltip(&source)
                            .text_size(12)
                            .text_color(if item.needs_manual_review {
                                pal.ochre
                            } else {
                                pal.muted
                            });
                    }
                    let path = item.path.display().to_string();
                    ui.text(&path)
                        .w_fill()
                        .truncate()
                        .tooltip(&path)
                        .mono()
                        .text_size(12)
                        .text_color(pal.muted);
                });
                ui.column().w(104).gap(3).items_end().children(|ui| {
                    value(ui, pal, item.bytes);
                    ui.text(
                        item.age
                            .map(|d| lang.days_ago(d))
                            .unwrap_or_else(|| lang.count_files(item.files)),
                    )
                    .text_size(12)
                    .text_color(pal.muted);
                });
                if ui
                    .button(lang.t("条目详情", "Details"))
                    .small()
                    .ghost()
                    .icon(IconName::Info)
                    .icon_only()
                    .aria_label(item.name)
                    .tooltip(lang.t("查看完整路径", "Inspect full path"))
                    .clicked()
                {
                    used_control = true;
                    *detail = Some(
                        Detail::new(
                            item.name,
                            item.path,
                            format!(
                                "{}  ·  {}  ·  {}",
                                item.source_description(),
                                format_bytes(item.bytes),
                                lang.count_files(item.files)
                            ),
                        )
                        .with_allow_vcs(item.allow_vcs),
                    );
                    ui.open_dialog("result-detail");
                }
            });
        if row.hovered() {
            ui.set_cursor(CursorIcon::Pointer);
        }
        if row.clicked() && !used_control {
            set_checked(checked, item.path, !selected);
        }
        ui.separator();
    });
}

fn set_checked(checked: &mut HashSet<PathBuf>, path: &Path, selected: bool) {
    if selected {
        checked.insert(path.into());
    } else {
        checked.remove(path);
    }
}

fn value(ui: &mut Ui<'_>, pal: Palette, bytes: u64) {
    ui.text(format_bytes(bytes))
        .w_fill()
        .text_align(Align::End)
        .text_size(14)
        .font_semibold()
        .text_color(pal.ink);
}

fn filtered_empty(ui: &mut Ui<'_>, pal: Palette, lang: Lang, reset: &mut bool) {
    ui.column()
        .fill()
        .px(24)
        .justify_center()
        .items_center()
        .gap(10)
        .children(|ui| {
            ui.icon(IconName::Search).size(23).text_color(pal.muted);
            ui.text(lang.t("没有匹配的条目", "No Matching Items"))
                .w_fill()
                .text_align(Align::Center)
                .text_color(pal.ink)
                .font_semibold();
            if ui
                .button(lang.t("清除筛选", "Clear Filters"))
                .small()
                .outline()
                .clicked()
            {
                *reset = true;
            }
        });
}
