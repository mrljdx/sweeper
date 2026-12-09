use crate::cleaner::CleanupReport;
use std::path::PathBuf;

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod local {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use std::fs::{self, File};
    use std::mem::MaybeUninit;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    struct Volume {
        directory: File,
        before: u64,
        may_share_capacity: bool,
    }

    #[derive(Default)]
    pub struct SpaceProbe {
        paths: HashMap<PathBuf, u64>,
        volumes: HashMap<u64, Volume>,
    }

    impl SpaceProbe {
        pub fn capture(paths: &[PathBuf]) -> Self {
            let mut probe = Self::default();
            for path in paths {
                let Ok(meta) = fs::symlink_metadata(path) else {
                    continue;
                };
                let device = meta.dev();
                if let std::collections::hash_map::Entry::Vacant(entry) =
                    probe.volumes.entry(device)
                {
                    let Some(sample) = path.parent().and_then(|p| Volume::sample(p, device)) else {
                        continue;
                    };
                    entry.insert(sample);
                }
                probe.paths.insert(path.to_owned(), device);
            }
            probe
        }

        pub fn change(&self, report: &CleanupReport) -> Option<i64> {
            self.measure(report, |volume| available(&volume.directory))
        }

        fn measure(
            &self,
            report: &CleanupReport,
            after: impl Fn(&Volume) -> Option<u64>,
        ) -> Option<i64> {
            let mut devices = HashSet::new();
            for path in report.moved.iter().chain(&report.deleted) {
                devices.insert(*self.paths.get(path)?);
            }
            if devices.is_empty() {
                return None;
            }
            let mut delta = 0i128;
            let mut saw_pool = false;
            for device in devices {
                let volume = self.volumes.get(&device)?;
                // Two APFS volumes (or Btrfs subvolumes) can report the very same
                // pool of free blocks. Do not sum them without a known container ID.
                if volume.may_share_capacity && saw_pool {
                    return None;
                }
                saw_pool |= volume.may_share_capacity;
                delta += i128::from(after(volume)?) - i128::from(volume.before);
            }
            i64::try_from(delta).ok()
        }
    }

    impl Volume {
        fn sample(parent: &Path, device: u64) -> Option<Self> {
            let directory = File::open(parent).ok()?;
            if directory.metadata().ok()?.dev() != device {
                return None;
            }
            let may_share_capacity = local_volume(&directory)?;
            Some(Self {
                before: available(&directory)?,
                directory,
                may_share_capacity,
            })
        }
    }

    fn local_volume(dir: &File) -> Option<bool> {
        let mut stat = MaybeUninit::<libc::statfs>::uninit();
        // SAFETY: the live descriptor identifies the same filesystem through both
        // measurements. The OS initializes the struct only on a successful call.
        let stat = unsafe {
            if libc::fstatfs(dir.as_raw_fd(), stat.as_mut_ptr()) != 0 {
                return None;
            }
            stat.assume_init()
        };
        #[cfg(target_os = "macos")]
        {
            if stat.f_flags & libc::MNT_LOCAL as u32 == 0 {
                return None;
            }
            let apfs_name = [b'a' as libc::c_char, b'p' as _, b'f' as _, b's' as _, 0];
            Some(stat.f_fstypename.starts_with(&apfs_name))
        }
        #[cfg(target_os = "linux")]
        {
            // Unknown/network/stacked filesystem capacities cannot safely be added.
            match stat.f_type {
                libc::EXT4_SUPER_MAGIC
                | libc::XFS_SUPER_MAGIC
                | libc::F2FS_SUPER_MAGIC
                | libc::MSDOS_SUPER_MAGIC => Some(false),
                libc::BTRFS_SUPER_MAGIC => Some(true),
                _ => None,
            }
        }
    }

    fn available(directory: &File) -> Option<u64> {
        let mut stat = MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: fstatvfs fills caller-owned storage on success.
        let stat = unsafe {
            if libc::fstatvfs(directory.as_raw_fd(), stat.as_mut_ptr()) != 0 {
                return None;
            }
            stat.assume_init()
        };
        let block_size = if stat.f_frsize == 0 {
            stat.f_bsize
        } else {
            stat.f_frsize
        };
        if block_size == 0 {
            return None;
        }
        u64::try_from(u128::from(stat.f_bavail) * u128::from(block_size)).ok()
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::history::tests::Fixture;
        use std::cell::Cell;

        #[test]
        fn signed_volume_changes_are_observed_once_and_missing_is_unknown() {
            let f = Fixture::new();
            let a = f.file("a");
            let b = f.file("b");
            let paths = vec![a.clone(), b.clone()];
            let directory = File::open(&f.0).unwrap();
            let mut probe = SpaceProbe {
                paths: [(a.clone(), 1), (b.clone(), 1)].into_iter().collect(),
                volumes: [(
                    1,
                    Volume {
                        directory,
                        before: 8192,
                        may_share_capacity: false,
                    },
                )]
                .into_iter()
                .collect(),
            };
            let mut report = CleanupReport {
                moved: vec![a],
                deleted: vec![b],
                ..Default::default()
            };
            let calls = Cell::new(0);
            assert_eq!(
                probe.measure(&report, |_| {
                    calls.set(calls.get() + 1);
                    Some(4096)
                }),
                Some(-4096)
            );
            assert_eq!(calls.get(), 1);
            assert_eq!(probe.measure(&report, |_| Some(12288)), Some(4096));
            assert_eq!(probe.measure(&report, |_| None), None);
            report.moved.push(f.0.join("unknown"));
            assert_eq!(probe.measure(&report, |_| Some(8192)), None);
            assert_eq!(
                probe.measure(&CleanupReport::default(), |_| Some(8192)),
                None
            );

            // An overlapping pool would misreport the same capacity twice.
            let second = report.deleted[0].clone();
            probe.paths.insert(second, 2);
            probe.volumes.get_mut(&1).unwrap().may_share_capacity = true;
            probe.volumes.insert(
                2,
                Volume {
                    directory: File::open(&f.0).unwrap(),
                    before: 8192,
                    may_share_capacity: true,
                },
            );
            report.moved.pop();
            assert_eq!(probe.measure(&report, |_| Some(12288)), None);
            #[cfg(target_os = "macos")]
            {
                let native = SpaceProbe::capture(&paths);
                assert_eq!(native.volumes.len(), 1);
                assert!(native.change(&report).is_some());
            }
            #[cfg(target_os = "linux")]
            let _ = paths;
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use local::SpaceProbe;

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub struct SpaceProbe;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
impl SpaceProbe {
    pub fn capture(_: &[PathBuf]) -> Self {
        Self
    }
    pub fn change(&self, _: &CleanupReport) -> Option<i64> {
        None
    }
}
