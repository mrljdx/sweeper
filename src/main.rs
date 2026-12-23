mod cleaner;
#[cfg(target_os = "macos")]
mod desktop_icon;
mod gemini_guard;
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

    if let Some(first) = args.peek().and_then(|a| a.to_str()) {
        match first {
            "--gemini-backup-watch" => {
                args.next();
                return run_gemini_backup_watch_cli(args);
            }
            "--gemini-backup-run" => {
                args.next();
                return run_gemini_backup_cli(args, false);
            }
            "--gemini-backup-restore" => {
                args.next();
                return run_gemini_backup_cli(args, true);
            }
            "--gemini-notify-watch" => {
                args.next();
                return run_gemini_notify_watch_cli(args);
            }
            "--gemini-notify-test" => {
                args.next();
                return run_gemini_notify_test_cli(args);
            }
            _ => {}
        }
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
                    "Sweeper · 本地开发缓存清理工具\n\n  sweeper\n      打开桌面工作台，选择扫描文件夹\n  sweeper --scan [--workspace PATH] [--include-ai] [--include-global]\n      输出只读扫描报告。省略路径时扫描当前目录。\n  sweeper --gemini-backup-watch [--lock] [-v] [TASKS_DIR]\n      通过 FSEvents + kqueue 实时常驻监听并拦截 Gemini 任务备份目录（供 launchd 托管）。\n  sweeper --gemini-backup-run [--lock] [TASKS_DIR]\n      立即执行一次 Gemini 任务备份目录拦截。\n  sweeper --gemini-backup-restore [TASKS_DIR]\n      移除 0 字节占位文件，恢复 Gemini 默认备份行为。\n  sweeper --gemini-notify-watch [--config PATH] [-v]\n      通过 kqueue 监听 Gemini 日志并发送任务完成/授权提醒。"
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

fn run_gemini_backup_watch_cli(args: impl Iterator<Item = std::ffi::OsString>) -> ExitCode {
    let mut lock = false;
    let mut verbose = false;
    let mut tasks_dir = None;
    for arg in args {
        match arg.to_str() {
            Some("--lock") => lock = true,
            Some("-v" | "--verbose") => verbose = true,
            Some("-q" | "--quiet") => {}
            _ => tasks_dir = Some(PathBuf::from(arg)),
        }
    }
    let Some(dir) = tasks_dir.or_else(gemini_guard::backup::default_tasks_dir) else {
        eprintln!("无法解析 ~/.gemini/tasks 路径");
        return ExitCode::FAILURE;
    };
    match gemini_guard::backup_watch::watch_backup_loop(&dir, lock, verbose) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("gemini-backup-watch error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run_gemini_backup_cli(args: impl Iterator<Item = std::ffi::OsString>, restore: bool) -> ExitCode {
    let mut lock = false;
    let mut dry_run = false;
    let mut tasks_dir = None;
    for arg in args {
        match arg.to_str() {
            Some("--lock") => lock = true,
            Some("-n" | "--dry-run") => dry_run = true,
            Some("-q" | "--quiet") => {}
            _ => tasks_dir = Some(PathBuf::from(arg)),
        }
    }
    let Some(dir) = tasks_dir.or_else(gemini_guard::backup::default_tasks_dir) else {
        return ExitCode::FAILURE;
    };
    let res = if restore {
        gemini_guard::backup::run_restore(&dir, dry_run).map(|s| s.failed == 0)
    } else {
        let whitelist = gemini_guard::backup::load_whitelist();
        gemini_guard::backup::run_intercept_with_whitelist(&dir, lock, dry_run, &whitelist, !dry_run)
            .map(|s| s.failed == 0)
    };
    match res {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("gemini-backup error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run_gemini_notify_watch_cli(mut args: impl Iterator<Item = std::ffi::OsString>) -> ExitCode {
    let mut config_path = None;
    let mut verbose = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--config") => config_path = args.next().map(PathBuf::from),
            Some("-v" | "--verbose") => verbose = true,
            _ => {}
        }
    }
    let Some(path) = config_path.or_else(gemini_guard::GeminiNotifyConfig::default_config_path) else {
        eprintln!("无法解析 gemini-notify.conf 路径");
        return ExitCode::FAILURE;
    };
    match gemini_guard::notify::watch_loop(&path, verbose) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("gemini-notify watch error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run_gemini_notify_test_cli(mut args: impl Iterator<Item = std::ffi::OsString>) -> ExitCode {
    let cfg = gemini_guard::GeminiNotifyConfig::load_default();
    match args.next().and_then(|a| a.into_string().ok()).as_deref() {
        Some("complete") => {
            gemini_guard::notify::send_test_notification(&cfg, gemini_guard::notify::NotifyEvent::Complete);
        }
        Some("blocked") => {
            gemini_guard::notify::send_test_notification(&cfg, gemini_guard::notify::NotifyEvent::Blocked);
        }
        _ => {
            gemini_guard::notify::send_test_notification(&cfg, gemini_guard::notify::NotifyEvent::Complete);
            std::thread::sleep(std::time::Duration::from_millis(1200));
            gemini_guard::notify::send_test_notification(&cfg, gemini_guard::notify::NotifyEvent::Blocked);
        }
    }
    ExitCode::SUCCESS
}
