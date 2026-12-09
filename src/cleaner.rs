mod stamp;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub use stamp::PathStamp;
pub(crate) use stamp::contents::{Contents, EntryKind, SizeEntry, read_contents};

use crate::model::ScanSnapshot;

/// Only an actual, unsuccessful recycle operation can create a permanent-deletion token.
#[derive(Clone, Debug)]
pub struct TrashFailure {
    pub path: PathBuf,
    pub reason: String,
    stamp: PathStamp,
}

#[derive(Clone, Debug, Default)]
pub struct CleanupReport {
    pub moved: Vec<PathBuf>,
    pub trash_locations: HashMap<PathBuf, PathBuf>,
    pub deleted: Vec<PathBuf>,
    pub skipped: Vec<(PathBuf, String)>,
    pub failed: Vec<TrashFailure>,
    pub errors: Vec<(PathBuf, String)>,
}

pub fn move_to_trash(snapshot: &ScanSnapshot, paths: &[PathBuf]) -> CleanupReport {
    recycle_with(snapshot, paths, &system_trash)
}

fn recycle_with(
    snapshot: &ScanSnapshot,
    paths: &[PathBuf],
    trash: &impl Fn(&Path, bool) -> io::Result<Option<PathBuf>>,
) -> CleanupReport {
    let candidates: HashMap<_, _> = snapshot
        .projects
        .iter()
        .flat_map(|project| &project.artifacts)
        .map(|a| (&a.path, &a.stamp))
        .chain(snapshot.ai_temps.iter().map(|a| (&a.path, &a.stamp)))
        .chain(
            snapshot
                .global_caches
                .iter()
                .filter(|a| !a.inspect_only())
                .map(|a| (&a.path, &a.stamp)),
        )
        .collect();
    let protected: BTreeSet<_> = snapshot
        .global_caches
        .iter()
        .filter(|a| a.inspect_only())
        .map(|a| a.path.clone())
        .collect();
    let mut paths: Vec<_> = paths.iter().collect();
    paths.sort();
    paths.dedup();

    let mut report = CleanupReport::default();
    let mut reviewed = HashSet::new();
    let running = std::env::current_exe()
        .ok()
        .and_then(|p| p.canonicalize().ok());
    for path in paths {
        if crate::model::overlaps_path(&protected, path) {
            report
                .skipped
                .push((path.clone(), "仅供查看的缓存受保护".into()));
            continue;
        }
        let Some(&stamp) = candidates.get(path) else {
            report
                .skipped
                .push((path.clone(), "不在本次扫描结果中".into()));
            continue;
        };
        if running.as_ref().is_some_and(|exe| exe.starts_with(path)) {
            report
                .skipped
                .push((path.clone(), "该目录包含正在运行的 Sweeper。".into()));
            continue;
        }
        if is_protected(path, snapshot) {
            report
                .skipped
                .push((path.clone(), "扫描目录、卷或用户目录受保护".into()));
            continue;
        }
        if path.ancestors().skip(1).any(|p| reviewed.contains(p)) {
            report
                .skipped
                .push((path.clone(), "已包含在勾选的父目录中".into()));
            continue;
        }
        reviewed.insert(path.as_path());
        let is_dir = match stamp.verify(path) {
            Ok(is_dir) => is_dir,
            Err(err) => {
                report.skipped.push((path.clone(), skip_reason(err)));
                continue;
            }
        };
        match trash(path, is_dir) {
            Ok(destination) => report.record_move(path, destination),
            Err(err) => {
                if err.kind() == io::ErrorKind::Unsupported {
                    report.errors.push((path.clone(), err.to_string()));
                } else if let Err(change) = stamp.verify(path) {
                    report.skipped.push((path.clone(), skip_reason(change)));
                } else {
                    report.failed.push(TrashFailure {
                        path: path.clone(),
                        reason: err.to_string(),
                        stamp: stamp.clone(),
                    });
                }
            }
        }
    }
    report
}

impl CleanupReport {
    fn record_move(&mut self, path: &Path, destination: Option<PathBuf>) {
        self.moved.push(path.to_owned());
        if let Some(destination) = destination {
            self.trash_locations.insert(path.to_owned(), destination);
        }
    }
}

fn is_protected(path: &Path, snapshot: &ScanSnapshot) -> bool {
    if !path.is_absolute()
        || path.parent().is_none()
        || snapshot.workspace_root.starts_with(path)
        || snapshot
            .projects
            .iter()
            .any(|p| p.root_path.starts_with(path))
    {
        return true;
    }
    let temp = std::env::temp_dir();
    let mut roots = vec![temp];
    if let Some(home) = dirs::home_dir() {
        roots.push(home);
    }
    if roots.iter().any(|root| {
        root.starts_with(path) || fs::canonicalize(root).is_ok_and(|root| root.starts_with(path))
    }) {
        return true;
    }
    if let Some(data_dir) = dirs::data_local_dir()
        && path.starts_with(data_dir.join("Trash"))
    {
        return true;
    }
    path.components().any(|c| {
        let name = c.as_os_str().to_string_lossy();
        name == ".Trash"
            || name == ".Trashes"
            || name.starts_with(".Trash-")
            || name.eq_ignore_ascii_case("$Recycle.Bin")
    })
}

fn skip_reason(err: io::Error) -> String {
    match err.kind() {
        io::ErrorKind::NotFound => "路径已不存在，请重新扫描".to_owned(),
        io::ErrorKind::PermissionDenied => format!("无法复核读取权限：{err}"),
        _ => err.to_string(),
    }
}

/// Called only after the user confirms the permanent fallback for these specific failures.
pub fn delete_failed(failures: &[TrashFailure]) -> CleanupReport {
    retry_with(failures, &system_trash)
}

fn retry_with(
    failures: &[TrashFailure],
    trash: &impl Fn(&Path, bool) -> io::Result<Option<PathBuf>>,
) -> CleanupReport {
    let mut report = CleanupReport::default();
    for item in failures {
        let path = &item.path;
        let is_dir = match item.stamp.verify(path) {
            Ok(is_dir) => is_dir,
            Err(err) => {
                report.skipped.push((path.clone(), skip_reason(err)));
                continue;
            }
        };
        // The trash may now be available, for example after a volume was reconnected.
        match trash(path, is_dir) {
            Ok(destination) => {
                report.record_move(path, destination);
                continue;
            }
            Err(err) if err.kind() == io::ErrorKind::Unsupported => {
                report.errors.push((path.clone(), err.to_string()));
                continue;
            }
            Err(_) => {}
        }
        let result = match item.stamp.verify(path) {
            Ok(true) => fs::remove_dir_all(path),
            Ok(false) => fs::remove_file(path),
            Err(err) => {
                report.skipped.push((path.clone(), skip_reason(err)));
                continue;
            }
        };
        match result {
            Ok(()) => report.deleted.push(path.clone()),
            Err(err) => report
                .errors
                .push((path.clone(), format!("删除未完成，请重新扫描：{err}"))),
        }
    }
    report
}

#[cfg(target_os = "macos")]
fn system_trash(path: &Path, is_dir: bool) -> io::Result<Option<PathBuf>> {
    use objc2_foundation::{NSFileManager, NSURL};

    let url = NSURL::from_path(path, is_dir, None)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "无法表示此文件路径"))?;
    let mut result = None;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, Some(&mut result))
        .map_err(|err| io::Error::other(err.to_string()))?;
    Ok(result.and_then(|url| url.to_file_path()))
}

#[cfg(target_os = "linux")]
fn system_trash(path: &Path, _: bool) -> io::Result<Option<PathBuf>> {
    let output = std::process::Command::new("gio")
        .arg("trash")
        .arg("--")
        .arg(path)
        .output()
        .map_err(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                io::Error::new(io::ErrorKind::Unsupported, "未找到系统回收站工具 gio")
            } else {
                err
            }
        })?;
    if output.status.success() {
        Ok(None)
    } else {
        Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ))
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn system_trash(_: &Path, _: bool) -> io::Result<Option<PathBuf>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "此平台尚未接入系统回收站",
    ))
}

#[cfg(test)]
mod tests;
