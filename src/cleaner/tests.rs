use super::*;
use crate::model::GlobalCacheEntry;
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn recycle(&self, path: &Path, _: bool) -> io::Result<Option<PathBuf>> {
        let destination = self.0.join("fake-bin");
        fs::rename(path, &destination)?;
        Ok(Some(destination))
    }

    fn new() -> Self {
        let base = fs::canonicalize(std::env::temp_dir()).unwrap();
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let root = base.join(format!("sweeper-verification-{}-{id}", std::process::id()));
            match fs::create_dir(&root) {
                Ok(()) => return Self(root),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("{err}"),
            }
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"fixture").unwrap();
        path
    }

    fn snapshot(&self, paths: &[&Path]) -> ScanSnapshot {
        let mut snapshot = ScanSnapshot {
            workspace_root: self.0.clone(),
            ..Default::default()
        };
        for &path in paths {
            let (stamp, size_bytes, file_count) = PathStamp::inspect(path, &|_, _| true).unwrap();
            snapshot.global_caches.push(GlobalCacheEntry {
                path: path.to_path_buf(),
                size_bytes,
                file_count,
                days_since_modified: 0,
                impact: Default::default(),
                stamp,
                name: "Cargo 压缩包".into(),
                ecosystem: "Fixture".into(),
                custom_location: false,
            });
        }
        snapshot
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn unavailable(_: &Path, _: bool) -> io::Result<Option<PathBuf>> {
    Err(io::Error::other("test volume has no trash"))
}

#[test]
fn mixed_batch_processes_only_current_approved_paths() {
    let f = Fixture::new();
    let stable = f.file("scope/cache/item");
    let missing = f.file("scope/gone");
    let changed = f.file("scope/changed");
    let other = f.file("scope/source");
    let parent = stable.parent().unwrap().to_owned();
    let snapshot = f.snapshot(&[&parent, &stable, &missing, &changed]);
    fs::remove_file(&missing).unwrap();
    fs::rename(&changed, f.0.join("before")).unwrap();
    fs::write(&changed, b"new data").unwrap();

    let report = recycle_with(
        &snapshot,
        &[
            stable.clone(),
            parent.clone(),
            parent.clone(),
            missing,
            changed.clone(),
            other.clone(),
        ],
        &|path, is_dir| f.recycle(path, is_dir),
    );
    assert_eq!(report.trash_locations[&parent], f.0.join("fake-bin"));
    assert_eq!(report.moved, [parent]);
    assert_eq!(report.skipped.len(), 4);
    assert!(report.failed.is_empty());
    assert_eq!(fs::read(changed).unwrap(), b"new data");
    assert_eq!(fs::read(other).unwrap(), b"fixture");
}

#[test]
fn failure_leaves_source_and_only_confirmed_failure_is_deleted() {
    let f = Fixture::new();
    let cache = f.file("scope/cache");
    let keep = f.file("scope/keep");
    let report = recycle_with(
        &f.snapshot(&[&cache, &keep]),
        &[cache.clone(), keep.clone()],
        &unavailable,
    );
    assert_eq!(report.failed.len(), 2);
    assert!(cache.is_file());
    assert!(keep.is_file());
    let result = retry_with(&report.failed[..1], &unavailable);
    assert_eq!(result.deleted.as_slice(), std::slice::from_ref(&cache));
    assert!(!cache.exists());
    assert!(keep.is_file());
    assert_eq!(
        retry_with(&report.failed[..1], &unavailable).skipped.len(),
        1
    );
}

#[test]
fn retry_prefers_recovered_trash_and_detects_deep_modification() {
    let f = Fixture::new();
    let deep = f.file("cache/subdir/result");
    let cache = f.0.join("cache");
    let ok = f.file("ok");
    let failed = recycle_with(
        &f.snapshot(&[&cache, &ok]),
        &[cache, ok.clone()],
        &unavailable,
    )
    .failed;
    // Writing the existing leaf does not modify its enclosing directories.
    fs::write(&deep, b"new results").unwrap();
    let retried = retry_with(&failed, &|p, is_dir| f.recycle(p, is_dir));
    assert_eq!(retried.trash_locations[&ok], f.0.join("fake-bin"));
    assert_eq!(retried.moved, [ok]);
    assert!(retried.deleted.is_empty());
    assert_eq!(retried.skipped.len(), 1);
    assert_eq!(fs::read(deep).unwrap(), b"new results");
}

#[cfg(unix)]
#[test]
fn changed_parent_link_and_stale_fallback_never_touch_target() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let safe = f.file("scope/selected");
    let elsewhere = f.file("other/selected");
    let snap = f.snapshot(&[&safe]);
    let failed = recycle_with(&snap, std::slice::from_ref(&safe), &unavailable).failed;
    fs::rename(f.0.join("scope"), f.0.join("old")).unwrap();
    symlink(f.0.join("other"), f.0.join("scope")).unwrap();
    assert_eq!(
        recycle_with(&snap, &[safe], &|_, _| panic!("unexpected trash"))
            .skipped
            .len(),
        1
    );
    assert_eq!(
        retry_with(&failed, &|_, _| panic!("unexpected trash"))
            .skipped
            .len(),
        1
    );
    assert!(elsewhere.is_file());
}

#[cfg(unix)]
#[test]
fn internal_links_are_fingerprinted_but_their_targets_are_never_traversed() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let target = f.file("source/my-work");
    let generated = f.file("cache/generated");
    let cache = generated.parent().unwrap();
    symlink(target.parent().unwrap(), cache.join("link")).unwrap();
    let snap = f.snapshot(&[cache]);
    assert_eq!(snap.global_caches[0].file_count, 1);
    let failed = recycle_with(&snap, &[cache.to_owned()], &unavailable).failed;
    assert_eq!(retry_with(&failed, &unavailable).deleted.len(), 1);
    assert_eq!(fs::read(target).unwrap(), b"fixture");
}

#[test]
fn protected_root_and_unsupported_backend_never_offer_permanent_retry() {
    let f = Fixture::new();
    let cache = f.file("cache");
    let snap = f.snapshot(&[&f.0, &cache]);
    let calls = Cell::new(0);
    let report = recycle_with(&snap, &[f.0.clone(), cache.clone()], &|_, _| {
        calls.set(calls.get() + 1);
        Err(io::ErrorKind::Unsupported.into())
    });
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(calls.get(), 1);
    assert_eq!(report.errors.len(), 1);
    assert!(report.failed.is_empty());
    assert!(cache.exists());
    assert!(
        PathStamp::inspect(&f.0, &|_, _| false)
            .is_err_and(|e| e.kind() == io::ErrorKind::Interrupted)
    );
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "moves a generated fixture to the user's real Trash, then restores it"]
fn native_trash_and_restore_fixture() {
    let fixture = Fixture::new();
    let name = format!("sweeper-recycle-proof-{}.txt", std::process::id());
    let original = fixture.file(&name);
    let result = move_to_trash(
        &fixture.snapshot(&[&original]),
        std::slice::from_ref(&original),
    );
    let trashed = &result.trash_locations[&original];
    assert!(!original.exists());
    assert_eq!(fs::read(trashed).unwrap(), b"fixture");
    fs::rename(trashed, &original).unwrap();
    assert_eq!(fs::read(original).unwrap(), b"fixture");
}

#[test]
fn embedded_repositories_and_new_worktree_markers_protect_the_entire_cache() {
    for marker in [".git/config", ".git", ".hg/store/index", ".svn/entries"] {
        let f = Fixture::new();
        let generated = f.file("target/cache/output");
        let cache = f.0.join("target");
        let snap = f.snapshot(&[&cache]);
        let failures = recycle_with(&snap, std::slice::from_ref(&cache), &unavailable).failed;
        let control = f.file(&format!("target/checkouts/project/{marker}"));
        assert!(PathStamp::inspect(&cache, &|_, _| true).is_err());
        assert!(PathStamp::inspect(&control, &|_, _| true).is_err());
        assert_eq!(
            recycle_with(&snap, &[cache], &|_, _| panic!("unexpected trash"))
                .skipped
                .len(),
            1
        );
        assert_eq!(
            retry_with(&failures, &|_, _| panic!("unexpected trash"))
                .skipped
                .len(),
            1
        );
        assert!(generated.exists());
        assert!(control.exists());
    }
}

#[test]
fn leaf_replaced_during_measurement_invalidates_the_candidate() {
    let f = Fixture::new();
    let path = f.file("cache/file");
    let measured = PathStamp::inspect(&path, &|files, _| {
        if files > 0 {
            fs::rename(&path, f.0.join("reviewed-file")).unwrap();
            fs::create_dir(&path).unwrap();
        }
        true
    });
    assert!(measured.is_err());
    assert!(path.is_dir());
}

#[test]
fn running_sweeper_cannot_be_recycled_with_its_build_directory() {
    // Check the executable itself so the test does not need to walk any unrelated build files.
    let fixture = Fixture::new();
    let executable = std::env::current_exe().unwrap().canonicalize().unwrap();
    let snapshot = fixture.snapshot(&[&executable]);
    let report = recycle_with(&snapshot, &[executable], &|_, _| {
        panic!("protected executable reached the trash backend")
    });
    assert_eq!(report.skipped.len(), 1);
    assert!(report.skipped[0].1.contains("正在运行的 Sweeper"));
    assert!(report.failed.is_empty());
}

#[test]
fn read_only_review_cannot_be_recycled_even_if_called_directly() {
    let f = Fixture::new();
    let file = f.file("registry/com/example.jar");
    let parent = f.0.join("registry");
    for (name, custom) in [("Maven 本地仓库", false), ("npm 内容缓存", true)] {
        let mut snapshot = f.snapshot(&[&parent, &file]);
        snapshot.global_caches[0].name = name.into();
        snapshot.global_caches[0].custom_location = custom;
        let report = recycle_with(&snapshot, &[parent.clone(), file.clone()], &|_, _| {
            panic!("read-only cache reached trash")
        });
        assert_eq!(report.skipped.len(), 2);
        assert!(report.failed.is_empty() && report.moved.is_empty());
        assert!(file.is_file());
    }
}
