use super::*;
use crate::cleaner::PathStamp;
use crate::model::GlobalCacheEntry;

pub(super) struct Fixture(pub(super) PathBuf);

impl Fixture {
    pub(super) fn new() -> Self {
        let temp = std::env::temp_dir().canonicalize().unwrap();
        loop {
            let path = temp.join(format!(
                "sweeper-history-test-{}-{}",
                std::process::id(),
                SERIAL.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("{e}"),
            }
        }
    }
    pub(super) fn file(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, b"history test").unwrap();
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn successes_use_reviewed_measurements_and_failures_contribute_no_bytes() {
    let f = Fixture::new();
    let mut snapshot = ScanSnapshot::default();
    for (name, size_bytes, file_count) in [
        ("moved", 8192, 7),
        ("deleted", 4096, 3),
        ("changed", 16384, 14),
    ] {
        let path = f.file(name);
        let (stamp, _, _) = PathStamp::inspect(&path, &|_, _| true).unwrap();
        snapshot.global_caches.push(GlobalCacheEntry {
            stamp,
            name: name.into(),
            ecosystem: "test".into(),
            custom_location: false,
            path,
            size_bytes,
            file_count,
            days_since_modified: 0,
            impact: Default::default(),
        });
    }
    let report = CleanupReport {
        moved: vec![f.0.join("moved")],
        deleted: vec![f.0.join("deleted")],
        skipped: vec![(f.0.join("changed"), "changed".into())],
        errors: vec![(f.0.join("error"), "failed".into())],
        ..Default::default()
    };
    let batch = Batch::from_report(&snapshot, &report);
    assert_eq!(
        batch.moved,
        Amount {
            bytes: 8192,
            files: 7,
            items: 1
        }
    );
    assert_eq!(
        batch.deleted,
        Amount {
            bytes: 4096,
            files: 3,
            items: 1
        }
    );
    assert_eq!((batch.failed, batch.skipped), (1, 1));
    assert_eq!(batch.space_change, None);
    assert!(!batch.encode().unwrap().contains(f.0.to_str().unwrap()));
}

#[test]
fn concurrent_atomic_receipts_survive_restarts_idempotently() {
    let f = Fixture::new();
    let store = f.0.join("history");
    assert!(History::load_from(&store).unwrap().batches.is_empty());
    assert!(!store.exists());
    let mut batch = Batch::from_report(&ScanSnapshot::default(), &CleanupReport::default());
    batch.moved = Amount {
        bytes: 2048,
        files: 2,
        items: 1,
    };
    batch.space_change = Some(-4096);
    let second = Batch::from_report(&ScanSnapshot::default(), &CleanupReport::default());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| batch.save_in(&store).unwrap());
            scope.spawn(|| second.save_in(&store).unwrap());
        }
    });
    let mut history = History::load_from(&store).unwrap();
    assert_eq!(history.batches, [second.clone(), batch.clone()]);
    assert_eq!(history.moved, batch.moved);
    assert_eq!(history.deleted.bytes, 0);
    history.include(batch.clone());
    assert_eq!(history.batches.len(), 2);
    let mut conflict = batch.clone();
    conflict.deleted.bytes = 999;
    assert_eq!(
        conflict.save_in(&store).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(History::load_from(&store).unwrap().batches, history.batches);
    fs::write(store.join(".writing-partial"), b"unfinished").unwrap();
    fs::write(store.join("bad.batch"), b"sweeper-history-v99").unwrap();
    let reloaded = History::load_from(&store).unwrap();
    assert_eq!(reloaded.unreadable, 1);
    assert_eq!(reloaded.batches, history.batches);
    assert!(batch.save_in(&f.file("not-a-directory")).is_err());
}

#[test]
fn in_memory_merge_orders_batch_dates_and_retains_unknown_space() {
    let mut history = History::default();
    let mut first = Batch::from_report(&ScanSnapshot::default(), &CleanupReport::default());
    first.at = UNIX_EPOCH + Duration::from_secs(1);
    let mut second = Batch::from_report(&ScanSnapshot::default(), &CleanupReport::default());
    second.at = UNIX_EPOCH + Duration::from_secs(2);
    second.space_change = Some(0);
    history.include(second.clone());
    history.include(first.clone());
    history.include(second.clone());
    assert_eq!(history.batches, [second, first]);
}
