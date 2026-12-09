mod cleaner;
#[cfg(target_os = "macos")]
mod desktop_icon;
mod history;
mod model;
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
                    options.scratch_dir = Some(PathBuf::from(path));
                    options.include_ai = true;
                }
                _ => {
                    eprintln!("--ai-scratch 需要系统临时目录或任务子目录的路径");
                    return ExitCode::from(2);
                }
            },
            Some("--include-ai") => options.include_ai = true,
            Some("--include-global") => options.include_global = true,
            Some("-h" | "--help") => {
                println!(
                    "Sweeper · 本地开发缓存清理工具\n\n  sweeper\n      打开桌面工作台，选择扫描文件夹\n  sweeper --scan [--workspace PATH] [--include-ai] [--ai-scratch DIR] [--include-global]\n      输出只读扫描报告。省略路径时扫描当前目录。"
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
                "扫描完成 · {} · {:.1} 秒\n候选占用 {} · 已检查 {} 个文件 · 跳过 {} 处",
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
                println!("\nAI 临时文件 · {}", format_bytes(snap.total_ai_bytes));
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
                println!("\n开发缓存 · {}", format_bytes(snap.total_global_bytes));
                for g in &snap.global_caches {
                    println!(
                        "{}  {}  {}",
                        g.name,
                        format_bytes(g.size_bytes),
                        g.path.display()
                    );
                }
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("扫描失败 · {e}");
            ExitCode::FAILURE
        }
    }
}
