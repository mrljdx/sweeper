use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BackupSummary {
    pub matched: usize,
    pub preblocked: usize,
    pub converted: usize,
    pub already: usize,
    pub skipped: usize,
    pub failed: usize,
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
    pub unprotected_dirs: usize,
}

pub fn default_tasks_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".gemini").join("tasks"))
}

#[cfg(target_os = "macos")]
fn set_immutable(path: &Path, immutable: bool) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::macos::fs::MetadataExt;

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

fn task_dirs(tasks_dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    for entry in fs::read_dir(tasks_dir)? {
        let Ok(entry) = entry else {
            continue;
        };
        let path = entry.path();
        if !entry.file_name().to_string_lossy().starts_with("c_") {
            continue;
        }
        if let Ok(meta) = fs::symlink_metadata(&path)
            && meta.is_dir()
        {
            dirs.push(path);
        }
    }
    dirs.sort();
    Ok(dirs)
}

pub fn inspect_backup_stats(tasks_dir: &Path) -> BackupStats {
    let Ok(dirs) = task_dirs(tasks_dir) else {
        return BackupStats::default();
    };
    let mut stats = BackupStats {
        total_tasks: dirs.len(),
        ..Default::default()
    };
    for task_dir in dirs {
        let backup = task_dir.join("backup");
        let Ok(meta) = fs::symlink_metadata(&backup) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_file() && meta.len() == 0 {
            stats.protected_tasks += 1;
        } else if meta.is_dir() {
            stats.unprotected_dirs += 1;
        }
    }
    stats
}

pub fn run_intercept(tasks_dir: &Path, lock: bool, dry_run: bool) -> io::Result<BackupSummary> {
    if !tasks_dir.is_dir() {
        return Ok(BackupSummary::default());
    }
    let mut summary = BackupSummary::default();
    let pid = std::process::id();

    for task_dir in task_dirs(tasks_dir)? {
        summary.matched += 1;
        let backup = task_dir.join("backup");

        if !dry_run {
            sweep_stale_trash(&task_dir);
        }

        match fs::symlink_metadata(&backup) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if dry_run || create_empty_placeholder(&backup, lock).is_ok() {
                    summary.preblocked += 1;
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

                let trash = task_dir.join(format!(".backup.removing.{pid}"));
                let _ = fs::remove_dir_all(&trash);
                if fs::rename(&backup, &trash).is_ok()
                    && create_empty_placeholder(&backup, lock).is_ok()
                {
                    let _ = fs::remove_dir_all(&trash);
                    summary.converted += 1;
                } else {
                    summary.failed += 1;
                }
            }
        }
    }
    Ok(summary)
}

pub fn run_restore(tasks_dir: &Path, dry_run: bool) -> io::Result<RestoreSummary> {
    if !tasks_dir.is_dir() {
        return Ok(RestoreSummary::default());
    }
    let mut summary = RestoreSummary::default();

    for task_dir in task_dirs(tasks_dir)? {
        summary.matched += 1;
        let backup = task_dir.join("backup");

        if !dry_run {
            sweep_stale_trash(&task_dir);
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
}
