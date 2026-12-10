//! Read-only size breakdown, using the same allocated-byte and traversal rules as a scan.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum EntryKind {
    Folder,
    File,
    Link,
    Unavailable,
}

#[derive(Debug)]
pub(crate) struct SizeEntry {
    pub path: PathBuf,
    pub kind: EntryKind,
    pub bytes: Option<u64>,
    pub files: u64,
}

pub(crate) enum Contents {
    File(u64),
    Folder(Vec<SizeEntry>),
}

pub(crate) fn read_contents(
    root: &Path,
    path: &Path,
    allow_vcs: bool,
    cancelled: &AtomicBool,
) -> io::Result<Contents> {
    progress(!cancelled.load(Ordering::Relaxed))?;
    if !path.starts_with(root) {
        return Err(invalid("路径超出所选目录"));
    }
    let root_meta = check_path(root, allow_vcs)?;
    let meta = check_path(path, allow_vcs)?;
    ensure_same_volume(&meta, &root_meta)?;
    if meta.is_file() {
        return Ok(Contents::File(disk_usage(&meta)));
    }
    let unchanged = metadata_digest(&meta)?;
    let keep_going = |_: u64, _: u64| !cancelled.load(Ordering::Relaxed);
    let mut paths = Vec::new();
    for entry in fs::read_dir(path)? {
        progress(keep_going(0, 0))?;
        paths.push(entry?.path());
    }
    let mut entries: Vec<_> = paths
        .into_par_iter()
        .map(|child| {
            let measured = (|| -> io::Result<_> {
                progress(keep_going(0, 0))?;
                let info = fs::symlink_metadata(&child)?;
                ensure_same_volume(&info, &meta)?;
                if is_link(&info) {
                    return Ok((EntryKind::Link, None, 0));
                }
                if !allow_vcs && child.file_name().is_some_and(version_control_marker) {
                    return Err(invalid("版本库元数据受保护"));
                }
                if info.is_file() {
                    return Ok((EntryKind::File, Some(disk_usage(&info)), 1));
                }
                if !info.is_dir() {
                    return Err(invalid("特殊文件"));
                }
                let tree = inspect_entry(&child, &meta, 1, allow_vcs, &keep_going)?;
                Ok((EntryKind::Folder, Some(tree.bytes), tree.files))
            })();
            let (kind, bytes, files) = measured.unwrap_or((EntryKind::Unavailable, None, 0));
            SizeEntry {
                path: child,
                kind,
                bytes,
                files,
            }
        })
        .collect();
    progress(keep_going(0, 0))?;
    if metadata_digest(&check_path(path, allow_vcs)?)? != unchanged {
        return Err(invalid("读取期间目录已改变"));
    }
    entries.sort_unstable_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));
    Ok(Contents::Folder(entries))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigated_sizes_match_the_snapshot_without_following_links() {
        let dir =
            std::env::temp_dir().join(format!("sweeper-directory-detail-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let root = dir.canonicalize().unwrap();
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _fixture = Fixture(root.clone());
        let sub = root.join("objects");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("one"), vec![42; 5200]).unwrap();
        fs::write(root.join("index"), b"cache index").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&sub, root.join("alias")).unwrap();
        let cancel = AtomicBool::new(false);
        let Contents::Folder(children) = read_contents(&root, &root, false, &cancel).unwrap()
        else {
            panic!("expected directory");
        };
        let (_, bytes, files) = PathStamp::inspect(&root, &|_, _| true).unwrap();
        assert_eq!(children.iter().filter_map(|e| e.bytes).sum::<u64>(), bytes);
        assert_eq!(children.iter().map(|e| e.files).sum::<u64>(), files);
        let Contents::Folder(entries) = read_contents(&root, &sub, false, &cancel).unwrap() else {
            panic!("expected directory");
        };
        let Contents::File(size) =
            read_contents(&root, &sub.join("one"), false, &cancel).unwrap()
        else {
            panic!("expected file");
        };
        assert_eq!(entries[0].bytes, Some(size));
        #[cfg(unix)]
        {
            assert!(
                children
                    .iter()
                    .any(|e| e.kind == EntryKind::Link && e.bytes.is_none())
            );
            assert!(read_contents(&root, &root.join("alias"), false, &cancel).is_err());
        }
        assert!(read_contents(&root, root.parent().unwrap(), false, &cancel).is_err());
        cancel.store(true, Ordering::Relaxed);
        assert!(read_contents(&root, &root, false, &cancel).is_err());
    }
}
