use std::cmp::Ordering;
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use cpui::{Align, CursorIcon, IconName, Ui};

use super::visual::empty;
use super::{GREEN, INK, LINE, MUTED, PALE, SURFACE, SweeperApp, Tab};
use crate::model::{
    ArtifactEntry, ProjectReport, ScanSnapshot, format_bytes, format_date_ymd, format_days_ago,
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Order {
    #[default]
    Largest,
    Oldest,
    Newest,
    Name,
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
    global: Filter,
    expanded: HashSet<PathBuf>,
    initialized: bool,
    detail: Option<Detail>,
}

impl BrowseState {
    pub(super) fn reset_unavailable_filters(
        &mut self,
        category: crate::model::ScanCategory,
        snap: &ScanSnapshot,
    ) {
        use crate::model::ScanCategory;
        let (valid, filter) = match category {
            ScanCategory::Projects => (
                snap.projects
                    .iter()
                    .any(|p| p.lang.label() == self.projects.scope),
                &mut self.projects,
            ),
            ScanCategory::Ai => (
                snap.ai_temps
                    .iter()
                    .any(|a| a.tool.label() == self.ai.scope),
                &mut self.ai,
            ),
            ScanCategory::Global => (
                snap.global_caches
                    .iter()
                    .any(|g| g.ecosystem == self.global.scope),
                &mut self.global,
            ),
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

struct Detail {
    name: String,
    path: String,
    meta: String,
    copied: bool,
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
}

pub(super) fn results(ui: &mut Ui<'_>, app: &mut SweeperApp) {
    let Some(snap) = app.snapshot.as_ref() else {
        return;
    };
    let state = &mut app.browse;
    match app.tab {
        Tab::Projects => ui.key("project-browser", |ui| {
            projects(ui, snap, state, &mut app.checked_paths);
        }),
        Tab::Ai => ui.key("agent-browser", |ui| {
            let items = snap.ai_temps.iter().map(|item| Item {
                name: &item.name,
                path: &item.path,
                source: item.tool.label(),
                category: &item.category,
                icon: if item.is_dir {
                    IconName::Folder
                } else {
                    IconName::File
                },
                bytes: item.size_bytes,
                files: item.file_count,
                age: Some(item.days_since_modified),
            });
            flat_list(
                ui,
                Tab::Ai,
                items,
                &mut state.ai,
                &mut state.detail,
                &mut app.checked_paths,
            );
        }),
        Tab::Global => ui.key("global-browser", |ui| {
            let items = snap.global_caches.iter().map(|item| Item {
                name: &item.name,
                path: &item.path,
                source: &item.ecosystem,
                category: "共享开发缓存",
                icon: IconName::Package,
                bytes: item.size_bytes,
                files: item.file_count,
                age: None,
            });
            flat_list(
                ui,
                Tab::Global,
                items,
                &mut state.global,
                &mut state.detail,
                &mut app.checked_paths,
            );
        }),
        _ => (),
    }
    if let Some(detail) = &mut state.detail {
        ui.dialog("result-detail").title("条目详情").children(|ui| {
            ui.column().w_fill().gap(12).children(|ui| {
                ui.text(&detail.name)
                    .w_fill()
                    .font_semibold()
                    .text_size(17)
                    .text_color(INK);
                ui.text(&detail.meta).w_fill().text_sm().text_color(MUTED);
                ui.textarea(&mut detail.path)
                    .read_only()
                    .multiline(4)
                    .aria_label("完整路径");
                ui.row().w_fill().justify_end().gap(8).children(|ui| {
                    if ui
                        .button(if detail.copied {
                            "已复制"
                        } else {
                            "复制路径"
                        })
                        .icon(IconName::Copy)
                        .outline()
                        .clicked()
                    {
                        ui.copy_text(&detail.path);
                        detail.copied = true;
                    }
                    if ui.button("完成").primary().clicked() {
                        ui.close_dialog("result-detail");
                    }
                });
            });
        });
    }
}

const AGE_SORTS: &[(Order, &str)] = &[
    (Order::Largest, "占用最大"),
    (Order::Oldest, "最久未更新"),
    (Order::Newest, "最近更新"),
];
const NAME_SORTS: &[(Order, &str)] = &[(Order::Largest, "占用最大"), (Order::Name, "按名称")];

fn controls<'a>(
    ui: &mut Ui<'_>,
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
        .when(width < 420.0, |row| row.flex_wrap())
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
                .w(112)
                .aria_label(all)
                .changed();
            changed |= ui
                .select(&mut filter.order, orders)
                .w(116)
                .aria_label("排序")
                .changed();
        });
    changed
}

fn contains(text: &str, needle: &str) -> bool {
    needle.is_empty() || text.to_lowercase().contains(needle)
}

fn project_groups<'a>(snap: &'a ScanSnapshot, filter: &Filter) -> Vec<Group<'a>> {
    let needle = filter.query.trim().to_lowercase();
    let mut groups = Vec::new();
    for project in &snap.projects {
        if !filter.scope.is_empty() && filter.scope != project.lang.label() {
            continue;
        }
        let all = needle.is_empty()
            || contains(&project.root_path.to_string_lossy(), &needle)
            || contains(project.lang.label(), &needle);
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
    snap: &ScanSnapshot,
    state: &mut BrowseState,
    checked: &mut HashSet<PathBuf>,
) {
    if snap.projects.is_empty() {
        empty(
            ui,
            IconName::Folders,
            "未发现项目产物",
            "可以更换扫描目录，或在构建项目后重新扫描。",
        );
        return;
    }
    let changed = controls(
        ui,
        &mut state.projects,
        "搜索项目或产物路径",
        "全部语言",
        snap.projects.iter().map(|p| p.lang.label()),
        AGE_SORTS,
    );
    let groups = project_groups(snap, &state.projects);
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
        .border(1, LINE)
        .rounded(12)
        .bg(SURFACE)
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
                    ui.text(format_args!("{} 个项目", groups.len()))
                        .font_semibold()
                        .text_size(13)
                        .text_color(INK);
                    ui.text(format_args!("共 {count} 项产物"))
                        .text_size(12)
                        .text_color(MUTED);
                    ui.spacer();
                    let more = ui
                        .button("批量操作")
                        .small()
                        .ghost()
                        .icon_end(IconName::ChevronDown)
                        .disabled(groups.is_empty())
                        .response();
                    ui.dropdown_menu(&more).children(|ui| {
                        if ui.menu_item("展开所有匹配项目").clicked() {
                            state
                                .expanded
                                .extend(groups.iter().map(|g| g.project.root_path.clone()));
                        }
                        if ui.menu_item("折叠所有匹配项目").clicked() {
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
                            .menu_item("勾选闲置满 14 天的匹配产物")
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
                filtered_empty(ui, &mut reset);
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
                        source: project.lang.label(),
                        category: &project.name,
                        icon: IconName::Folder,
                        bytes: a.size_bytes,
                        files: a.file_count,
                        age: None,
                    };
                    ui.key(&a.path, |ui| {
                        item_row(ui, &item, true, checked, &mut state.detail)
                    });
                } else {
                    ui.key(&project.root_path, |ui| {
                        group_row(ui, group, &mut state.expanded, checked)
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
            .gap(5)
            .items_center()
            .bg(if selected > 0 { PALE } else { SURFACE })
            .children(|ui| {
                if ui
                    .checkbox(&mut all, "")
                    .indeterminate(selected > 0 && selected < count)
                    .aria_label(format_args!("选择 {} 的 {count} 项匹配产物", project.name))
                    .changed()
                {
                    for a in &group.matches {
                        set_checked(checked, &a.path, all);
                    }
                }
                let label = if open { "折叠项目" } else { "展开项目" };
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
                    .aria_label(format_args!("{label} {}", project.name))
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
                            .bg(PALE)
                            .center()
                            .children(|ui| {
                                ui.icon(if open {
                                    IconName::FolderOpen
                                } else {
                                    IconName::Folder
                                })
                                .size(17)
                                .text_color(GREEN);
                            });
                        ui.column().w_fill().gap(3).children(|ui| {
                            ui.text(&project.name)
                                .font_semibold()
                                .text_color(INK)
                                .w_fill()
                                .truncate();
                            ui.text(format_args!(
                                "{}  ·  {} 项产物",
                                project.lang.label(),
                                count
                            ))
                            .text_size(12)
                            .text_color(MUTED)
                            .w_fill()
                            .truncate()
                            .tooltip(project.root_path.display());
                        });
                        ui.column().w(112).gap(3).items_end().children(|ui| {
                            value(ui, group.bytes);
                            let age = project
                                .last_modified
                                .map(|_| format_days_ago(project.days_since_modified))
                                .unwrap_or_else(|| "日期未知".into());
                            ui.text(age)
                                .text_size(12)
                                .text_color(MUTED)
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

fn flat_list<'a>(
    ui: &mut Ui<'_>,
    tab: Tab,
    items: impl Iterator<Item = Item<'a>>,
    filter: &mut Filter,
    detail: &mut Option<Detail>,
    checked: &mut HashSet<PathBuf>,
) {
    let mut items: Vec<_> = items.collect();
    let ai = matches!(tab, Tab::Ai);
    if items.is_empty() {
        if ai {
            empty(
                ui,
                IconName::Terminal,
                "未发现 AI 临时文件",
                "可调整 AI 扫描范围或指定任务专用临时目录。",
            );
        } else {
            empty(
                ui,
                IconName::Package,
                "未发现开发缓存",
                "可在扫描设置中检查共享开发缓存的扫描范围。",
            );
        }
        return;
    }
    let changed = controls(
        ui,
        filter,
        "搜索名称或路径",
        if ai { "全部工具" } else { "全部生态" },
        items.iter().map(|a| a.source),
        if ai { AGE_SORTS } else { NAME_SORTS },
    );
    let needle = filter.query.trim().to_lowercase();
    items.retain(|item| {
        (filter.scope.is_empty() || item.source == filter.scope)
            && (contains(item.name, &needle)
                || contains(item.category, &needle)
                || contains(item.source, &needle)
                || contains(&item.path.to_string_lossy(), &needle))
    });
    items.sort_by(|a, b| {
        match filter.order {
            Order::Largest => b.bytes.cmp(&a.bytes),
            Order::Oldest => b.age.cmp(&a.age),
            Order::Newest => a.age.cmp(&b.age),
            Order::Name => a.name.cmp(b.name),
        }
        .then_with(|| b.bytes.cmp(&a.bytes))
        .then_with(|| a.path.cmp(b.path))
    });
    let mut reset = false;
    ui.column()
        .border(1, LINE)
        .rounded(12)
        .bg(SURFACE)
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
                        .aria_label("选择全部匹配条目")
                        .tooltip("选择全部匹配条目")
                        .disabled(items.is_empty())
                        .changed()
                    {
                        for item in &items {
                            set_checked(checked, item.path, all);
                        }
                    }
                    ui.text(format_args!("{} 个条目", items.len()))
                        .font_semibold()
                        .text_size(13)
                        .text_color(INK);
                    ui.spacer();
                    ui.text(format_bytes(items.iter().map(|a| a.bytes).sum()))
                        .text_color(MUTED)
                        .text_size(12);
                });
            ui.separator();
            if items.is_empty() {
                filtered_empty(ui, &mut reset);
                return;
            }
            let list = ui
                .list(items.len())
                .fill()
                .row_height(64)
                .show(|ui, index| {
                    let item = &items[index];
                    ui.key(item.path, |ui| item_row(ui, item, false, checked, detail));
                });
            if changed {
                ui.scroll_to_row(&list, 0);
            }
        });
    if reset {
        *filter = Filter::default();
    }
}

fn item_row(
    ui: &mut Ui<'_>,
    item: &Item<'_>,
    nested: bool,
    checked: &mut HashSet<PathBuf>,
    detail: &mut Option<Detail>,
) {
    let mut selected = checked.contains(item.path);
    ui.column().fill().children(|ui| {
        let (_, row) = ui
            .row()
            .w_fill()
            .h_fill()
            .pl(if nested { 43 } else { 12 })
            .pr(12)
            .gap(8)
            .items_center()
            .bg(if selected { PALE } else { SURFACE })
            .children_with_response(|ui| {
                if ui
                    .checkbox(&mut selected, "")
                    .aria_label(format_args!("选择 {}", item.path.display()))
                    .changed()
                {
                    set_checked(checked, item.path, selected);
                }
                ui.icon(item.icon).size(16).text_color(MUTED);
                ui.column().w_fill().gap(3).children(|ui| {
                    ui.text(item.name)
                        .font_medium()
                        .text_color(INK)
                        .w_fill()
                        .truncate();
                    let subtitle = if nested {
                        item.path.display().to_string()
                    } else {
                        format!("{}  ·  {}", item.source, item.category)
                    };
                    ui.text(subtitle)
                        .text_size(12)
                        .text_color(MUTED)
                        .w_fill()
                        .truncate();
                });
                ui.column().w(98).gap(3).items_end().children(|ui| {
                    value(ui, item.bytes);
                    ui.text(
                        item.age
                            .map(format_days_ago)
                            .unwrap_or_else(|| format!("{} 个文件", item.files)),
                    )
                    .text_size(12)
                    .text_color(MUTED);
                });
                if ui
                    .button("条目详情")
                    .small()
                    .ghost()
                    .icon(IconName::Info)
                    .icon_only()
                    .aria_label(format_args!("查看 {} 的完整路径", item.name))
                    .tooltip("查看完整路径")
                    .clicked()
                {
                    *detail = Some(Detail {
                        name: item.name.into(),
                        path: item.path.display().to_string(),
                        meta: format!(
                            "{}  ·  {}  ·  {}  ·  {} 个文件",
                            item.source,
                            item.category,
                            format_bytes(item.bytes),
                            item.files
                        ),
                        copied: false,
                    });
                    ui.open_dialog("result-detail");
                }
            });
        if row.hovered() {
            ui.set_cursor(CursorIcon::Pointer);
        }
        if row.clicked() {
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

fn value(ui: &mut Ui<'_>, bytes: u64) {
    ui.text(format_bytes(bytes))
        .w_fill()
        .text_align(Align::End)
        .text_size(14)
        .font_semibold()
        .text_color(INK);
}

fn filtered_empty(ui: &mut Ui<'_>, reset: &mut bool) {
    ui.column()
        .fill()
        .justify_center()
        .items_center()
        .gap(10)
        .children(|ui| {
            ui.icon(IconName::Search).size(23).text_color(MUTED);
            ui.text("没有匹配的条目").text_color(INK).font_semibold();
            if ui.button("清除筛选").small().outline().clicked() {
                *reset = true;
            }
        });
}
