#![cfg_attr(test, allow(dead_code))]

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use super::events::{GuardEvent, GuardEventAction, append_events_default};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BackupSummary {
    pub matched: usize,
    pub preblocked: usize,
    pub converted: usize,
    pub already: usize,
    pub skipped: usize,
    pub failed: usize,
    pub reclaimed_bytes: u64,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RestoreSummary {
    pub matched: usize,
    pub restored: usize,
    pub skipped: usize,
    pub failed: usize,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct BackupStats {
    pub total_tasks: usize,
    pub protected_tasks: usize,
    pub locked_tasks: usize,
    pub whitelisted_tasks: usize,
    pub unprotected_dirs: usize,
    pub user_slots: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum GeminiTaskSlot {
    Legacy,
    User(String),
}

impl GeminiTaskSlot {
    pub fn as_key_prefix(&self) -> Option<&str> {
        match self {
            Self::Legacy => None,
            Self::User(s) => Some(s.as_str()),
        }
    }

    pub fn event_slot_name(&self) -> String {
        match self {
            Self::Legacy => "legacy".to_owned(),
            Self::User(s) => s.clone(),
        }
    }

    pub fn display_container(&self, is_en: bool) -> String {
        match self {
            Self::Legacy => {
                if is_en {
                    "tasks (legacy)".to_owned()
                } else {
                    "tasks (旧版)".to_owned()
                }
            }
            Self::User(s) => format!("users/{s}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredTask {
    pub slot: GeminiTaskSlot,
    pub task_id: String,
    /// Unique identifier: `c_<id>` for legacy or `<slot>/c_<id>` for user slots.
    pub key: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskBackupStatus {
    ProtectedLocked,
    ProtectedReadOnly,
    Whitelisted,
    UnprotectedDir,
    UnprotectedEmpty,
    SkippedOther,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeminiTaskInfo {
    pub slot: GeminiTaskSlot,
    pub task_id: String,
    pub key: String,
    pub path: PathBuf,
    pub status: TaskBackupStatus,
    pub modified: Option<SystemTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedRootSummary {
    pub path: PathBuf,
    pub slot: GeminiTaskSlot,
    pub exists: bool,
    pub total_tasks: usize,
    pub protected_tasks: usize,
}

pub fn default_tasks_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".gemini").join("tasks"))
}

pub fn default_whitelist_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("Sweeper").join("guard-whitelist.txt"))
}

pub fn load_whitelist_at(path: &Path) -> BTreeSet<String> {
    let Ok(text) = fs::read_to_string(path) else {
        return BTreeSet::new();
    };
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(ToOwned::to_owned)
        .collect()
}

pub fn load_whitelist() -> BTreeSet<String> {
    default_whitelist_path()
        .map(|p| load_whitelist_at(&p))
        .unwrap_or_default()
}

pub fn save_whitelist_at(path: &Path, items: &BTreeSet<String>) -> io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (temp, mut file) = loop {
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = dir.join(format!(".guard-whitelist-{}-{seq}.tmp", std::process::id()));
        match File::create_new(&temp) {
            Ok(f) => break (temp, f),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let res = (|| {
        writeln!(file, "# Sweeper Gemini Backup Guard per-session whitelist")?;
        for item in items {
            let clean = item.trim();
            if !clean.is_empty() && !clean.contains('\n') && !clean.contains('\r') {
                writeln!(file, "{clean}")?;
            }
        }
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    })();
    if res.is_err() {
        let _ = fs::remove_file(temp);
    }
    res
}

pub fn save_whitelist(items: &BTreeSet<String>) -> io::Result<()> {
    let path = default_whitelist_path()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "whitelist path"))?;
    save_whitelist_at(&path, items)
}

pub fn is_task_whitelisted(task: &DiscoveredTask, whitelist: &BTreeSet<String>) -> bool {
    whitelist.contains(&task.key) || whitelist.contains(&task.task_id)
}

#[cfg(target_os = "macos")]
fn set_immutable(path: &Path, immutable: bool) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::macos::fs::MetadataExt;
    use std::os::unix::ffi::OsStrExt;

    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Ok(());
    }
    let current = meta.st_flags();
    let next = if immutable {
        current | libc::UF_IMMUTABLE
    } else {
        current & !libc::UF_IMMUTABLE
    };
    if next == current {
        return Ok(());
    }
    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL byte"))?;
    let rc = unsafe { libc::chflags(c_path.as_ptr(), next) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(target_os = "macos"))]
fn set_immutable(_path: &Path, _immutable: bool) -> io::Result<()> {
    Ok(())
}

#[cfg(target_os = "macos")]
fn is_immutable(path: &Path) -> bool {
    use std::os::macos::fs::MetadataExt;
    fs::symlink_metadata(path)
        .map(|m| (m.st_flags() & libc::UF_IMMUTABLE) != 0)
        .unwrap_or(false)
}

#[cfg(not(target_os = "macos"))]
fn is_immutable(_path: &Path) -> bool {
    false
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

fn apply_placeholder_perms(target: &Path, lock: bool) -> io::Result<()> {
    let _ = set_mode(target, 0o444);
    if lock {
        let _ = set_immutable(target, true);
    }
    Ok(())
}

fn unlock_if_needed(target: &Path) {
    if let Ok(meta) = fs::symlink_metadata(target)
        && !meta.file_type().is_symlink()
    {
        let _ = set_immutable(target, false);
        let _ = set_mode(target, 0o644);
    }
}

fn create_empty_placeholder(target: &Path, lock: bool) -> io::Result<()> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(target)?;
    apply_placeholder_perms(target, lock)
}

fn sweep_stale_trash(task_dir: &Path) {
    let Ok(entries) = fs::read_dir(task_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with(".backup.removing.") {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn measure_dir_bytes(dir: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

fn collect_c_dirs_in_slot(parent: &Path, slot: &GeminiTaskSlot, out: &mut Vec<DiscoveredTask>) {
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let task_id = name.to_string_lossy().into_owned();
        if !task_id.starts_with("c_") {
            continue;
        }
        if let Ok(meta) = fs::symlink_metadata(&path)
            && meta.is_dir()
            && !meta.file_type().is_symlink()
        {
            let key = match slot.as_key_prefix() {
                Some(prefix) => format!("{prefix}/{task_id}"),
                None => task_id.clone(),
            };
            out.push(DiscoveredTask {
                slot: slot.clone(),
                task_id,
                key,
                path,
            });
        }
    }
}

/// Discovers all Gemini task directories across both:
/// - Legacy flat layout: `<tasks_dir>/c_*`
/// - Multi-user slot layout: `<tasks_dir>/users/<slot>/c_*`
///
/// Explicitly skips the `<tasks_dir>/users` container itself and hidden directories.
pub fn discover_gemini_task_dirs(tasks_dir: &Path) -> io::Result<Vec<DiscoveredTask>> {
    let mut tasks = Vec::new();
    if !tasks_dir.is_dir() {
        return Ok(tasks);
    }
    for entry in fs::read_dir(tasks_dir)? {
        let Ok(entry) = entry else {
            continue;
        };
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_dir() || meta.file_type().is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with("c_") {
            let task_id = name_str.into_owned();
            tasks.push(DiscoveredTask {
                slot: GeminiTaskSlot::Legacy,
                key: task_id.clone(),
                task_id,
                path,
            });
        } else if name_str == "users"
            && let Ok(user_entries) = fs::read_dir(&path)
        {
            for user_entry in user_entries.flatten() {
                let slot_name = user_entry.file_name().to_string_lossy().into_owned();
                if slot_name.starts_with('.') {
                    continue;
                }
                let user_path = user_entry.path();
                if let Ok(umeta) = fs::symlink_metadata(&user_path)
                    && umeta.is_dir()
                    && !umeta.file_type().is_symlink()
                {
                    let slot = GeminiTaskSlot::User(slot_name);
                    collect_c_dirs_in_slot(&user_path, &slot, &mut tasks);
                }
            }
        }
    }
    tasks.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(tasks)
}

/// Returns all directories that macOS `launchd` `WatchPaths` must monitor
/// because `WatchPaths` is non-recursive:
/// - `<gemini_root>` (`~/.gemini`, when parent of `tasks`, catches first-time `tasks/` creation)
/// - `<tasks_dir>` (`~/.gemini/tasks`, catches legacy `c_*` and `users/` creation)
/// - `<tasks_dir>/users` (catches creation of new `<user_id>/` profiles)
/// - `<tasks_dir>/users/<user_id>` for each existing user profile (catches new `c_*` tasks)
pub fn watch_dirs(tasks_dir: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if tasks_dir.file_name().and_then(|n| n.to_str()) == Some("tasks")
        && let Some(parent) = tasks_dir.parent()
        && parent.is_dir()
    {
        paths.push(parent.to_path_buf());
    }
    paths.push(tasks_dir.to_path_buf());
    let users_dir = tasks_dir.join("users");
    if let Ok(meta) = fs::symlink_metadata(&users_dir)
        && meta.is_dir()
    {
        paths.push(users_dir.clone());
        if let Ok(entries) = fs::read_dir(&users_dir) {
            let mut user_paths = Vec::new();
            for entry in entries.flatten() {
                if entry.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                let p = entry.path();
                if let Ok(umeta) = fs::symlink_metadata(&p)
                    && umeta.is_dir()
                    && !umeta.file_type().is_symlink()
                {
                    user_paths.push(p);
                }
            }
            user_paths.sort();
            paths.extend(user_paths);
        }
    }
    paths
}

pub fn inspect_tasks(
    tasks_dir: &Path,
    whitelist: &BTreeSet<String>,
) -> (BackupStats, Vec<GeminiTaskInfo>, Vec<WatchedRootSummary>) {
    let discovered = discover_gemini_task_dirs(tasks_dir).unwrap_or_default();
    let mut stats = BackupStats {
        total_tasks: discovered.len(),
        ..Default::default()
    };

    let mut slot_counts: BTreeMap<GeminiTaskSlot, (PathBuf, usize, usize)> = BTreeMap::new();
    slot_counts.insert(GeminiTaskSlot::Legacy, (tasks_dir.to_path_buf(), 0, 0));

    let users_dir = tasks_dir.join("users");
    if let Ok(entries) = fs::read_dir(&users_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let p = entry.path();
            if let Ok(meta) = fs::symlink_metadata(&p)
                && meta.is_dir()
                && !meta.file_type().is_symlink()
            {
                slot_counts.insert(GeminiTaskSlot::User(name), (p, 0, 0));
            }
        }
    }

    let mut infos = Vec::with_capacity(discovered.len());
    for task in discovered {
        let backup = task.path.join("backup");
        let whitelisted = is_task_whitelisted(&task, whitelist);
        let modified = fs::symlink_metadata(&backup)
            .and_then(|m| m.modified())
            .or_else(|_| fs::symlink_metadata(&task.path).and_then(|m| m.modified()))
            .ok();

        let status = if whitelisted {
            stats.whitelisted_tasks += 1;
            TaskBackupStatus::Whitelisted
        } else {
            match fs::symlink_metadata(&backup) {
                Ok(meta) if meta.file_type().is_symlink() => TaskBackupStatus::SkippedOther,
                Ok(meta) if meta.is_file() && meta.len() == 0 => {
                    stats.protected_tasks += 1;
                    if is_immutable(&backup) {
                        stats.locked_tasks += 1;
                        TaskBackupStatus::ProtectedLocked
                    } else {
                        TaskBackupStatus::ProtectedReadOnly
                    }
                }
                Ok(meta) if meta.is_dir() => {
                    stats.unprotected_dirs += 1;
                    TaskBackupStatus::UnprotectedDir
                }
                Ok(_) => TaskBackupStatus::SkippedOther,
                Err(_) => TaskBackupStatus::UnprotectedEmpty,
            }
        };

        if let Some((_, total, protected)) = slot_counts.get_mut(&task.slot) {
            *total += 1;
            if matches!(
                status,
                TaskBackupStatus::ProtectedLocked | TaskBackupStatus::ProtectedReadOnly
            ) {
                *protected += 1;
            }
        }

        infos.push(GeminiTaskInfo {
            slot: task.slot,
            task_id: task.task_id,
            key: task.key,
            path: task.path,
            status,
            modified,
        });
    }

    // Sort newest modified first, then by key
    infos.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.key.cmp(&b.key)));

    let mut roots = Vec::with_capacity(slot_counts.len());
    for (slot, (path, total_tasks, protected_tasks)) in slot_counts {
        if matches!(slot, GeminiTaskSlot::User(_)) {
            stats.user_slots += 1;
        }
        let exists = path.is_dir();
        roots.push(WatchedRootSummary {
            path,
            slot,
            exists,
            total_tasks,
            protected_tasks,
        });
    }

    (stats, infos, roots)
}

#[allow(dead_code)]
pub fn inspect_backup_stats(tasks_dir: &Path) -> BackupStats {
    let (stats, _, _) = inspect_tasks(tasks_dir, &BTreeSet::new());
    stats
}

#[allow(dead_code)]
pub fn run_intercept(tasks_dir: &Path, lock: bool, dry_run: bool) -> io::Result<BackupSummary> {
    run_intercept_with_whitelist(tasks_dir, lock, dry_run, &BTreeSet::new(), false)
}

pub fn run_intercept_with_whitelist(
    tasks_dir: &Path,
    lock: bool,
    dry_run: bool,
    whitelist: &BTreeSet<String>,
    record_events: bool,
) -> io::Result<BackupSummary> {
    if !tasks_dir.is_dir() {
        return Ok(BackupSummary::default());
    }
    let mut summary = BackupSummary::default();
    let mut events = Vec::new();
    let pid = std::process::id();

    for task in discover_gemini_task_dirs(tasks_dir)? {
        summary.matched += 1;
        if is_task_whitelisted(&task, whitelist) {
            summary.skipped += 1;
            continue;
        }

        let backup = task.path.join("backup");

        if !dry_run {
            sweep_stale_trash(&task.path);
        }

        match fs::symlink_metadata(&backup) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if dry_run || create_empty_placeholder(&backup, lock).is_ok() {
                    summary.preblocked += 1;
                    if record_events && !dry_run {
                        events.push(GuardEvent::now(
                            task.slot.event_slot_name(),
                            task.task_id,
                            GuardEventAction::PreemptPlaceholder,
                            0,
                        ));
                    }
                } else {
                    summary.failed += 1;
                }
            }
            Err(_) => {
                summary.failed += 1;
            }
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    summary.skipped += 1;
                    continue;
                }
                if meta.is_file() {
                    if meta.len() > 0 {
                        summary.skipped += 1;
                        continue;
                    }
                    if !dry_run && lock && !is_immutable(&backup) {
                        let _ = apply_placeholder_perms(&backup, true);
                    }
                    summary.already += 1;
                    continue;
                }
                if !meta.is_dir() {
                    summary.skipped += 1;
                    continue;
                }

                if dry_run {
                    summary.converted += 1;
                    continue;
                }

                let reclaimed = measure_dir_bytes(&backup);
                let trash = task.path.join(format!(".backup.removing.{pid}"));
                let _ = fs::remove_dir_all(&trash);
                if fs::rename(&backup, &trash).is_ok()
                    && create_empty_placeholder(&backup, lock).is_ok()
                {
                    let _ = fs::remove_dir_all(&trash);
                    summary.converted += 1;
                    summary.reclaimed_bytes = summary.reclaimed_bytes.saturating_add(reclaimed);
                    if record_events {
                        events.push(GuardEvent::now(
                            task.slot.event_slot_name(),
                            task.task_id,
                            GuardEventAction::CleanAndLock,
                            reclaimed,
                        ));
                    }
                } else {
                    summary.failed += 1;
                }
            }
        }
    }

    if record_events && !events.is_empty() {
        append_events_default(&events);
    }

    Ok(summary)
}

/// Applies per-session whitelist state directly to a single task directory:
/// - `whitelisted = true`: unlocks `uchg` and removes Sweeper's 0-byte placeholder file.
/// - `whitelisted = false`: re-creates (or converts) the 0-byte placeholder (+ optional `uchg`).
pub fn set_task_whitelisted(
    task_dir: &Path,
    slot_name: &str,
    task_id: &str,
    whitelisted: bool,
    lock: bool,
    record_events: bool,
) -> io::Result<()> {
    let backup = task_dir.join("backup");
    if whitelisted {
        if let Ok(meta) = fs::symlink_metadata(&backup)
            && meta.is_file()
            && !meta.file_type().is_symlink()
            && meta.len() == 0
        {
            unlock_if_needed(&backup);
            fs::remove_file(&backup)?;
        }
        if record_events {
            append_events_default(&[GuardEvent::now(
                slot_name,
                task_id,
                GuardEventAction::UnlockWhitelist,
                0,
            )]);
        }
        return Ok(());
    }

    match fs::symlink_metadata(&backup) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            create_empty_placeholder(&backup, lock)?;
            if record_events {
                append_events_default(&[GuardEvent::now(
                    slot_name,
                    task_id,
                    GuardEventAction::PreemptPlaceholder,
                    0,
                )]);
            }
            Ok(())
        }
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {
            let reclaimed = measure_dir_bytes(&backup);
            let trash = task_dir.join(format!(".backup.removing.{}", std::process::id()));
            let _ = fs::remove_dir_all(&trash);
            fs::rename(&backup, &trash)?;
            create_empty_placeholder(&backup, lock)?;
            let _ = fs::remove_dir_all(&trash);
            if record_events {
                append_events_default(&[GuardEvent::now(
                    slot_name,
                    task_id,
                    GuardEventAction::CleanAndLock,
                    reclaimed,
                )]);
            }
            Ok(())
        }
        Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() && meta.len() == 0 => {
            apply_placeholder_perms(&backup, lock)
        }
        Ok(_) => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn run_restore(tasks_dir: &Path, dry_run: bool) -> io::Result<RestoreSummary> {
    if !tasks_dir.is_dir() {
        return Ok(RestoreSummary::default());
    }
    let mut summary = RestoreSummary::default();

    for task in discover_gemini_task_dirs(tasks_dir)? {
        summary.matched += 1;
        let backup = task.path.join("backup");

        if !dry_run {
            sweep_stale_trash(&task.path);
        }

        let Ok(meta) = fs::symlink_metadata(&backup) else {
            summary.skipped += 1;
            continue;
        };

        // Safety boundary: only remove 0-byte regular placeholder files.
        if meta.is_file() && !meta.file_type().is_symlink() && meta.len() == 0 {
            if dry_run {
                summary.restored += 1;
                continue;
            }
            unlock_if_needed(&backup);
            if fs::remove_file(&backup).is_ok() {
                summary.restored += 1;
            } else {
                summary.failed += 1;
            }
        } else {
            summary.skipped += 1;
        }
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_tasks_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sweeper-gemini-backup-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn intercept_preblocks_converts_skips_and_restores_safely() {
        let root = temp_tasks_dir("lifecycle");

        // 1. New task without backup -> should be preblocked
        let t_new = root.join("c_0001");
        fs::create_dir_all(&t_new).unwrap();

        // 2. Task with existing backup dir -> should be atomically converted to 0-byte file
        let t_dir = root.join("c_0002");
        fs::create_dir_all(t_dir.join("backup/sub")).unwrap();
        fs::write(t_dir.join("backup/sub/file.txt"), b"heavy backup").unwrap();

        // 3. Task with non-empty regular file -> must be skipped
        let t_nonempty = root.join("c_0003");
        fs::create_dir_all(&t_nonempty).unwrap();
        fs::write(t_nonempty.join("backup"), b"user data").unwrap();

        // 4. Non c_* directory -> ignored
        let other = root.join("other_dir");
        fs::create_dir_all(&other).unwrap();

        let summary = run_intercept(&root, false, false).unwrap();
        assert_eq!(summary.matched, 3);
        assert_eq!(summary.preblocked, 1);
        assert_eq!(summary.converted, 1);
        assert_eq!(summary.skipped, 1);
        assert_eq!(summary.failed, 0);
        assert_eq!(summary.reclaimed_bytes, 12);

        let stats = inspect_backup_stats(&root);
        assert_eq!(stats.total_tasks, 3);
        assert_eq!(stats.protected_tasks, 2);
        assert_eq!(stats.unprotected_dirs, 0);

        assert!(fs::metadata(t_new.join("backup")).unwrap().is_file());
        assert_eq!(fs::metadata(t_new.join("backup")).unwrap().len(), 0);
        assert!(fs::metadata(t_dir.join("backup")).unwrap().is_file());
        assert_eq!(fs::metadata(t_dir.join("backup")).unwrap().len(), 0);
        assert_eq!(fs::read(t_nonempty.join("backup")).unwrap(), b"user data");

        // Restore must remove ONLY 0-byte placeholder files and preserve non-empty file
        let restored = run_restore(&root, false).unwrap();
        assert_eq!(restored.matched, 3);
        assert_eq!(restored.restored, 2);
        assert_eq!(restored.skipped, 1);
        assert_eq!(restored.failed, 0);

        assert!(!t_new.join("backup").exists());
        assert!(!t_dir.join("backup").exists());
        assert_eq!(fs::read(t_nonempty.join("backup")).unwrap(), b"user data");

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn intercept_skips_symlinks() {
        use std::os::unix::fs::symlink;

        let root = temp_tasks_dir("symlink");
        let task = root.join("c_link");
        let target = root.join("real_workspace");
        fs::create_dir_all(&task).unwrap();
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("keep.txt"), b"important").unwrap();
        symlink(&target, task.join("backup")).unwrap();

        let summary = run_intercept(&root, false, false).unwrap();
        assert_eq!(summary.skipped, 1);
        assert_eq!(summary.converted, 0);
        assert!(target.join("keep.txt").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn intercept_and_watch_dirs_support_multi_user_tasks_layout() {
        let base = temp_tasks_dir("multi-user");
        let root = base.join("tasks");
        fs::create_dir_all(&root).unwrap();

        // Legacy flat task
        let legacy_task = root.join("c_legacy01");
        fs::create_dir_all(&legacy_task).unwrap();

        // New multi-user tasks under users/user1 and users/user2
        let u1_task_dir = root.join("users/user1/c_u1_dir");
        fs::create_dir_all(u1_task_dir.join("backup/nested")).unwrap();
        fs::write(u1_task_dir.join("backup/nested/blob.bin"), b"heavy").unwrap();

        let u2_task_new = root.join("users/user2/c_u2_new");
        fs::create_dir_all(&u2_task_new).unwrap();

        // Hidden dir under users/ and non-c_* dir under user1/ must be ignored
        fs::create_dir_all(root.join("users/.hidden/c_ignored")).unwrap();
        fs::create_dir_all(root.join("users/user1/misc_dir")).unwrap();

        let watched = watch_dirs(&root);
        assert_eq!(
            watched,
            vec![
                base.clone(),
                root.clone(),
                root.join("users"),
                root.join("users/user1"),
                root.join("users/user2"),
            ]
        );

        let discovered = discover_gemini_task_dirs(&root).unwrap();
        assert_eq!(discovered.len(), 3);
        assert!(discovered.iter().all(|t| t.task_id != "users"));
        assert!(discovered.iter().any(|t| t.key == "c_legacy01"));
        assert!(discovered.iter().any(|t| t.key == "user1/c_u1_dir"));
        assert!(discovered.iter().any(|t| t.key == "user2/c_u2_new"));

        let summary = run_intercept(&root, false, false).unwrap();
        assert_eq!(summary.matched, 3);
        assert_eq!(summary.preblocked, 2);
        assert_eq!(summary.converted, 1);
        assert_eq!(summary.failed, 0);

        let stats = inspect_backup_stats(&root);
        assert_eq!(stats.total_tasks, 3);
        assert_eq!(stats.protected_tasks, 3);
        assert_eq!(stats.unprotected_dirs, 0);
        assert_eq!(stats.user_slots, 2);

        assert!(fs::metadata(u1_task_dir.join("backup")).unwrap().is_file());
        assert_eq!(fs::metadata(u1_task_dir.join("backup")).unwrap().len(), 0);
        assert!(fs::metadata(u2_task_new.join("backup")).unwrap().is_file());

        let restored = run_restore(&root, false).unwrap();
        assert_eq!(restored.matched, 3);
        assert_eq!(restored.restored, 3);
        assert_eq!(restored.failed, 0);
        assert!(!u1_task_dir.join("backup").exists());
        assert!(!u2_task_new.join("backup").exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn per_session_whitelist_skips_intercept_and_toggles_cleanly() {
        let root = temp_tasks_dir("whitelist");
        let u1_task = root.join("users/user1/c_keepme01");
        let u2_task = root.join("users/user1/c_lockme02");
        fs::create_dir_all(&u1_task).unwrap();
        fs::create_dir_all(&u2_task).unwrap();

        // First intercept both
        let s1 = run_intercept(&root, false, false).unwrap();
        assert_eq!(s1.preblocked, 2);
        assert!(u1_task.join("backup").is_file());

        // Whitelist u1_task -> unlocks & removes 0-byte placeholder
        set_task_whitelisted(&u1_task, "user1", "c_keepme01", true, false, false).unwrap();
        assert!(!u1_task.join("backup").exists());

        let mut wl = BTreeSet::new();
        wl.insert("user1/c_keepme01".to_owned());

        // Subsequent intercept must skip whitelisted task
        let s2 = run_intercept_with_whitelist(&root, false, false, &wl, false).unwrap();
        assert_eq!(s2.matched, 2);
        assert_eq!(s2.skipped, 1);
        assert_eq!(s2.already, 1);
        assert!(!u1_task.join("backup").exists());

        let (stats, infos, _) = inspect_tasks(&root, &wl);
        assert_eq!(stats.whitelisted_tasks, 1);
        assert_eq!(stats.protected_tasks, 1);
        assert!(
            infos
                .iter()
                .any(|t| t.key == "user1/c_keepme01" && t.status == TaskBackupStatus::Whitelisted)
        );

        // Remove from whitelist -> re-locks placeholder
        set_task_whitelisted(&u1_task, "user1", "c_keepme01", false, false, false).unwrap();
        assert!(u1_task.join("backup").is_file());

        let _ = fs::remove_dir_all(&root);
    }
}
