mod cleaner;
#[cfg(target_os = "macos")]
mod desktop_icon;
mod history;
mod model;
mod notify;
mod scanner;
mod ui;

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use crate::model::{format_bytes, format_days_ago};
use crate::scanner::{ScanOptions, ScanProgress, scan_all};

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1).peekable();
    if args.peek().is_none() {
        #[cfg(target_os = "macos")]
        desktop_icon::install();
        return match ui::run_gui() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("无法打开 Sweeper 窗口 · {e}");
                ExitCode::FAILURE
            }
        };
    }
    let mut workspace = None;
    let mut options = ScanOptions::default();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--scan") => {}
            Some("--workspace") => match args.next() {
                Some(path) if !path.is_empty() && !path.to_string_lossy().starts_with("--") => {
                    workspace = Some(PathBuf::from(path))
                }
                _ => {
                    eprintln!("--workspace 需要文件夹路径");
                    return ExitCode::from(2);
                }
            },
            Some("--ai-scratch") => match args.next() {
                Some(path) if !path.is_empty() && !path.to_string_lossy().starts_with("--") => {
                    eprintln!(
                        "--ai-scratch 已改为自动识别。本次使用本机 AI 工具规则，忽略旧路径参数。"
                    );
                    options.include_ai = true;
                }
                _ => {
                    eprintln!("请使用 --include-ai 自动识别本机 AI 工具缓存");
                    return ExitCode::from(2);
                }
            },
            Some("--include-ai") => options.include_ai = true,
            Some("--include-global") => options.include_global = true,
            Some("-h" | "--help") => {
                println!(
                    "Sweeper · 本地开发缓存清理工具\n\n  sweeper\n      打开桌面工作台，选择扫描文件夹\n  sweeper --scan [--workspace PATH] [--include-ai] [--include-global]\n      输出只读扫描报告。省略路径时扫描当前目录。"
                );
                return ExitCode::SUCCESS;
            }
            _ => {
                eprintln!("未知参数 {}，使用 --help 查看用法", arg.to_string_lossy());
                return ExitCode::from(2);
            }
        }
    }
    let root = workspace.unwrap_or_else(|| PathBuf::from("."));
    match scan_all(&root, options.clone(), Arc::new(ScanProgress::default())) {
        Ok(snap) => {
            println!(
                "扫描完成 · {} · {:.1} 秒\n实测占用 {} · 已检查 {} 个文件 · 跳过 {} 处",
                snap.workspace_root.display(),
                snap.scan_duration.as_secs_f64(),
                format_bytes(snap.grand_total_bytes()),
                snap.total_files_scanned,
                snap.skipped_paths
            );
            println!("\n项目产物 · {}", format_bytes(snap.total_project_bytes));
            for p in &snap.projects {
                println!(
                    "{}  {}  {}  {}  {}",
                    p.name,
                    p.lang.label(),
                    format_bytes(p.total_bytes),
                    format_days_ago(p.days_since_modified),
                    p.root_path.display()
                );
            }
            if options.include_ai {
                println!(
                    "\nAI 工具缓存 · {} · 识别到 {} 款工具",
                    format_bytes(snap.total_ai_bytes),
                    snap.detected_agents.len()
                );
                for agent in &snap.detected_agents {
                    println!("  {}", agent.tool.label());
                    for evidence in &agent.evidence {
                        println!("    {}  {}", evidence.kind, evidence.path.display());
                    }
                }
                for a in &snap.ai_temps {
                    println!(
                        "{}  {}  {}  {}",
                        a.tool.label(),
                        a.category,
                        format_bytes(a.size_bytes),
                        a.path.display()
                    );
                }
            }
            if options.include_global {
                report_dev_caches(&snap);
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("扫描失败 · {e}");
            ExitCode::FAILURE
        }
    }
}

fn report_dev_caches(snapshot: &crate::model::ScanSnapshot) {
    use crate::model::GlobalCacheEntry;
    use crate::scanner::global::rule_for;
    use std::collections::BTreeMap;

    let mut groups = BTreeMap::<&str, Vec<&GlobalCacheEntry>>::new();
    for item in &snapshot.global_caches {
        let language = rule_for(&item.name)
            .map(|r| r.language.label(false))
            .unwrap_or(&item.ecosystem);
        groups.entry(language).or_default().push(item);
    }
    for tool in &snapshot.detected_dev_tools {
        groups.entry(tool.language.label(false)).or_default();
    }
    let mut groups: Vec<_> = groups
        .into_iter()
        .map(|(language, items)| {
            let bytes = items.iter().map(|item| item.size_bytes).sum::<u64>();
            (language, items, bytes)
        })
        .collect();
    groups.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(b.0)));
    println!("\n开发缓存 · {}", format_bytes(snapshot.total_global_bytes));
    for (language, items, bytes) in groups {
        for tool in snapshot
            .detected_dev_tools
            .iter()
            .filter(|tool| tool.language.label(false) == language && tool.unavailable)
        {
            println!("{language} · {} 部分位置无法计量", tool.tool);
        }
        if items.is_empty() {
            println!("{language} · 已检测到工具，暂无可计量缓存");
            continue;
        }
        let files: u64 = items.iter().map(|item| item.file_count).sum();
        println!(
            "{language} · {} · {files} 个文件 · {} 个条目",
            format_bytes(bytes),
            items.len()
        );
        for item in items {
            let tool = rule_for(&item.name)
                .map(|r| r.tool)
                .unwrap_or(&item.ecosystem);
            let policy = if item.inspect_only() {
                " · 仅查看"
            } else {
                ""
            };
            println!(
                "  {tool} · {} · {} · {} 个文件{policy}  {}",
                item.name,
                format_bytes(item.size_bytes),
                item.file_count,
                item.path.display()
            );
        }
    }
}
