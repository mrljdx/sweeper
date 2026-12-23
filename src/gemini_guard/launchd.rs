#![cfg_attr(test, allow(dead_code))]

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub const BACKUP_LABEL: &str = "dev.sweeper.gemini-backup";
pub const NOTIFY_LABEL: &str = "dev.sweeper.gemini-notify";
pub const LOGIN_LABEL: &str = "dev.sweeper.login";
const SWEEPER_BUNDLE_ID: &str = "dev.sweeper.desktop";

const LEGACY_BACKUP_LABEL: &str = "com.user.disable-gemini-backup";
const LEGACY_NOTIFY_LABEL: &str = "com.user.gemini-notify";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonKind {
    BackupResident,
    NotifyKeepAlive,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DaemonHealthState {
    HealthyRunning { pid: u32 },
    UpgradeSyncing,
    DisabledByMacOsBtm,
    UnloadedOrTampered { reason: String },
    Faulted { exit_code: Option<i32>, detail: String },
    #[default]
    StoppedByUser,
}

impl DaemonHealthState {
    pub fn is_healthy(&self) -> bool {
        matches!(self, Self::HealthyRunning { .. } | Self::UpgradeSyncing)
    }

    pub fn is_anomalous(&self) -> bool {
        matches!(
            self,
            Self::DisabledByMacOsBtm
                | Self::UnloadedOrTampered { .. }
                | Self::Faulted { .. }
        )
    }

    pub fn is_btm_disabled(&self) -> bool {
        matches!(self, Self::DisabledByMacOsBtm)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchdPrintInfo {
    pub loaded: bool,
    pub pid: Option<u32>,
    pub state: String,
    pub runs: Option<u64>,
    pub last_exit_code: Option<i32>,
    pub last_terminating_signal: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OsProbeSnapshot {
    pub btm_disabled: bool,
    pub plist_exists: bool,
    pub binary_valid: bool,
    pub loaded: bool,
    pub pid: Option<u32>,
    pub state: String,
    pub runs: Option<u64>,
    pub last_exit_code: Option<i32>,
    pub last_terminating_signal: Option<String>,
    pub needs_upgrade: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcilePlan {
    pub adopted_intent: Option<bool>,
    pub should_install_or_upgrade: bool,
    pub should_run_intercept: bool,
    pub health: DaemonHealthState,
}

fn launch_agents_dir() -> io::Result<PathBuf> {
    let home = dirs::home_dir()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "home directory not found"))?;
    Ok(home.join("Library").join("LaunchAgents"))
}

pub fn plist_path(label: &str) -> io::Result<PathBuf> {
    Ok(launch_agents_dir()?.join(format!("{label}.plist")))
}

pub fn helper_bin_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("Sweeper").join("bin"))
}

pub fn stable_helper_path() -> Option<PathBuf> {
    helper_bin_dir().map(|d| d.join("sweeper-helper"))
}

fn helper_meta_path() -> Option<PathBuf> {
    helper_bin_dir().map(|d| d.join("helper.meta"))
}

pub fn read_staged_helper_version() -> Option<String> {
    let text = fs::read_to_string(helper_meta_path()?).ok()?;
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=')
            && k.trim() == "version"
            && !v.trim().is_empty()
        {
            return Some(v.trim().to_owned());
        }
    }
    None
}

fn read_staged_helper_meta() -> (Option<String>, Option<String>) {
    let Some(path) = helper_meta_path() else {
        return (None, None);
    };
    let Ok(text) = fs::read_to_string(path) else {
        return (None, None);
    };
    let mut version = None;
    let mut sha256 = None;
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            match k.trim() {
                "version" if !v.trim().is_empty() => version = Some(v.trim().to_owned()),
                "sha256" if !v.trim().is_empty() => sha256 = Some(v.trim().to_owned()),
                _ => {}
            }
        }
    }
    (version, sha256)
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65_536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize_hex())
}

fn current_exe_sha256(helper: &Path) -> Option<String> {
    static CACHED: OnceLock<Option<String>> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            let current = std::env::current_exe().ok()?;
            if current == helper {
                return None;
            }
            sha256_file(&current).ok()
        })
        .clone()
}

/// Stages the current executable to `~/Library/Application Support/Sweeper/bin/sweeper-helper`
/// so LaunchAgents remain stable across `.app` reinstalls or DMG replacements.
pub fn ensure_helper_staged() -> io::Result<PathBuf> {
    let current = std::env::current_exe()?;
    let Some(helper_path) = stable_helper_path() else {
        return Ok(current);
    };
    // If we are already running from the staged helper itself, no copy needed.
    if current == helper_path {
        return Ok(helper_path);
    }

    let current_ver = env!("CARGO_PKG_VERSION");
    let current_hash = current_exe_sha256(&helper_path)
        .map(Ok)
        .unwrap_or_else(|| sha256_file(&current))?;
    let (staged_ver, staged_hash) = read_staged_helper_meta();

    if helper_path.is_file()
        && staged_ver.as_deref() == Some(current_ver)
        && staged_hash.as_deref() == Some(current_hash.as_str())
    {
        return Ok(helper_path);
    }

    let dir = helper_path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "helper parent missing"))?;
    fs::create_dir_all(dir)?;

    static NEXT: AtomicU64 = AtomicU64::new(0);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let tmp_bin = dir.join(format!(".sweeper-helper-{}-{seq}.tmp", std::process::id()));
    let copy_res = (|| -> io::Result<()> {
        let mut src = File::open(&current)?;
        let mut dst = File::create(&tmp_bin)?;
        io::copy(&mut src, &mut dst)?;
        dst.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp_bin, fs::Permissions::from_mode(0o755))?;
        }
        drop(dst);
        // Strip quarantine & ensure valid code signature on the staged temp file BEFORE
        // atomically renaming it into place, avoiding any in-place mutation of `helper_path`.
        #[cfg(target_os = "macos")]
        ensure_helper_executable_signed(&tmp_bin);
        fs::rename(&tmp_bin, &helper_path)?;
        Ok(())
    })();
    if copy_res.is_err() {
        let _ = fs::remove_file(&tmp_bin);
        return copy_res.map(|_| helper_path);
    }

    if let Some(meta_path) = helper_meta_path() {
        let tmp_meta = dir.join(format!(".helper-meta-{}-{seq}.tmp", std::process::id()));
        let meta_res = (|| -> io::Result<()> {
            let mut f = File::create(&tmp_meta)?;
            writeln!(f, "version={current_ver}")?;
            writeln!(f, "sha256={current_hash}")?;
            f.sync_all()?;
            drop(f);
            fs::rename(&tmp_meta, &meta_path)
        })();
        if meta_res.is_err() {
            let _ = fs::remove_file(&tmp_meta);
            return meta_res.map(|_| helper_path);
        }
    }

    Ok(helper_path)
}

#[cfg(target_os = "macos")]
fn ensure_helper_executable_signed(path: &Path) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    // Strip quarantine xattr if present so launchd/AMFI won't block background spawn.
    if let Ok(c_path) = CString::new(path.as_os_str().as_bytes())
        && let Ok(c_attr) = CString::new("com.apple.quarantine")
    {
        unsafe {
            libc::removexattr(c_path.as_ptr(), c_attr.as_ptr(), 0);
        }
    }

    // Verify existing code signature; if missing or invalid (e.g. unsigned dev build), apply
    // an ad-hoc signature so Apple Silicon AMFI allows execution under launchd.
    let verified = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !verified {
        let _ = Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-", "--timestamp=none"])
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(target_os = "macos")]
fn uid() -> u32 {
    unsafe { libc::getuid() }
}

/// Parses `launchctl print-disabled gui/<uid>` output to determine whether `label` is
/// disabled by macOS Background Task Management (Login Items) or `launchctl disable`.
pub fn parse_print_disabled(output: &str, label: &str) -> bool {
    let quoted = format!("\"{label}\"");
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(&quoted)
            && let Some((_, val)) = rest.split_once("=>")
        {
            let v = val.trim().trim_end_matches(';');
            return matches!(v, "disabled" | "true");
        }
    }
    false
}

/// Parses `launchctl print gui/<uid>/<label>` stdout into structured health fields,
/// tracking brace depth so nested dictionaries (e.g. `endpoints = { ... }`) never
/// clobber top-level service properties.
pub fn parse_launchctl_print(output: &str) -> LaunchdPrintInfo {
    let mut info = LaunchdPrintInfo {
        loaded: !output.trim().is_empty(),
        ..Default::default()
    };
    let mut depth: usize = 0;
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('}') {
            depth = depth.saturating_sub(1);
            continue;
        }
        if depth == 1 {
            if let Some(val) = trimmed.strip_prefix("pid = ") {
                if let Ok(pid) = val.trim().parse::<u32>() {
                    info.pid = Some(pid);
                }
            } else if let Some(val) = trimmed.strip_prefix("state = ") {
                info.state = val.trim().to_owned();
            } else if let Some(val) = trimmed.strip_prefix("runs = ") {
                if let Ok(runs) = val.trim().parse::<u64>() {
                    info.runs = Some(runs);
                }
            } else if let Some(val) = trimmed.strip_prefix("last exit code = ") {
                let v = val.trim();
                if let Ok(code) = v.parse::<i32>() {
                    info.last_exit_code = Some(code);
                }
            } else if let Some(val) = trimmed.strip_prefix("last terminating signal = ") {
                let v = val.trim();
                if !v.is_empty() && v != "(never exited)" {
                    info.last_terminating_signal = Some(v.to_owned());
                }
            }
        }
        if trimmed.ends_with('{') {
            depth += 1;
        }
    }
    info
}

/// Pure health evaluator implementing the 6-state OS ground-truth model.
pub fn evaluate_health(
    _kind: DaemonKind,
    user_intent: Option<bool>,
    probe: &OsProbeSnapshot,
) -> DaemonHealthState {
    if probe.btm_disabled && user_intent != Some(false) {
        return DaemonHealthState::DisabledByMacOsBtm;
    }

    if user_intent == Some(false) && !probe.loaded {
        return DaemonHealthState::StoppedByUser;
    }

    if probe.loaded {
        if probe.needs_upgrade {
            return DaemonHealthState::UpgradeSyncing;
        }
        // An active PID always means the resident daemon is healthy right now —
        // never let a stale historical `last_exit_code` mark a live process as faulted.
        if let Some(pid) = probe.pid {
            return DaemonHealthState::HealthyRunning { pid };
        }
        // `spawn scheduled` is a transient launchd state right after bootstrap/restart.
        if probe.state == "spawn scheduled" {
            return DaemonHealthState::UpgradeSyncing;
        }
        if let Some(sig) = probe.last_terminating_signal.as_deref() {
            return DaemonHealthState::Faulted {
                exit_code: None,
                detail: sig.to_owned(),
            };
        }
        if let Some(code) = probe.last_exit_code
            && code != 0
        {
            return DaemonHealthState::Faulted {
                exit_code: Some(code),
                detail: format!("exit code {code}"),
            };
        }
        let detail = if probe.runs == Some(0)
            && matches!(probe.state.as_str(), "" | "waiting" | "not running")
        {
            "not running (check Login Items)".to_owned()
        } else if !probe.state.is_empty() {
            probe.state.clone()
        } else {
            "not running".to_owned()
        };
        return DaemonHealthState::Faulted {
            exit_code: probe.last_exit_code,
            detail,
        };
    }

    // Not loaded in gui/<uid>
    if user_intent == Some(true) {
        let reason = if !probe.plist_exists {
            "LaunchAgent plist removed".to_owned()
        } else if !probe.binary_valid {
            "Helper binary missing".to_owned()
        } else {
            "Unloaded from launchd".to_owned()
        };
        return DaemonHealthState::UnloadedOrTampered { reason };
    }

    DaemonHealthState::StoppedByUser
}

/// Pure reconciliation planner for startup, upgrade, reinstall, and BTM arbitration.
pub fn plan_reconciliation(
    kind: DaemonKind,
    user_intent: Option<bool>,
    default_on: bool,
    probe: &OsProbeSnapshot,
) -> ReconcilePlan {
    // Scenario C: macOS BTM disabled
    if probe.btm_disabled && user_intent != Some(false) {
        return ReconcilePlan {
            adopted_intent: if user_intent.is_none() && (probe.plist_exists || default_on) {
                Some(true)
            } else {
                None
            },
            should_install_or_upgrade: false,
            should_run_intercept: false,
            health: DaemonHealthState::DisabledByMacOsBtm,
        };
    }

    // Scenario A: Upgrade / reinstall adoption — OS already has the agent registered or loaded
    if (probe.loaded || probe.plist_exists) && user_intent != Some(true) {
        // If user explicitly turned it off (Some(false)) AND it's not loaded, respect StoppedByUser.
        if user_intent == Some(false) && !probe.loaded {
            return ReconcilePlan {
                adopted_intent: None,
                should_install_or_upgrade: false,
                should_run_intercept: false,
                health: DaemonHealthState::StoppedByUser,
            };
        }
        // Otherwise adopt the active OS daemon!
        let needs_sync = probe.needs_upgrade || !probe.loaded || !probe.binary_valid;
        return ReconcilePlan {
            adopted_intent: Some(true),
            should_install_or_upgrade: needs_sync,
            should_run_intercept: kind == DaemonKind::BackupResident && needs_sync,
            health: if needs_sync {
                DaemonHealthState::UpgradeSyncing
            } else {
                evaluate_health(kind, Some(true), probe)
            },
        };
    }

    // Scenario B: Fresh install where default_on is true
    if user_intent.is_none() && default_on {
        return ReconcilePlan {
            adopted_intent: Some(true),
            should_install_or_upgrade: true,
            should_run_intercept: kind == DaemonKind::BackupResident,
            health: DaemonHealthState::UpgradeSyncing,
        };
    }

    // User wants it ON and it is loaded, but binary/plist config needs silent hot-upgrade
    if user_intent == Some(true) && probe.loaded && probe.needs_upgrade {
        return ReconcilePlan {
            adopted_intent: None,
            should_install_or_upgrade: true,
            should_run_intercept: kind == DaemonKind::BackupResident,
            health: DaemonHealthState::UpgradeSyncing,
        };
    }

    ReconcilePlan {
        adopted_intent: None,
        should_install_or_upgrade: false,
        should_run_intercept: false,
        health: evaluate_health(kind, user_intent, probe),
    }
}

#[cfg(target_os = "macos")]
fn is_btm_disabled(label: &str) -> bool {
    let domain = format!("gui/{}", uid());
    Command::new("/bin/launchctl")
        .args(["print-disabled", &domain])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .map(|o| parse_print_disabled(&String::from_utf8_lossy(&o.stdout), label))
        .unwrap_or(false)
}

#[cfg(not(target_os = "macos"))]
fn is_btm_disabled(_label: &str) -> bool {
    false
}

#[cfg(target_os = "macos")]
fn query_launchctl_print(label: &str) -> LaunchdPrintInfo {
    let target = format!("gui/{}/{label}", uid());
    let output = Command::new("/bin/launchctl")
        .args(["print", &target])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match output {
        Ok(o) if o.status.success() => parse_launchctl_print(&String::from_utf8_lossy(&o.stdout)),
        _ => LaunchdPrintInfo::default(),
    }
}

#[cfg(not(target_os = "macos"))]
fn query_launchctl_print(_label: &str) -> LaunchdPrintInfo {
    LaunchdPrintInfo::default()
}

fn extract_first_program_arg(plist_xml: &str) -> Option<String> {
    let idx = plist_xml.find("<key>ProgramArguments</key>")?;
    let rest = &plist_xml[idx..];
    let start = rest.find("<string>")? + "<string>".len();
    let tail = &rest[start..];
    let end = tail.find("</string>")?;
    Some(
        tail[..end]
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'"),
    )
}

/// Probes real macOS `launchd` ground truth for `label` (must be called on a background thread!).
pub fn probe_daemon(
    kind: DaemonKind,
    label: &str,
    _tasks_dir: Option<&Path>,
) -> OsProbeSnapshot {
    let plist_file = plist_path(label).ok();
    let plist_text = plist_file
        .as_ref()
        .and_then(|p| fs::read_to_string(p).ok());
    let plist_exists = plist_text.is_some();

    let prog_arg = plist_text.as_deref().and_then(extract_first_program_arg);
    let binary_valid = prog_arg
        .as_deref()
        .map(|p| Path::new(p).is_file())
        .unwrap_or(false);

    let btm_disabled = is_btm_disabled(label);
    let print_info = query_launchctl_print(label);

    // Determine whether helper binary or plist schema need a silent hot-upgrade.
    let mut needs_upgrade = false;
    if plist_exists {
        if let Some(helper) = stable_helper_path() {
            let current_ver = env!("CARGO_PKG_VERSION");
            let (staged_ver, staged_hash) = read_staged_helper_meta();
            let current_hash = current_exe_sha256(&helper);
            if prog_arg.as_deref() != Some(helper.to_string_lossy().as_ref())
                || staged_ver.as_deref() != Some(current_ver)
                || (current_hash.is_some() && staged_hash != current_hash)
                || !helper.is_file()
            {
                needs_upgrade = true;
            }
        }
        if let Some(xml) = plist_text.as_deref() {
            // Upgrade older plists that lack macOS 13+ BTM bundle attribution.
            if !xml.contains("<key>AssociatedBundleIdentifiers</key>") {
                needs_upgrade = true;
            }
            // Silently migrate legacy WatchPaths backup agents to resident FSEvents+kqueue mode.
            if kind == DaemonKind::BackupResident
                && (!xml.contains("<string>--gemini-backup-watch</string>")
                    || xml.contains("<key>WatchPaths</key>"))
            {
                needs_upgrade = true;
            }
            // Upgrade older notify agents with 5s throttle or shared stderr/runtime log path.
            if kind == DaemonKind::NotifyKeepAlive
                && !xml.contains("/tmp/sweeper-gemini-notify.err.log")
            {
                needs_upgrade = true;
            }
        }
    }

    OsProbeSnapshot {
        btm_disabled,
        plist_exists,
        binary_valid,
        loaded: print_info.loaded,
        pid: print_info.pid,
        state: print_info.state,
        runs: print_info.runs,
        last_exit_code: print_info.last_exit_code,
        last_terminating_signal: print_info.last_terminating_signal,
        needs_upgrade,
    }
}

pub fn probe_health(
    kind: DaemonKind,
    label: &str,
    user_intent: Option<bool>,
    tasks_dir: Option<&Path>,
) -> DaemonHealthState {
    let probe = probe_daemon(kind, label, tasks_dir);
    evaluate_health(kind, user_intent, &probe)
}

#[cfg(target_os = "macos")]
pub fn open_macos_login_items() {
    let _ = Command::new("/usr/bin/open")
        .arg("x-apple.systempreferences:com.apple.LoginItems-Settings.extension")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

#[cfg(not(target_os = "macos"))]
pub fn open_macos_login_items() {}

#[cfg(target_os = "macos")]
fn wait_until_unloaded(label: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !query_launchctl_print(label).loaded {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(target_os = "macos")]
fn wait_until_running(label: &str, timeout: Duration) -> LaunchdPrintInfo {
    let deadline = Instant::now() + timeout;
    let mut last = LaunchdPrintInfo::default();
    while Instant::now() < deadline {
        last = query_launchctl_print(label);
        if last.pid.is_some() {
            return last;
        }
        if last.last_terminating_signal.is_some()
            || last.last_exit_code.is_some_and(|c| c != 0)
        {
            return last;
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    last
}

#[cfg(target_os = "macos")]
fn bootout_service(label: &str, path: &Path) {
    let domain = format!("gui/{}", uid());
    let target = format!("{domain}/{label}");
    let _ = Command::new("/bin/launchctl")
        .args(["bootout", &target])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if path.is_file() {
        let _ = Command::new("/bin/launchctl")
            .args(["bootout", &domain])
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    wait_until_unloaded(label, Duration::from_millis(1_500));
}

#[cfg(target_os = "macos")]
fn bootout_and_remove(label: &str) -> io::Result<()> {
    let path = plist_path(label)?;
    bootout_service(label, &path);
    if path.is_file() {
        fs::remove_file(path)?;
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn bootout_and_remove(_label: &str) -> io::Result<()> {
    Ok(())
}

#[cfg(target_os = "macos")]
fn write_and_bootstrap(label: &str, xml: &str, expect_running: bool) -> io::Result<()> {
    let dir = launch_agents_dir()?;
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{label}.plist"));

    // Step 1: Unload any existing service BEFORE overwriting the plist and wait until
    // launchd confirms teardown (prevents EIO / ThrottleInterval conflicts).
    bootout_service(label, &path);

    // Step 2: Atomically write and validate the new plist.
    let tmp = dir.join(format!(".{label}-{}.tmp", std::process::id()));
    let write_res = (|| -> io::Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(xml.as_bytes())?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, &path)
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp);
        return write_res;
    }

    let lint = Command::new("/usr/bin/plutil")
        .args(["-lint"])
        .arg(&path)
        .stdin(Stdio::null())
        .output();
    if let Ok(out) = lint
        && !out.status.success()
    {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("plutil validation failed for {label}: {stderr}"),
        ));
    }

    // Step 3: Clear any stale launchctl disabled flag for this label.
    let domain = format!("gui/{}", uid());
    let target = format!("{domain}/{label}");
    let _ = Command::new("/bin/launchctl")
        .args(["enable", &target])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    // Step 4: Bootstrap into gui/<uid>, capturing real stderr and retrying once on transient
    // launchd teardown races (e.g. error 5 Input/output error).
    let run_bootstrap = || {
        Command::new("/bin/launchctl")
            .args(["bootstrap", &domain])
            .arg(&path)
            .stdin(Stdio::null())
            .output()
    };
    let mut out = run_bootstrap()?;
    if !out.status.success() {
        std::thread::sleep(Duration::from_millis(200));
        bootout_service(label, &path);
        out = run_bootstrap()?;
    }
    if !out.status.success() {
        let detail = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let detail = if detail.is_empty() {
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        } else {
            detail
        };
        return Err(io::Error::other(format!(
            "launchctl bootstrap failed for {label} (exit {:?}): {detail}",
            out.status.code()
        )));
    }

    // Step 5: For KeepAlive resident daemons, wait briefly for RunAtLoad to spawn a PID;
    // only issue `kickstart` (WITHOUT `-k`, so we never kill a freshly spawned process!)
    // if launchd has not spawned it yet.
    if expect_running {
        let info = wait_until_running(label, Duration::from_millis(400));
        if info.pid.is_none()
            && info.last_terminating_signal.is_none()
            && !info.last_exit_code.is_some_and(|c| c != 0)
        {
            let _ = Command::new("/bin/launchctl")
                .args(["kickstart", &target])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let _ = wait_until_running(label, Duration::from_millis(1_200));
        }
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn write_and_bootstrap(_label: &str, _xml: &str, _expect_running: bool) -> io::Result<()> {
    Ok(())
}

fn current_exe_path() -> io::Result<PathBuf> {
    std::env::current_exe()
}

/// If the current executable resides inside a `.app/Contents/MacOS/<bin>` bundle,
/// return the `.app` bundle path so Login Item can launch via `/usr/bin/open -a`.
fn enclosing_app_bundle(exe: &Path) -> Option<PathBuf> {
    let macos_dir = exe.parent()?;
    if macos_dir.file_name()?.to_str()? != "MacOS" {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name()?.to_str()? != "Contents" {
        return None;
    }
    let app_dir = contents_dir.parent()?;
    if app_dir.extension()?.to_str()? == "app" {
        Some(app_dir.to_path_buf())
    } else {
        None
    }
}

fn render_backup_plist(exe: &Path, lock: bool, tasks_dir: &Path) -> String {
    let exe_xml = xml_escape(&exe.to_string_lossy());
    let tasks_xml = xml_escape(&tasks_dir.to_string_lossy());
    let lock_arg = if lock {
        "        <string>--lock</string>\n"
    } else {
        ""
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{BACKUP_LABEL}</string>
    <key>AssociatedBundleIdentifiers</key>
    <array>
        <string>{SWEEPER_BUNDLE_ID}</string>
    </array>
    <key>ProgramArguments</key>
    <array>
        <string>{exe_xml}</string>
        <string>--gemini-backup-watch</string>
{lock_arg}        <string>{tasks_xml}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>ThrottleInterval</key>
    <integer>1</integer>
    <key>StandardOutPath</key>
    <string>/dev/null</string>
    <key>StandardErrorPath</key>
    <string>/tmp/sweeper-gemini-backup.err.log</string>
</dict>
</plist>
"#
    )
}

pub fn sync_backup_agent(enabled: bool, lock: bool, tasks_dir: &Path) -> io::Result<()> {
    if !enabled {
        bootout_and_remove(LEGACY_BACKUP_LABEL)?;
        return bootout_and_remove(BACKUP_LABEL);
    }
    // Migrate legacy standalone GeminiBackup LaunchAgent if present.
    let _ = bootout_and_remove(LEGACY_BACKUP_LABEL);

    fs::create_dir_all(tasks_dir)?;
    let exe = ensure_helper_staged().or_else(|_| current_exe_path())?;
    let xml = render_backup_plist(&exe, lock, tasks_dir);
    write_and_bootstrap(BACKUP_LABEL, &xml, true)
}

pub fn sync_notify_agent(enabled: bool, config_path: &Path) -> io::Result<()> {
    if !enabled {
        bootout_and_remove(LEGACY_NOTIFY_LABEL)?;
        return bootout_and_remove(NOTIFY_LABEL);
    }
    // Migrate legacy standalone GeminiNotify LaunchAgent if present.
    let _ = bootout_and_remove(LEGACY_NOTIFY_LABEL);

    let exe = ensure_helper_staged().or_else(|_| current_exe_path())?;
    let exe_xml = xml_escape(&exe.to_string_lossy());
    let cfg_xml = xml_escape(&config_path.to_string_lossy());
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{NOTIFY_LABEL}</string>
    <key>AssociatedBundleIdentifiers</key>
    <array>
        <string>{SWEEPER_BUNDLE_ID}</string>
    </array>
    <key>ProgramArguments</key>
    <array>
        <string>{exe_xml}</string>
        <string>--gemini-notify-watch</string>
        <string>--config</string>
        <string>{cfg_xml}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>ThrottleInterval</key>
    <integer>1</integer>
    <key>ProcessType</key>
    <string>Background</string>
    <key>LowPriorityIO</key>
    <true/>
    <key>LowPriorityBackgroundIO</key>
    <true/>
    <key>Nice</key>
    <integer>10</integer>
    <key>EnvironmentVariables</key>
    <dict>
        <key>PATH</key>
        <string>/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin</string>
    </dict>
    <key>StandardOutPath</key>
    <string>/dev/null</string>
    <key>StandardErrorPath</key>
    <string>/tmp/sweeper-gemini-notify.err.log</string>
</dict>
</plist>
"#
    );
    write_and_bootstrap(NOTIFY_LABEL, &xml, true)
}

pub fn sync_login_agent(enabled: bool) -> io::Result<()> {
    if !enabled {
        return bootout_and_remove(LOGIN_LABEL);
    }
    let exe = current_exe_path()?;
    let args_xml = if let Some(app_bundle) = enclosing_app_bundle(&exe) {
        let app_xml = xml_escape(&app_bundle.to_string_lossy());
        format!(
            "        <string>/usr/bin/open</string>\n        <string>-a</string>\n        <string>{app_xml}</string>"
        )
    } else {
        let exe_xml = xml_escape(&exe.to_string_lossy());
        format!("        <string>{exe_xml}</string>")
    };
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LOGIN_LABEL}</string>
    <key>AssociatedBundleIdentifiers</key>
    <array>
        <string>{SWEEPER_BUNDLE_ID}</string>
    </array>
    <key>ProgramArguments</key>
    <array>
{args_xml}
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>StandardOutPath</key>
    <string>/dev/null</string>
    <key>StandardErrorPath</key>
    <string>/dev/null</string>
</dict>
</plist>
"#
    );
    // For login item, write the plist without immediately launching a second copy of Sweeper.
    let dir = launch_agents_dir()?;
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{LOGIN_LABEL}.plist"));
    let tmp = dir.join(format!(".{LOGIN_LABEL}-{}.tmp", std::process::id()));
    let write_res = (|| -> io::Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(xml.as_bytes())?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, &path)
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp);
        return write_res;
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("/usr/bin/plutil")
            .args(["-lint"])
            .arg(&path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    Ok(())
}

// Compact pure-Rust SHA-256 (FIPS 180-4) for zero-dependency helper binary fingerprinting.
struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (i, chunk) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*chunk);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for (i, &wi) in w.iter().enumerate() {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(Self::K[i])
                .wrapping_add(wi);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, delta) in self.state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(delta);
        }
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self.total_len.wrapping_mul(8);
        self.update(&[0x80]);
        let pad_len = if self.buf_len <= 56 {
            56 - self.buf_len
        } else {
            120 - self.buf_len
        };
        let zeros = [0u8; 64];
        let mut rem = pad_len;
        while rem > 0 {
            let chunk = rem.min(64);
            self.update(&zeros[..chunk]);
            rem -= chunk;
        }
        self.update(&bit_len.to_be_bytes());
        let mut out = String::with_capacity(64);
        for word in self.state {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{word:08x}");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_enclosing_app_bundle() {
        let exe = Path::new("/Applications/Sweeper.app/Contents/MacOS/sweeper");
        assert_eq!(
            enclosing_app_bundle(exe),
            Some(PathBuf::from("/Applications/Sweeper.app"))
        );
        let cli = Path::new("/Users/dev/target/debug/sweeper");
        assert_eq!(enclosing_app_bundle(cli), None);
    }

    #[test]
    fn escapes_xml_special_chars() {
        assert_eq!(
            xml_escape("A&B<C>\"'"),
            "A&amp;B&lt;C&gt;&quot;&apos;"
        );
    }

    #[test]
    fn backup_plist_uses_resident_fsevents_watcher_and_btm_bundle_id() {
        let plist = render_backup_plist(
            Path::new("/Users/dev/Library/Application Support/Sweeper/bin/sweeper-helper"),
            true,
            Path::new("/Users/dev/.gemini/tasks"),
        );
        assert!(plist.contains("<string>--gemini-backup-watch</string>"));
        assert!(plist.contains("<string>--lock</string>"));
        assert!(plist.contains("<key>KeepAlive</key>"));
        assert!(plist.contains("<key>AssociatedBundleIdentifiers</key>"));
        assert!(plist.contains("<string>dev.sweeper.desktop</string>"));
        assert!(!plist.contains("<key>WatchPaths</key>"));
        assert!(!plist.contains("<key>LowPriorityIO</key>"));
    }

    #[test]
    fn parses_launchctl_print_disabled_and_print_outputs() {
        let disabled_out = r#"
disabled services = {
    "dev.sweeper.gemini-backup" => disabled
    "dev.sweeper.gemini-notify" => enabled
    "com.example.other" => true
}
"#;
        assert!(parse_print_disabled(disabled_out, BACKUP_LABEL));
        assert!(!parse_print_disabled(disabled_out, NOTIFY_LABEL));
        assert!(parse_print_disabled(disabled_out, "com.example.other"));

        let nested_print = r#"
gui/501/dev.sweeper.gemini-notify = {
    state = running
    pid = 4812
    runs = 3
    last exit code = 15
    endpoints = {
        state = not running
        pid = 99999
    }
}
"#;
        let rinfo = parse_launchctl_print(nested_print);
        assert!(rinfo.loaded);
        assert_eq!(rinfo.pid, Some(4812));
        assert_eq!(rinfo.state, "running");
        assert_eq!(rinfo.runs, Some(3));
        assert_eq!(rinfo.last_exit_code, Some(15));

        let killed_print = r#"
gui/501/dev.sweeper.gemini-notify = {
    state = not running
    runs = 1
    last exit code = (never exited)
    last terminating signal = Killed: 9
}
"#;
        let kinfo = parse_launchctl_print(killed_print);
        assert!(kinfo.loaded);
        assert_eq!(kinfo.pid, None);
        assert_eq!(kinfo.last_exit_code, None);
        assert_eq!(kinfo.last_terminating_signal.as_deref(), Some("Killed: 9"));
    }

    #[test]
    fn reconciler_adopts_loaded_daemon_on_upgrade_detects_btm_and_prioritizes_live_pid() {
        // 1. Live running PID with stale non-zero historical exit code -> still HealthyRunning!
        let running_with_history = OsProbeSnapshot {
            btm_disabled: false,
            plist_exists: true,
            binary_valid: true,
            loaded: true,
            pid: Some(4242),
            state: "running".to_owned(),
            runs: Some(2),
            last_exit_code: Some(15),
            last_terminating_signal: None,
            needs_upgrade: false,
        };
        assert_eq!(
            evaluate_health(DaemonKind::BackupResident, Some(true), &running_with_history),
            DaemonHealthState::HealthyRunning { pid: 4242 }
        );

        // 2. Transient `spawn scheduled` state -> UpgradeSyncing (NOT Faulted)
        let spawning_probe = OsProbeSnapshot {
            pid: None,
            state: "spawn scheduled".to_owned(),
            last_exit_code: None,
            ..running_with_history.clone()
        };
        assert_eq!(
            evaluate_health(DaemonKind::NotifyKeepAlive, Some(true), &spawning_probe),
            DaemonHealthState::UpgradeSyncing
        );

        // 3. Upgrade/reinstall with empty user_intent (None) while launchd is already loaded -> Adopt!
        let plan_adopt = plan_reconciliation(
            DaemonKind::BackupResident,
            None,
            true,
            &running_with_history,
        );
        assert_eq!(plan_adopt.adopted_intent, Some(true));
        assert_eq!(
            plan_adopt.health,
            DaemonHealthState::HealthyRunning { pid: 4242 }
        );

        // 4. Upgrade where plist/helper drifted (e.g. WatchPaths -> FSEvents) -> Adopt + Hot-Upgrade
        let drifted_probe = OsProbeSnapshot {
            needs_upgrade: true,
            ..running_with_history.clone()
        };
        let plan_upgrade = plan_reconciliation(
            DaemonKind::BackupResident,
            None,
            true,
            &drifted_probe,
        );
        assert_eq!(plan_upgrade.adopted_intent, Some(true));
        assert!(plan_upgrade.should_install_or_upgrade);
        assert!(plan_upgrade.should_run_intercept);
        assert_eq!(plan_upgrade.health, DaemonHealthState::UpgradeSyncing);

        // 5. macOS BTM disabled -> DisabledByMacOsBtm alert (never fake healthy!)
        let btm_probe = OsProbeSnapshot {
            btm_disabled: true,
            plist_exists: true,
            binary_valid: true,
            loaded: false,
            ..Default::default()
        };
        assert_eq!(
            evaluate_health(DaemonKind::BackupResident, Some(true), &btm_probe),
            DaemonHealthState::DisabledByMacOsBtm
        );

        // 6. External removal when user_intent == Some(true) -> UnloadedOrTampered
        let tampered_probe = OsProbeSnapshot {
            btm_disabled: false,
            plist_exists: false,
            binary_valid: false,
            loaded: false,
            ..Default::default()
        };
        assert!(matches!(
            evaluate_health(DaemonKind::BackupResident, Some(true), &tampered_probe),
            DaemonHealthState::UnloadedOrTampered { .. }
        ));
    }

    #[test]
    fn sha256_matches_standard_test_vector() {
        let mut h = Sha256::new();
        h.update(b"abc");
        assert_eq!(
            h.finalize_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
