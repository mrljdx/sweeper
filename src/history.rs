//! Immutable, per-operation receipts. Recycled bytes are lifetime throughput, not free space.
//! We never infer deletion from a missing Trash path: the user may have restored or moved it.
mod space;
pub use space::SpaceProbe;

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::cleaner::CleanupReport;
use crate::model::ScanSnapshot;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Amount {
    pub bytes: u64,
    pub files: u64,
    pub items: u64,
}

impl Amount {
    fn add(&mut self, other: Self) {
        self.bytes = self.bytes.saturating_add(other.bytes);
        self.files = self.files.saturating_add(other.files);
        self.items = self.items.saturating_add(other.items);
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Batch {
    pub id: String,
    pub at: SystemTime,
    pub moved: Amount,
    pub deleted: Amount,
    pub skipped: u64,
    pub failed: u64,
    /// Observed change in available space across the affected volumes, including other activity.
    pub space_change: Option<i64>,
}

static SERIAL: AtomicU64 = AtomicU64::new(0);

impl Batch {
    pub fn from_report(snapshot: &ScanSnapshot, report: &CleanupReport) -> Self {
        let measurements: HashMap<_, _> = snapshot
            .projects
            .iter()
            .flat_map(|p| &p.artifacts)
            .map(|a| (&a.path, a.size_bytes, a.file_count))
            .chain(
                snapshot
                    .ai_temps
                    .iter()
                    .map(|a| (&a.path, a.size_bytes, a.file_count)),
            )
            .chain(
                snapshot
                    .global_caches
                    .iter()
                    .map(|a| (&a.path, a.size_bytes, a.file_count)),
            )
            .map(|(path, bytes, files)| {
                (
                    path,
                    Amount {
                        items: 1,
                        bytes,
                        files,
                    },
                )
            })
            .collect();
        fn sum(paths: &[PathBuf], sizes: &HashMap<&PathBuf, Amount>) -> Amount {
            let mut amount = Amount::default();
            for path in paths {
                if let Some(size) = sizes.get(path) {
                    amount.add(*size);
                }
            }
            amount
        }

        let at = SystemTime::now();
        let nanos = at.duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let id = format!(
            "{nanos:032x}-{:08x}-{:016x}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        );
        Self {
            id,
            at,
            moved: sum(&report.moved, &measurements),
            deleted: sum(&report.deleted, &measurements),
            skipped: report.skipped.len() as u64,
            failed: (report.failed.len() + report.errors.len()) as u64,
            space_change: None,
        }
    }

    pub fn save(&self) -> io::Result<()> {
        self.save_in(&history_dir()?)
    }

    fn save_in(&self, dir: &Path) -> io::Result<()> {
        if !valid_id(&self.id) {
            return Err(invalid());
        }
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(dir)?;
        if !fs::symlink_metadata(dir)?.is_dir() {
            return Err(invalid());
        }

        let dest = dir.join(format!("{}.batch", self.id));
        let content = self.encode()?;
        let (temp, mut file) = loop {
            let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
            let temp = dir.join(format!(".writing-{}-{serial}", std::process::id()));
            let mut options = OpenOptions::new();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            match options.open(&temp) {
                Ok(file) => break (temp, file),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        };
        let result = (|| {
            file.write_all(content.as_bytes())?;
            file.sync_all()?;
            drop(file);
            // Publish without replacing a batch from another process. A second save of
            // this exact receipt is harmless. A conflicting record is preserved intact.
            match fs::hard_link(&temp, &dest) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    if read_receipt(&dest)? != *self {
                        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "批次记录冲突"));
                    }
                }
                Err(err) => return Err(err),
            }
            #[cfg(unix)]
            File::open(dir)?.sync_all()?;
            Ok(())
        })();
        let _ = fs::remove_file(&temp);
        result
    }

    // Fixed numeric schema, no filenames or user paths. A future format version is
    // reported as unreadable without altering any older or newer records.
    fn encode(&self) -> io::Result<String> {
        let time = self.at.duration_since(UNIX_EPOCH).map_err(|_| invalid())?;
        let delta = self
            .space_change
            .map_or_else(|| "-".to_owned(), |n| n.to_string());
        Ok(format!(
            "sweeper-history-v1 {} {} {} {} {} {} {} {} {} {} {} {}\n",
            self.id,
            time.as_secs(),
            time.subsec_nanos(),
            self.moved.bytes,
            self.moved.files,
            self.moved.items,
            self.deleted.bytes,
            self.deleted.files,
            self.deleted.items,
            self.skipped,
            self.failed,
            delta
        ))
    }
}

#[derive(Clone, Debug, Default)]
pub struct History {
    pub batches: Vec<Batch>,
    pub unreadable: usize,
    pub moved: Amount,
    pub deleted: Amount,
}

impl History {
    pub fn load() -> io::Result<Self> {
        Self::load_from(&history_dir()?)
    }

    fn load_from(dir: &Path) -> io::Result<Self> {
        let mut result = Self::default();
        let entries = match fs::symlink_metadata(dir) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(result),
            Ok(meta) if meta.is_dir() => fs::read_dir(dir)?,
            Ok(_) => return Err(invalid()),
            Err(err) => return Err(err),
        };
        for entry in entries {
            let path = match entry {
                Ok(entry) => entry.path(),
                Err(_) => {
                    result.unreadable += 1;
                    continue;
                }
            };
            if !path.extension().is_some_and(|e| e == "batch") {
                continue;
            }
            match read_receipt(&path) {
                Ok(batch) => {
                    result.moved.add(batch.moved);
                    result.deleted.add(batch.deleted);
                    result.batches.push(batch);
                }
                Err(_) => result.unreadable += 1,
            }
        }
        result.batches.sort_by(newest_first);
        Ok(result)
    }

    pub fn include(&mut self, batch: Batch) {
        if self.batches.iter().any(|b| b.id == batch.id) {
            return;
        }
        self.moved.add(batch.moved);
        self.deleted.add(batch.deleted);
        let index = self
            .batches
            .partition_point(|b| newest_first(b, &batch).is_lt());
        self.batches.insert(index, batch);
    }
}

fn newest_first(a: &Batch, b: &Batch) -> std::cmp::Ordering {
    b.at.cmp(&a.at).then_with(|| b.id.cmp(&a.id))
}

fn history_dir() -> io::Result<PathBuf> {
    dirs::data_local_dir()
        .map(|dir| dir.join("Sweeper/history"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法定位用户数据目录"))
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "无法读取此版本的清理记录")
}

fn valid_id(id: &str) -> bool {
    id.len() == 58
        && id.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 32 | 41) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

fn read_receipt(path: &Path) -> io::Result<Batch> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(invalid());
    }
    let mut text = String::new();
    File::open(path)?.take(513).read_to_string(&mut text)?;
    if text.len() > 512 {
        return Err(invalid());
    }
    let mut fields = text.split_whitespace();
    if fields.next() != Some("sweeper-history-v1") {
        return Err(invalid());
    }
    let id = fields.next().filter(|s| valid_id(s)).ok_or_else(invalid)?;
    if path.file_stem().and_then(|s| s.to_str()) != Some(id) {
        return Err(invalid());
    }
    let mut number = || {
        fields
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(invalid)
    };
    let seconds = number()?;
    let nanos = number()?;
    if nanos >= 1_000_000_000 {
        return Err(invalid());
    }
    let at = UNIX_EPOCH
        .checked_add(Duration::new(seconds, nanos as u32))
        .ok_or_else(invalid)?;
    let mut amount = || -> io::Result<Amount> {
        Ok(Amount {
            bytes: number()?,
            files: number()?,
            items: number()?,
        })
    };
    let moved = amount()?;
    let deleted = amount()?;
    let skipped = number()?;
    let failed = number()?;
    let space_change = match fields.next() {
        Some("-") => None,
        Some(s) => Some(s.parse::<i64>().map_err(|_| invalid())?),
        None => return Err(invalid()),
    };
    if fields.next().is_some() {
        return Err(invalid());
    }
    Ok(Batch {
        id: id.to_owned(),
        at,
        moved,
        deleted,
        skipped,
        failed,
        space_change,
    })
}

#[cfg(test)]
mod tests;
