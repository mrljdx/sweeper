pub(super) mod contents;

use std::collections::hash_map::DefaultHasher;
use std::ffi::OsStr;
use std::fs::{self, Metadata};
use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rayon::prelude::*;

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

/// A metadata fingerprint binds a review selection to a particular tree at a particular path.
/// Contents stay private. No file data or symlink target is read while building the signature.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PathStamp {
    path: PathBuf,
    is_dir: bool,
    allow_vcs: bool,
    tree: Tree,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Tree {
    digest: u64,
    files: u64,
    bytes: u64,
    latest: SystemTime,
}

impl PathStamp {
    pub fn inspect(
        path: &Path,
        on_files: &(impl Fn(u64, u64) -> bool + Sync),
    ) -> io::Result<(Self, u64, u64)> {
        Self::inspect_inner(path, false, on_files)
    }

    pub(crate) fn inspect_backup(
        path: &Path,
        on_files: &(impl Fn(u64, u64) -> bool + Sync),
    ) -> io::Result<(Self, u64, u64)> {
        Self::inspect_inner(path, true, on_files)
    }

    fn inspect_inner(
        path: &Path,
        allow_vcs: bool,
        on_files: &(impl Fn(u64, u64) -> bool + Sync),
    ) -> io::Result<(Self, u64, u64)> {
        let root_meta = check_path(path, allow_vcs)?;
        let before = metadata_digest(&root_meta)?;
        let parent = path.parent().ok_or_else(|| invalid("卷根目录受保护"))?;
        let parent_metadata = fs::metadata(parent)?;
        let tree = inspect_entry(path, &parent_metadata, 0, allow_vcs, on_files)?;
        if metadata_digest(&check_path(path, allow_vcs)?)? != before {
            return Err(invalid("读取期间目标发生变化，请重新扫描"));
        }
        let (bytes, files) = (tree.bytes, tree.files);
        Ok((
            Self {
                path: path.to_owned(),
                is_dir: root_meta.is_dir(),
                allow_vcs,
                tree,
            },
            bytes,
            files,
        ))
    }

    pub fn latest_modified(&self) -> SystemTime {
        self.tree.latest
    }

    pub(crate) fn size_bytes(&self) -> u64 {
        self.tree.bytes
    }

    pub(crate) fn allows_vcs(&self) -> bool {
        self.allow_vcs
    }

    pub(super) fn verify(&self, path: &Path) -> io::Result<bool> {
        if self.path != path {
            return Err(invalid("路径与扫描记录不符，请重新扫描"));
        }
        if crate::scanner::active_agent_cache(path) {
            return Err(invalid("应用正在使用此缓存，请关闭应用后重新扫描"));
        }
        let (current, _, _) = Self::inspect_inner(path, self.allow_vcs, &|_, _| true)?;
        if current != *self || crate::scanner::active_agent_cache(path) {
            return Err(invalid("扫描后内容已变更，请重新扫描"));
        }
        Ok(self.is_dir)
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn version_control_marker(name: &OsStr) -> bool {
    [".git", ".svn", ".hg"]
        .iter()
        .any(|marker| name.eq_ignore_ascii_case(marker))
}

fn check_path(path: &Path, allow_vcs: bool) -> io::Result<Metadata> {
    if !path.is_absolute() || fs::canonicalize(path)? != path {
        return Err(invalid("路径包含符号链接或已改变"));
    }
    let meta = fs::symlink_metadata(path)?;
    if !(meta.is_dir() || meta.is_file()) || is_link(&meta) {
        return Err(invalid("跳过链接和特殊文件"));
    }
    if !allow_vcs && path.iter().any(version_control_marker) {
        return Err(invalid("版本库元数据受保护"));
    }
    Ok(meta)
}

fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Skip all reparse points, including junctions and mounted volumes.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

fn digest<T: Hash>(value: T) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

fn metadata_digest(meta: &Metadata) -> io::Result<u64> {
    let general = (
        meta.modified()?,
        meta.len(),
        meta.file_type(),
        meta.permissions().readonly(),
    );
    #[cfg(unix)]
    return Ok(digest((
        general,
        meta.dev(),
        meta.ino(),
        meta.mode(),
        meta.ctime(),
        meta.ctime_nsec(),
    )));
    #[cfg(not(unix))]
    Ok(digest((general, meta.created().ok())))
}

fn ensure_same_volume(meta: &Metadata, parent: &Metadata) -> io::Result<()> {
    #[cfg(unix)]
    if meta.dev() != parent.dev() {
        return Err(invalid("目录包含挂载点"));
    }
    #[cfg(not(unix))]
    let _ = (meta, parent);
    Ok(())
}

fn disk_usage(meta: &Metadata) -> u64 {
    #[cfg(unix)]
    return meta.blocks().saturating_mul(512);
    #[cfg(not(unix))]
    meta.len()
}

fn progress(keep_going: bool) -> io::Result<()> {
    if keep_going {
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::Interrupted, "扫描已取消"))
    }
}

impl Tree {
    fn entry(meta: &Metadata) -> io::Result<Self> {
        Ok(Self {
            digest: metadata_digest(meta)?,
            files: u64::from(meta.is_file()),
            bytes: if meta.is_file() { disk_usage(meta) } else { 0 },
            latest: meta.modified()?,
        })
    }

    // Directory iteration order can change between scans. Mix each child's name with its
    // entire fingerprint before combining siblings using an order-independent operation.
    fn include(&mut self, path: &Path, child: Self) {
        self.digest = self
            .digest
            .wrapping_add(digest((path.file_name(), child.digest)));
        self.files = self.files.saturating_add(child.files);
        self.bytes = self.bytes.saturating_add(child.bytes);
        self.latest = self.latest.max(child.latest);
    }
}

fn inspect_entry(
    path: &Path,
    parent_meta: &Metadata,
    depth: usize,
    allow_vcs: bool,
    on_files: &(impl Fn(u64, u64) -> bool + Sync),
) -> io::Result<Tree> {
    progress(on_files(0, 0))?;
    let meta = fs::symlink_metadata(path)?;
    ensure_same_volume(&meta, parent_meta)?;
    if is_link(&meta) || depth > 128 {
        return Err(invalid("目录层级或链接已改变"));
    }
    let mut tree = Tree::entry(&meta)?;
    if !meta.is_dir() {
        if !meta.is_file() {
            return Err(invalid("目录内包含特殊文件"));
        }
        progress(on_files(tree.files, tree.bytes))?;
        return Ok(tree);
    }

    let mut subdirectories = Vec::new();
    let mut batch_files = 0;
    let mut batch_bytes: u64 = 0;
    for (i, entry) in fs::read_dir(path)?.enumerate() {
        if i % 128 == 0 {
            progress(on_files(batch_files, batch_bytes))?;
            batch_files = 0;
            batch_bytes = 0;
        }
        let entry = entry?;
        if !allow_vcs && version_control_marker(&entry.file_name()) {
            return Err(invalid("目录中包含版本库或工作树，已跳过"));
        }
        let child = entry.path();
        let child_meta = fs::symlink_metadata(&child)?;
        ensure_same_volume(&child_meta, &meta)?;
        // A symlink inside a cache moves with its enclosing directory. Its metadata
        // participates in the fingerprint, but its target never participates in traversal.
        if is_link(&child_meta) {
            #[cfg(windows)]
            return Err(invalid("目录包含重解析点"));
            #[cfg(not(windows))]
            tree.include(&child, Tree::entry(&child_meta)?);
        } else if child_meta.is_dir() {
            subdirectories.push(child);
        } else if child_meta.is_file() {
            let item = Tree::entry(&child_meta)?;
            batch_files += 1;
            batch_bytes = batch_bytes.saturating_add(item.bytes);
            tree.include(&child, item);
        } else {
            return Err(invalid("目录内包含特殊文件"));
        }
    }
    progress(on_files(batch_files, batch_bytes))?;
    let children: Vec<Tree> = subdirectories
        .par_iter()
        .map(|child| inspect_entry(child, &meta, depth + 1, allow_vcs, on_files))
        .collect::<io::Result<_>>()?;
    for (child, contents) in subdirectories.iter().zip(children) {
        tree.include(child, contents);
    }
    if metadata_digest(&fs::symlink_metadata(path)?)? != metadata_digest(&meta)? {
        return Err(invalid("读取期间目录发生变化，请重新扫描"));
    }
    Ok(tree)
}
