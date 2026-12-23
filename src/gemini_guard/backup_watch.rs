#![cfg_attr(test, allow(dead_code))]

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

use super::backup::{
    TaskInterceptOutcome, default_whitelist_path, discover_gemini_task_dirs, intercept_single_task,
    load_whitelist_at, resolve_task_from_path, watch_dirs,
};
use super::events::{GuardEvent, append_events_default};

const RUNTIME_LOG_PATH: &str = "/tmp/sweeper-gemini-backup.log";
const MAX_RUNTIME_LOG_BYTES: u64 = 131_072;
const SAFETY_SWEEP_INTERVAL: Duration = Duration::from_secs(180);
const WAKE_JUMP_THRESHOLD: Duration = Duration::from_secs(30);
const MAX_RETRY_ATTEMPTS: u32 = 12;

fn retry_backoff(attempt: u32) -> Duration {
    match attempt {
        0 => Duration::from_millis(50),
        1 => Duration::from_millis(200),
        2 => Duration::from_millis(500),
        3 => Duration::from_millis(1_500),
        _ => Duration::from_secs(5),
    }
}

struct RetryEntry {
    attempts: u32,
    next_at: Instant,
}

fn log_event(msg: &str, verbose: bool) {
    if verbose {
        println!("[gemini-backup] {msg}");
    }
    let path = Path::new(RUNTIME_LOG_PATH);
    if let Ok(meta) = fs::metadata(path)
        && meta.len() > MAX_RUNTIME_LOG_BYTES
        && let Ok(text) = fs::read_to_string(path)
    {
        let lines: Vec<&str> = text.lines().collect();
        let keep = lines.len().saturating_sub(200);
        let _ = fs::write(path, format!("{}\n", lines[keep..].join("\n")));
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{msg}");
    }
}

struct WhitelistCache {
    path: Option<PathBuf>,
    mtime: Option<SystemTime>,
    items: BTreeSet<String>,
}

impl WhitelistCache {
    fn new() -> Self {
        let path = default_whitelist_path();
        let mtime = path
            .as_deref()
            .and_then(|p| fs::metadata(p).and_then(|m| m.modified()).ok());
        let items = path
            .as_deref()
            .map(load_whitelist_at)
            .unwrap_or_default();
        Self { path, mtime, items }
    }

    fn reload_if_changed(&mut self) {
        let Some(path) = self.path.as_deref() else {
            return;
        };
        let mtime = fs::metadata(path).and_then(|m| m.modified()).ok();
        if mtime != self.mtime {
            self.items = load_whitelist_at(path);
            self.mtime = mtime;
        }
    }
}

#[cfg(target_os = "macos")]
pub fn watch_backup_loop(tasks_dir: &Path, lock: bool, verbose: bool) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::ptr;

    use super::fsevents::{FsEventBatch, FsEventsWatcher};

    const WAKE_USER_IDENT: usize = 0x5357_4545;

    // Ignore default SIGTERM/SIGINT so kqueue EVFILT_SIGNAL receives them deterministically
    // with zero race window before entering kevent().
    unsafe {
        libc::signal(libc::SIGTERM, libc::SIG_IGN);
        libc::signal(libc::SIGINT, libc::SIG_IGN);
    }

    let kq = unsafe { libc::kqueue() };
    if kq < 0 {
        return Err(io::Error::last_os_error());
    }

    // Register EVFILT_SIGNAL (SIGTERM + SIGINT) and EVFILT_USER (FSEvents wakeup).
    let init_events = [
        libc::kevent {
            ident: libc::SIGTERM as usize,
            filter: libc::EVFILT_SIGNAL,
            flags: libc::EV_ADD | libc::EV_ENABLE,
            fflags: 0,
            data: 0,
            udata: ptr::null_mut(),
        },
        libc::kevent {
            ident: libc::SIGINT as usize,
            filter: libc::EVFILT_SIGNAL,
            flags: libc::EV_ADD | libc::EV_ENABLE,
            fflags: 0,
            data: 0,
            udata: ptr::null_mut(),
        },
        libc::kevent {
            ident: WAKE_USER_IDENT,
            filter: libc::EVFILT_USER,
            flags: libc::EV_ADD | libc::EV_CLEAR,
            fflags: 0,
            data: 0,
            udata: ptr::null_mut(),
        },
    ];
    let rc = unsafe {
        libc::kevent(
            kq,
            init_events.as_ptr(),
            init_events.len() as libc::c_int,
            ptr::null_mut(),
            0,
            ptr::null(),
        )
    };
    if rc < 0 {
        let err = io::Error::last_os_error();
        unsafe { libc::close(kq) };
        return Err(err);
    }

    let mut whitelist = WhitelistCache::new();
    let mut retries: BTreeMap<PathBuf, RetryEntry> = BTreeMap::new();
    let mut vnode_fds: BTreeMap<PathBuf, libc::c_int> = BTreeMap::new();
    let mut fsevents_watcher: Option<FsEventsWatcher> = None;
    let mut canonical_root = fs::canonicalize(tasks_dir).unwrap_or_else(|_| tasks_dir.to_path_buf());
    let (fs_tx, fs_rx) = mpsc::channel::<FsEventBatch>();

    let sync_vnode_watches = |fds: &mut BTreeMap<PathBuf, libc::c_int>| {
        // Only watch the parent (`~/.gemini`) when `tasks_dir` does not exist yet; once
        // `tasks_dir` exists, watching `~/.gemini` would wake up on unrelated Gemini/Antigravity
        // writes (settings, tmp, etc.).
        let parent_dir = tasks_dir.parent();
        let tasks_exists = tasks_dir.is_dir();
        let desired: BTreeSet<PathBuf> = watch_dirs(tasks_dir)
            .into_iter()
            .filter(|p| p.is_dir() && !(tasks_exists && Some(p.as_path()) == parent_dir))
            .collect();

        // Remove stale or deleted directory watches.
        let stale: Vec<PathBuf> = fds
            .keys()
            .filter(|p| !desired.contains(*p))
            .cloned()
            .collect();
        for p in stale {
            if let Some(fd) = fds.remove(&p) {
                let ev = libc::kevent {
                    ident: fd as usize,
                    filter: libc::EVFILT_VNODE,
                    flags: libc::EV_DELETE,
                    fflags: 0,
                    data: 0,
                    udata: ptr::null_mut(),
                };
                unsafe {
                    libc::kevent(kq, &ev, 1, ptr::null_mut(), 0, ptr::null());
                    libc::close(fd);
                }
            }
        }

        // Open O_EVTONLY vnode watches on all active slot directories for sub-ms fast-path detection.
        for p in desired {
            if fds.contains_key(&p) {
                continue;
            }
            if let Ok(c_path) = CString::new(p.as_os_str().as_bytes()) {
                let fd = unsafe { libc::open(c_path.as_ptr(), libc::O_EVTONLY) };
                if fd >= 0 {
                    let ev = libc::kevent {
                        ident: fd as usize,
                        filter: libc::EVFILT_VNODE,
                        flags: libc::EV_ADD | libc::EV_CLEAR,
                        fflags: libc::NOTE_WRITE | libc::NOTE_RENAME | libc::NOTE_DELETE,
                        data: 0,
                        udata: ptr::null_mut(),
                    };
                    let ok = unsafe {
                        libc::kevent(kq, &ev, 1, ptr::null_mut(), 0, ptr::null())
                    };
                    if ok >= 0 {
                        fds.insert(p, fd);
                    } else {
                        unsafe { libc::close(fd) };
                    }
                }
            }
        }
    };

    let ensure_fsevents = |watcher: &mut Option<FsEventsWatcher>,
                           canon: &mut PathBuf| {
        if watcher.is_some() || !tasks_dir.is_dir() {
            return;
        }
        *canon = fs::canonicalize(tasks_dir).unwrap_or_else(|_| tasks_dir.to_path_buf());
        match FsEventsWatcher::start(canon, fs_tx.clone(), kq, WAKE_USER_IDENT) {
            Ok(w) => {
                *watcher = Some(w);
                log_event(
                    &format!("FSEvents recursive stream attached to {}", canon.display()),
                    verbose,
                );
            }
            Err(e) => {
                log_event(&format!("FSEvents start deferred ({e}); kqueue active"), verbose);
            }
        }
    };

    let schedule_retry = |retries: &mut BTreeMap<PathBuf, RetryEntry>, task_path: PathBuf| {
        let now = Instant::now();
        retries
            .entry(task_path)
            .and_modify(|e| {
                e.next_at = now + retry_backoff(e.attempts);
            })
            .or_insert(RetryEntry {
                attempts: 0,
                next_at: now + retry_backoff(0),
            });
    };

    let full_sweep = |whitelist: &mut WhitelistCache,
                      retries: &mut BTreeMap<PathBuf, RetryEntry>,
                      reason: &str| {
        whitelist.reload_if_changed();
        if !tasks_dir.is_dir() {
            return;
        }
        match discover_gemini_task_dirs(tasks_dir) {
            Ok(tasks) => {
                let mut preblocked = 0usize;
                let mut converted = 0usize;
                let mut already = 0usize;
                let mut failed = 0usize;
                let mut reclaimed_bytes = 0u64;
                let mut guard_events = Vec::new();
                for task in tasks {
                    let out = intercept_single_task(
                        &task,
                        lock,
                        false,
                        &whitelist.items,
                        &mut guard_events,
                    );
                    match out {
                        TaskInterceptOutcome::Preblocked { .. } => preblocked += 1,
                        TaskInterceptOutcome::Converted {
                            reclaimed_bytes: bytes,
                            ..
                        } => {
                            converted += 1;
                            reclaimed_bytes = reclaimed_bytes.saturating_add(bytes);
                        }
                        TaskInterceptOutcome::Already { .. } => already += 1,
                        TaskInterceptOutcome::Skipped => {}
                        TaskInterceptOutcome::RetryNeeded => failed += 1,
                    }
                    if out.needs_retry() {
                        schedule_retry(retries, task.path);
                    } else {
                        retries.remove(&task.path);
                    }
                }
                if !guard_events.is_empty() {
                    append_events_default(&guard_events);
                }
                if preblocked > 0 || converted > 0 || failed > 0 {
                    log_event(
                        &format!(
                            "sweep({reason}): preblocked={preblocked} converted={converted} already={already} failed={failed} reclaimed={reclaimed_bytes}B"
                        ),
                        verbose,
                    );
                }
            }
            Err(e) => {
                log_event(&format!("sweep({reason}) error: {e}"), verbose);
            }
        }
    };

    log_event(
        &format!(
            "Sweeper GeminiBackup resident guard started (FSEvents+kqueue, lock={lock}, PID={}, root={})",
            std::process::id(),
            tasks_dir.display()
        ),
        verbose,
    );

    // Layer 0: immediate startup protection + attach watches.
    sync_vnode_watches(&mut vnode_fds);
    ensure_fsevents(&mut fsevents_watcher, &mut canonical_root);
    full_sweep(&mut whitelist, &mut retries, "startup");

    let mut events = [libc::kevent {
        ident: 0,
        filter: 0,
        flags: 0,
        fflags: 0,
        data: 0,
        udata: ptr::null_mut(),
    }; 16];

    let mut last_sweep = Instant::now();
    let mut last_wall = SystemTime::now();

    loop {
        sync_vnode_watches(&mut vnode_fds);
        ensure_fsevents(&mut fsevents_watcher, &mut canonical_root);

        // Compute tightest wakeup deadline from retry queue or safety sweep.
        let now = Instant::now();
        let next_safety = last_sweep + SAFETY_SWEEP_INTERVAL;
        let next_retry = retries.values().map(|r| r.next_at).min();
        let deadline = match next_retry {
            Some(r) if r < next_safety => r,
            _ => next_safety,
        };
        let wait = deadline.saturating_duration_since(now).min(Duration::from_secs(30));
        let timeout = libc::timespec {
            tv_sec: wait.as_secs() as libc::time_t,
            tv_nsec: wait.subsec_nanos() as libc::c_long,
        };

        let nev = unsafe {
            libc::kevent(
                kq,
                ptr::null(),
                0,
                events.as_mut_ptr(),
                events.len() as libc::c_int,
                &timeout,
            )
        };
        if nev < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            std::thread::sleep(Duration::from_millis(200));
            continue;
        }

        let mut should_stop = false;
        let mut need_full_sweep = false;
        let mut need_reattach_fsevents = false;
        let mut targeted_paths: BTreeSet<PathBuf> = BTreeSet::new();

        for ev in &events[..nev as usize] {
            if ev.filter == libc::EVFILT_SIGNAL {
                should_stop = true;
                break;
            }
            if ev.filter == libc::EVFILT_VNODE {
                if (ev.fflags & (libc::NOTE_DELETE | libc::NOTE_RENAME)) != 0 {
                    // Close deleted/renamed vnode fd so sync_vnode_watches re-opens cleanly.
                    let closed_fd = ev.ident as libc::c_int;
                    vnode_fds.retain(|_, fd| *fd != closed_fd);
                    unsafe { libc::close(closed_fd) };
                    need_reattach_fsevents = true;
                }
                // A slot dir (tasks, users, users/<slot>) changed: immediate full sweep catches
                // brand-new c_<id> directories in sub-millisecond time!
                need_full_sweep = true;
            }
        }

        if should_stop {
            log_event("received stop signal, shutting down cleanly", verbose);
            break;
        }

        // Drain all batched FSEvents deliveries.
        while let Ok(batch) = fs_rx.try_recv() {
            if batch.root_changed {
                need_reattach_fsevents = true;
                need_full_sweep = true;
            }
            if batch.must_rescan {
                need_full_sweep = true;
            }
            for p in batch.paths {
                targeted_paths.insert(p);
            }
        }

        if need_reattach_fsevents {
            fsevents_watcher = None;
            sync_vnode_watches(&mut vnode_fds);
            ensure_fsevents(&mut fsevents_watcher, &mut canonical_root);
        }

        // Detect macOS sleep/wake via wall-clock jump.
        let now_wall = SystemTime::now();
        if let Ok(wall_elapsed) = now_wall.duration_since(last_wall)
            && wall_elapsed > WAKE_JUMP_THRESHOLD + Duration::from_secs(30)
        {
            need_full_sweep = true;
        }
        last_wall = now_wall;

        if last_sweep.elapsed() >= SAFETY_SWEEP_INTERVAL {
            need_full_sweep = true;
        }

        if need_full_sweep {
            sync_vnode_watches(&mut vnode_fds);
            full_sweep(&mut whitelist, &mut retries, "event");
            last_sweep = Instant::now();
        } else if !targeted_paths.is_empty() {
            whitelist.reload_if_changed();
            let mut seen_tasks: BTreeSet<PathBuf> = BTreeSet::new();
            let mut guard_events: Vec<GuardEvent> = Vec::new();
            for changed in targeted_paths {
                let task = resolve_task_from_path(&canonical_root, &changed)
                    .or_else(|| resolve_task_from_path(tasks_dir, &changed));
                let Some(task) = task else {
                    // Could be a newly created users/<slot> dir — refresh watches and sweep.
                    if changed.starts_with(canonical_root.join("users"))
                        || changed.starts_with(tasks_dir.join("users"))
                    {
                        sync_vnode_watches(&mut vnode_fds);
                        full_sweep(&mut whitelist, &mut retries, "new-slot");
                        last_sweep = Instant::now();
                    }
                    continue;
                };
                if !seen_tasks.insert(task.path.clone()) {
                    continue;
                }
                let out = intercept_single_task(&task, lock, false, &whitelist.items, &mut guard_events);
                if out.needs_retry() {
                    schedule_retry(&mut retries, task.path);
                } else {
                    retries.remove(&task.path);
                }
            }
            if !guard_events.is_empty() {
                append_events_default(&guard_events);
            }
        }

        // Process due exponential-backoff retries.
        let now = Instant::now();
        let due: Vec<PathBuf> = retries
            .iter()
            .filter(|(_, entry)| entry.next_at <= now)
            .map(|(p, _)| p.clone())
            .collect();
        if !due.is_empty() {
            whitelist.reload_if_changed();
            let mut guard_events = Vec::new();
            for task_path in due {
                let task = resolve_task_from_path(&canonical_root, &task_path)
                    .or_else(|| resolve_task_from_path(tasks_dir, &task_path));
                let Some(task) = task else {
                    retries.remove(&task_path);
                    continue;
                };
                let out = intercept_single_task(&task, lock, false, &whitelist.items, &mut guard_events);
                if out.needs_retry() {
                    if let Some(entry) = retries.get_mut(&task_path) {
                        entry.attempts += 1;
                        if entry.attempts >= MAX_RETRY_ATTEMPTS {
                            log_event(
                                &format!(
                                    "retry budget exhausted for {}; will recheck on next sweep",
                                    task.key
                                ),
                                verbose,
                            );
                            retries.remove(&task_path);
                        } else {
                            entry.next_at = Instant::now() + retry_backoff(entry.attempts);
                        }
                    }
                } else {
                    retries.remove(&task_path);
                }
            }
            if !guard_events.is_empty() {
                append_events_default(&guard_events);
            }
        }
    }

    drop(fsevents_watcher);
    for (_, fd) in vnode_fds {
        unsafe { libc::close(fd) };
    }
    unsafe { libc::close(kq) };
    Ok(())
}

#[cfg(not(target_os = "macos"))]
pub fn watch_backup_loop(_tasks_dir: &Path, _lock: bool, _verbose: bool) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "GeminiBackup resident watcher is only supported on macOS",
    ))
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::os::macos::fs::MetadataExt;
    use std::process::{Command, Stdio};

    fn wait_for(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if pred() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        pred()
    }

    #[test]
    fn resident_watcher_intercepts_new_slots_nested_backups_and_exits_fast_on_sigterm() {
        let root = std::env::temp_dir().join(format!(
            "sweeper-backup-watch-e2e-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let exe = std::env::current_exe().unwrap();
        // Run the watcher inside a thread via watch_backup_loop? We test the real CLI child
        // process only when current_exe is the sweeper binary; in `cargo test` current_exe is
        // the test harness, so spawn a helper thread running FsEventsWatcher + verify directly
        // AND test watch_backup_loop startup/stop via a dedicated sub-process if built.
        let _ = exe;

        // Spawn a real `FSEventsWatcher` + `kqueue` loop on a background thread and verify
        // real-time recursive event delivery for both new user slots and nested `backup/` dirs.
        let kq = unsafe { libc::kqueue() };
        assert!(kq >= 0);
        const WAKE_ID: usize = 0x1234;
        let ev = libc::kevent {
            ident: WAKE_ID,
            filter: libc::EVFILT_USER,
            flags: libc::EV_ADD | libc::EV_CLEAR,
            fflags: 0,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        assert_eq!(
            unsafe { libc::kevent(kq, &ev, 1, std::ptr::null_mut(), 0, std::ptr::null()) },
            0
        );

        let canon = fs::canonicalize(&root).unwrap();
        let (tx, rx) = mpsc::channel();
        let watcher = super::super::fsevents::FsEventsWatcher::start(&canon, tx, kq, WAKE_ID)
            .expect("FSEventsWatcher should start");

        // Create a brand-new multi-user slot + nested backup dir AFTER FSEvents started.
        let nested_backup = root.join("users/user_live/c_11223344/backup");
        fs::create_dir_all(&nested_backup).unwrap();
        fs::write(nested_backup.join("payload.bin"), b"simulate gemini backup").unwrap();

        let received_nested = wait_for(Duration::from_secs(3), || {
            while let Ok(batch) = rx.try_recv() {
                for p in batch.paths {
                    if let Some(task) = resolve_task_from_path(&canon, &p)
                        && task.key == "user_live/c_11223344"
                    {
                        let mut evs = Vec::new();
                        let out = intercept_single_task(&task, true, false, &BTreeSet::new(), &mut evs);
                        if matches!(out, super::super::backup::TaskInterceptOutcome::Converted { .. }) {
                            return true;
                        }
                    }
                }
            }
            false
        });
        assert!(
            received_nested,
            "FSEvents must recursively detect and intercept nested users/<slot>/c_*/backup"
        );

        let meta = fs::symlink_metadata(&nested_backup).unwrap();
        assert!(meta.is_file() && meta.len() == 0);
        assert_ne!(meta.st_flags() & libc::UF_IMMUTABLE, 0);

        drop(watcher);
        unsafe { libc::close(kq) };

        // Unlock and clean up temp dir.
        let _ = super::super::backup::run_restore(&root, false);
        let _ = fs::remove_dir_all(&root);

        // If a compiled `sweeper` debug binary exists next to deps/, also smoke-test SIGTERM exit speed.
        if let Some(bin) = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent()?.parent().map(|d| d.join("sweeper")))
            .filter(|p| p.is_file())
        {
            let root2 = std::env::temp_dir().join(format!(
                "sweeper-backup-watch-cli-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&root2);
            fs::create_dir_all(&root2).unwrap();
            if let Ok(mut child) = Command::new(bin)
                .args(["--gemini-backup-watch", "--lock"])
                .arg(&root2)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                let live_task = root2.join("users/user9/c_deadbeef");
                std::thread::sleep(Duration::from_millis(120));
                fs::create_dir_all(&live_task).unwrap();
                let locked = wait_for(Duration::from_secs(3), || {
                    fs::symlink_metadata(live_task.join("backup"))
                        .is_ok_and(|m| m.is_file() && m.len() == 0 && (m.st_flags() & libc::UF_IMMUTABLE) != 0)
                });
                let stop_start = Instant::now();
                unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
                let status = child.wait().unwrap();
                let stop_elapsed = stop_start.elapsed();
                let _ = super::super::backup::run_restore(&root2, false);
                let _ = fs::remove_dir_all(&root2);
                assert!(locked, "CLI resident watcher must preempt newly created task with uchg lock");
                assert!(status.success(), "CLI watcher must exit 0 on SIGTERM: {status:?}");
                assert!(
                    stop_elapsed < Duration::from_secs(2),
                    "EVFILT_SIGNAL shutdown took too long: {stop_elapsed:?}"
                );
            }
        }
    }
}
