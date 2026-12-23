use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use super::sounds::{
    DEFAULT_BLOCKED_SOUND, DEFAULT_COMPLETE_SOUND, normalize_sound_name, play_sound_detached,
};

const GEMINI_BUNDLE_ID: &str = "com.google.GeminiMacOS";
const RUNTIME_LOG_PATH: &str = "/tmp/sweeper-gemini-notify.log";
const MAX_RUNTIME_LOG_BYTES: u64 = 131_072;

#[derive(Debug, Clone, PartialEq)]
pub struct GeminiNotifyConfig {
    pub enabled: bool,
    pub notify_complete: bool,
    pub notify_blocked: bool,
    /// When true, mute notifications while Gemini App is frontmost.
    pub mute_when_frontmost: bool,
    pub min_duration_sec: u32,
    pub quiet_hours: String,
    pub cooldown_sec: u32,
    pub enable_sound: bool,
    /// System sound stem (e.g. "Tink") or full path.
    pub sound_complete: String,
    /// System sound stem (e.g. "Pop") or full path.
    pub sound_blocked: String,
    /// Playback volume multiplier in 0.1..=2.0.
    pub sound_volume: f32,
    pub enable_banner: bool,
    pub open_on_click_blocked: String,
}

impl Default for GeminiNotifyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            notify_complete: true,
            notify_blocked: true,
            mute_when_frontmost: false,
            min_duration_sec: 0,
            quiet_hours: String::new(),
            cooldown_sec: 5,
            enable_sound: true,
            sound_complete: DEFAULT_COMPLETE_SOUND.to_owned(),
            sound_blocked: DEFAULT_BLOCKED_SOUND.to_owned(),
            sound_volume: 1.0,
            enable_banner: true,
            open_on_click_blocked: "conversation".to_owned(),
        }
    }
}

impl GeminiNotifyConfig {
    pub fn default_config_path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("Sweeper").join("gemini-notify.conf"))
    }

    pub fn load_default() -> Self {
        Self::default_config_path()
            .map(|p| Self::load(&p))
            .unwrap_or_default()
    }

    pub fn load(path: &Path) -> Self {
        let mut cfg = Self::default();
        let Ok(text) = fs::read_to_string(path) else {
            return cfg;
        };
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let mut val = v.trim();
            if val.len() >= 2
                && ((val.starts_with('"') && val.ends_with('"'))
                    || (val.starts_with('\'') && val.ends_with('\'')))
            {
                val = &val[1..val.len() - 1];
            }
            match key {
                "ENABLED" => cfg.enabled = parse_bool(val, cfg.enabled),
                "NOTIFY_COMPLETE" => cfg.notify_complete = parse_bool(val, cfg.notify_complete),
                "NOTIFY_BLOCKED" => cfg.notify_blocked = parse_bool(val, cfg.notify_blocked),
                "NOTIFY_WHEN_FRONTMOST" => {
                    cfg.mute_when_frontmost = !parse_bool(val, !cfg.mute_when_frontmost)
                }
                "MIN_DURATION_SEC" => {
                    if let Ok(v) = val.parse::<u32>() {
                        cfg.min_duration_sec = v.min(3600);
                    }
                }
                "QUIET_HOURS" => cfg.quiet_hours = val.to_owned(),
                "COOLDOWN_SEC" => {
                    if let Ok(v) = val.parse::<u32>() {
                        cfg.cooldown_sec = v.min(300);
                    }
                }
                "ENABLE_SOUND" => cfg.enable_sound = parse_bool(val, cfg.enable_sound),
                "SOUND_COMPLETE" => {
                    cfg.sound_complete = normalize_sound_name(val, DEFAULT_COMPLETE_SOUND)
                }
                "SOUND_BLOCKED" => {
                    cfg.sound_blocked = normalize_sound_name(val, DEFAULT_BLOCKED_SOUND)
                }
                "SOUND_VOLUME" => {
                    if let Ok(v) = val.parse::<f32>()
                        && v.is_finite()
                    {
                        cfg.sound_volume = v.clamp(0.1, 2.0);
                    }
                }
                "ENABLE_BANNER" => cfg.enable_banner = parse_bool(val, cfg.enable_banner),
                "OPEN_ON_CLICK_BLOCKED" if !val.is_empty() => {
                    cfg.open_on_click_blocked = val.to_owned()
                }
                _ => {}
            }
        }
        cfg
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        let (temp, mut file) = loop {
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let temp = dir.join(format!(".gemini-notify-{}-{seq}.tmp", std::process::id()));
            match File::create_new(&temp) {
                Ok(file) => break (temp, file),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        };
        let b = |v: bool| if v { "1" } else { "0" };
        let clean_quiet = self.quiet_hours.trim().replace(['\n', '\r', '"'], "");
        let complete_sound = normalize_sound_name(&self.sound_complete, DEFAULT_COMPLETE_SOUND);
        let blocked_sound = normalize_sound_name(&self.sound_blocked, DEFAULT_BLOCKED_SOUND);
        let vol = self.sound_volume.clamp(0.1, 2.0);

        let result = (|| {
            writeln!(file, "# Sweeper GeminiNotify configuration (hot-reloaded)")?;
            writeln!(file, "ENABLED={}", b(self.enabled))?;
            writeln!(file, "NOTIFY_COMPLETE={}", b(self.notify_complete))?;
            writeln!(file, "NOTIFY_BLOCKED={}", b(self.notify_blocked))?;
            writeln!(
                file,
                "NOTIFY_WHEN_FRONTMOST={}",
                b(!self.mute_when_frontmost)
            )?;
            writeln!(file, "MIN_DURATION_SEC={}", self.min_duration_sec)?;
            writeln!(file, "QUIET_HOURS=\"{clean_quiet}\"")?;
            writeln!(file, "COOLDOWN_SEC={}", self.cooldown_sec)?;
            writeln!(file, "ENABLE_SOUND={}", b(self.enable_sound))?;
            writeln!(
                file,
                "SOUND_COMPLETE=\"/System/Library/Sounds/{complete_sound}.aiff\""
            )?;
            writeln!(
                file,
                "SOUND_BLOCKED=\"/System/Library/Sounds/{blocked_sound}.aiff\""
            )?;
            writeln!(file, "SOUND_VOLUME={vol:.2}")?;
            writeln!(file, "ENABLE_BANNER={}", b(self.enable_banner))?;
            writeln!(
                file,
                "OPEN_ON_CLICK_BLOCKED=\"{}\"",
                self.open_on_click_blocked.trim()
            )?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result
    }
}

fn parse_bool(val: &str, default: bool) -> bool {
    match val.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => true,
        "0" | "false" | "no" | "off" => false,
        _ => default,
    }
}

/// Validates a `HH:MM-HH:MM` quiet hours string (empty string is valid and means disabled).
pub fn is_valid_quiet_hours(spec: &str) -> bool {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return true;
    }
    parse_quiet_hours_minutes(trimmed).is_some()
}

fn parse_quiet_hours_minutes(spec: &str) -> Option<(u16, u16)> {
    let (start_s, end_s) = spec.trim().split_once('-')?;
    let start = parse_hhmm(start_s.trim())?;
    let end = parse_hhmm(end_s.trim())?;
    Some((start, end))
}

fn parse_hhmm(s: &str) -> Option<u16> {
    let (h_s, m_s) = s.split_once(':')?;
    let h: u16 = h_s.trim().parse().ok()?;
    let m: u16 = m_s.trim().parse().ok()?;
    if h < 24 && m < 60 {
        Some(h * 60 + m)
    } else {
        None
    }
}

pub fn in_quiet_hours_at(spec: &str, hour: u16, minute: u16) -> bool {
    let Some((start, end)) = parse_quiet_hours_minutes(spec) else {
        return false;
    };
    if start == end {
        return false;
    }
    let cur = hour * 60 + minute;
    if start < end {
        cur >= start && cur < end
    } else {
        // Cross-midnight window such as 23:00-08:00
        cur >= start || cur < end
    }
}

pub fn in_quiet_hours_now(spec: &str) -> bool {
    if spec.trim().is_empty() {
        return false;
    }
    #[cfg(unix)]
    {
        let secs = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_secs() as libc::time_t)
            .unwrap_or(0);
        let mut tm = std::mem::MaybeUninit::<libc::tm>::uninit();
        if !unsafe { libc::localtime_r(&secs, tm.as_mut_ptr()) }.is_null() {
            let t = unsafe { tm.assume_init() };
            return in_quiet_hours_at(spec, t.tm_hour as u16, t.tm_min as u16);
        }
    }
    false
}

/// Extracts `c_<16 hex chars>` from `/bard-client-sync/c_...`.
pub fn extract_chat_id(line: &str) -> Option<String> {
    let needle = "/bard-client-sync/c_";
    let mut search = line;
    let mut last_match = None;
    while let Some(idx) = search.find(needle) {
        let rest = &search[idx + needle.len()..];
        if rest.len() >= 16 {
            let hex = &rest[..16];
            let boundary_ok = rest
                .as_bytes()
                .get(16)
                .is_none_or(|b| !b.is_ascii_alphanumeric() && *b != b'_');
            if boundary_ok && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                last_match = Some(format!("c_{hex}"));
            }
        }
        search = &search[idx + needle.len()..];
    }
    last_match
}

/// Parses `[Stream] [12.3s] RECV#42: isMessageTreeCompleted=true` and returns duration in seconds.
pub fn parse_stream_complete(line: &str) -> Option<f64> {
    if !line.contains("isMessageTreeCompleted=true") {
        return None;
    }
    let after_stream = line.split_once("[Stream]")?.1.trim_start();
    let after_open = after_stream.strip_prefix('[')?;
    let (dur_part, rest) = after_open.split_once("s]")?;
    let duration: f64 = dur_part.parse().ok()?;
    let after_recv = rest.trim_start().strip_prefix("RECV#")?;
    let (digits, tail) = after_recv.split_once(':')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if tail.trim_start().starts_with("isMessageTreeCompleted=true") {
        Some(duration)
    } else {
        None
    }
}

pub fn is_blocked_event(line: &str) -> bool {
    (line.contains("ChatUpdateCoordinator:")
        && line.contains("Reporting a blocked task whose card arrived after its status."))
        || (line.contains("GoalStore:")
            && line.contains(
                "Deferring blocked notification until streaming turn delivers card or finishes.",
            ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NotifyEvent {
    Complete,
    Blocked,
}

fn gemini_log_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|h| {
        h.join("Library")
            .join("Caches")
            .join(GEMINI_BUNDLE_ID)
            .join("Logs")
    })
}

fn find_latest_diagnostic_log(log_dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(log_dir).ok()?;
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let s = name.to_string_lossy();
        if !s.starts_with("diagnostic") || !s.ends_with(".log") {
            continue;
        }
        let path = entry.path();
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        if best.as_ref().is_none_or(|(b_mtime, _)| mtime > *b_mtime) {
            best = Some((mtime, path));
        }
    }
    best.map(|(_, p)| p)
}

fn find_recent_chat_id_from_log(log_path: &Path) -> Option<String> {
    let mut file = File::open(log_path).ok()?;
    let size = file.metadata().ok()?.len();
    let read_bytes = size.min(262_144);
    if size > read_bytes {
        file.seek(SeekFrom::Start(size - read_bytes)).ok()?;
    }
    let mut buf = Vec::with_capacity(read_bytes as usize);
    file.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    extract_chat_id(&text)
}

fn find_terminal_notifier() -> Option<PathBuf> {
    for candidate in [
        "/opt/homebrew/bin/terminal-notifier",
        "/usr/local/bin/terminal-notifier",
    ] {
        let p = PathBuf::from(candidate);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn is_gemini_frontmost() -> bool {
    let output = Command::new("/usr/bin/osascript")
        .args([
            "-e",
            "tell application \"System Events\" to get bundle identifier of first application process whose frontmost is true",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    output
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == GEMINI_BUNDLE_ID)
        .unwrap_or(false)
}

#[cfg(not(target_os = "macos"))]
fn is_gemini_frontmost() -> bool {
    false
}

fn send_banner(
    event: NotifyEvent,
    duration_sec: Option<f64>,
    chat_id: Option<&str>,
    open_blocked_mode: &str,
) {
    #[cfg(target_os = "macos")]
    {
        let (subtitle, message, deep_link) = match event {
            NotifyEvent::Blocked => {
                let link = if open_blocked_mode == "needsattention" || chat_id.is_none() {
                    Some("googlegemini://needsattention?ext_src=app_shortcut".to_owned())
                } else {
                    chat_id.map(|id| format!("googlegemini://conversation/{id}"))
                };
                (
                    "需要你的授权或确认",
                    "Gemini 任务正在等待你的操作，点击打开对应聊天".to_owned(),
                    link,
                )
            }
            NotifyEvent::Complete => {
                let msg = match duration_sec {
                    Some(d) if d >= 0.5 => format!("本轮执行完成（耗时 {d:.1}s），点击查看结果"),
                    _ => "本轮任务执行完成，点击查看结果".to_owned(),
                };
                let link = chat_id.map(|id| format!("googlegemini://conversation/{id}"));
                ("任务已完成", msg, link)
            }
        };

        if let Some(tn) = find_terminal_notifier() {
            let group = match event {
                NotifyEvent::Complete => "sweeper-gemini-notify-complete",
                NotifyEvent::Blocked => "sweeper-gemini-notify-blocked",
            };
            let mut cmd = Command::new(tn);
            cmd.args([
                "-title", "Gemini", "-subtitle", subtitle, "-message", &message, "-group", group,
            ]);
            if let Some(link) = deep_link {
                cmd.args(["-open", &link]);
            } else {
                cmd.args(["-activate", GEMINI_BUNDLE_ID]);
            }
            if cmd
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .is_ok()
            {
                return;
            }
        }

        let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!(
            "display notification \"{}\" with title \"Gemini\" subtitle \"{}\"",
            esc(&message),
            esc(subtitle)
        );
        let _ = Command::new("/usr/bin/osascript")
            .args(["-e", &script])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (event, duration_sec, chat_id, open_blocked_mode);
}

fn log_event(msg: &str, verbose: bool) {
    if verbose {
        println!("[gemini-notify] {msg}");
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

pub fn send_test_notification(cfg: &GeminiNotifyConfig, event: NotifyEvent) {
    if cfg.enable_sound {
        let sound = match event {
            NotifyEvent::Complete => &cfg.sound_complete,
            NotifyEvent::Blocked => &cfg.sound_blocked,
        };
        play_sound_detached(sound, cfg.sound_volume);
    }
    if cfg.enable_banner {
        let chat_id = gemini_log_dir()
            .and_then(|d| find_latest_diagnostic_log(&d))
            .and_then(|p| find_recent_chat_id_from_log(&p));
        let duration = matches!(event, NotifyEvent::Complete).then_some(12.3);
        send_banner(
            event,
            duration,
            chat_id.as_deref(),
            &cfg.open_on_click_blocked,
        );
    }
}

struct NotifierState {
    config_path: PathBuf,
    cfg: GeminiNotifyConfig,
    cfg_mtime: Option<SystemTime>,
    last_chat_id: Option<String>,
    last_chat_ts: Option<Instant>,
    last_fire: HashMap<NotifyEvent, Instant>,
    verbose: bool,
}

impl NotifierState {
    fn new(config_path: PathBuf, verbose: bool) -> Self {
        let cfg = GeminiNotifyConfig::load(&config_path);
        let cfg_mtime = fs::metadata(&config_path).and_then(|m| m.modified()).ok();
        Self {
            config_path,
            cfg,
            cfg_mtime,
            last_chat_id: None,
            last_chat_ts: None,
            last_fire: HashMap::new(),
            verbose,
        }
    }

    fn reload_if_changed(&mut self) {
        let mtime = fs::metadata(&self.config_path)
            .and_then(|m| m.modified())
            .ok();
        if mtime != self.cfg_mtime {
            self.cfg = GeminiNotifyConfig::load(&self.config_path);
            self.cfg_mtime = mtime;
            if self.verbose {
                log_event(
                    &format!("reloaded config: {}", self.config_path.display()),
                    true,
                );
            }
        }
    }

    fn handle_line(&mut self, line: &str) {
        if let Some(chat_id) = extract_chat_id(line) {
            self.last_chat_id = Some(chat_id);
            self.last_chat_ts = Some(Instant::now());
            return;
        }
        if let Some(dur) = parse_stream_complete(line) {
            self.trigger(NotifyEvent::Complete, Some(dur));
        } else if is_blocked_event(line) {
            self.trigger(NotifyEvent::Blocked, None);
        }
    }

    fn trigger(&mut self, event: NotifyEvent, duration_sec: Option<f64>) {
        self.reload_if_changed();
        if !self.cfg.enabled {
            return;
        }
        match event {
            NotifyEvent::Complete if !self.cfg.notify_complete => return,
            NotifyEvent::Blocked if !self.cfg.notify_blocked => return,
            _ => {}
        }
        if in_quiet_hours_now(&self.cfg.quiet_hours) {
            return;
        }

        let now = Instant::now();
        let cooldown = Duration::from_secs(u64::from(self.cfg.cooldown_sec));
        if let Some(last) = self.last_fire.get(&event)
            && now.duration_since(*last) < cooldown
        {
            return;
        }

        // Suppress complete right after blocked (2.5s) to avoid overriding approval prompt.
        if event == NotifyEvent::Complete
            && let Some(last_blocked) = self.last_fire.get(&NotifyEvent::Blocked)
            && now.duration_since(*last_blocked) < Duration::from_millis(2500)
        {
            return;
        }

        if event == NotifyEvent::Complete
            && self.cfg.min_duration_sec > 0
            && let Some(dur) = duration_sec
            && dur < f64::from(self.cfg.min_duration_sec)
        {
            return;
        }

        if self.cfg.mute_when_frontmost && is_gemini_frontmost() {
            return;
        }

        self.last_fire.insert(event, now);

        let chat_id = match (&self.last_chat_id, self.last_chat_ts) {
            (Some(id), Some(ts)) if now.duration_since(ts) < Duration::from_secs(600) => {
                Some(id.clone())
            }
            _ => gemini_log_dir()
                .and_then(|d| find_latest_diagnostic_log(&d))
                .and_then(|p| find_recent_chat_id_from_log(&p)),
        };

        if self.cfg.enable_sound {
            let sound = match event {
                NotifyEvent::Complete => &self.cfg.sound_complete,
                NotifyEvent::Blocked => &self.cfg.sound_blocked,
            };
            play_sound_detached(sound, self.cfg.sound_volume);
        }

        if self.cfg.enable_banner {
            send_banner(
                event,
                duration_sec,
                chat_id.as_deref(),
                &self.cfg.open_on_click_blocked,
            );
        }

        log_event(
            &format!(
                "triggered {event:?} duration={duration_sec:?} chat={chat_id:?}"
            ),
            self.verbose,
        );
    }
}

#[cfg(target_os = "macos")]
pub fn watch_loop(config_path: &Path, verbose: bool) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    // Ignore default SIGTERM/SIGINT so kqueue EVFILT_SIGNAL receives them immediately
    // with zero race window before entering kevent().
    unsafe {
        libc::signal(libc::SIGTERM, libc::SIG_IGN);
        libc::signal(libc::SIGINT, libc::SIG_IGN);
    }

    let Some(log_dir) = gemini_log_dir() else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Gemini log directory path could not be resolved",
        ));
    };

    let kq = unsafe { libc::kqueue() };
    if kq < 0 {
        return Err(io::Error::last_os_error());
    }

    let sig_events = [
        libc::kevent {
            ident: libc::SIGTERM as usize,
            filter: libc::EVFILT_SIGNAL,
            flags: libc::EV_ADD | libc::EV_ENABLE,
            fflags: 0,
            data: 0,
            udata: std::ptr::null_mut(),
        },
        libc::kevent {
            ident: libc::SIGINT as usize,
            filter: libc::EVFILT_SIGNAL,
            flags: libc::EV_ADD | libc::EV_ENABLE,
            fflags: 0,
            data: 0,
            udata: std::ptr::null_mut(),
        },
    ];
    let rc = unsafe {
        libc::kevent(
            kq,
            sig_events.as_ptr(),
            sig_events.len() as libc::c_int,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
        )
    };
    if rc < 0 {
        let err = io::Error::last_os_error();
        unsafe { libc::close(kq) };
        return Err(err);
    }

    let mut state = NotifierState::new(config_path.to_path_buf(), verbose);
    log_event(
        &format!("Sweeper GeminiNotify started (kqueue, PID={})", std::process::id()),
        verbose,
    );

    let mut dir_fd: Option<libc::c_int> = None;
    let mut file_obj: Option<File> = None;
    let mut current_path: Option<PathBuf> = None;
    let mut current_ino: Option<u64> = None;
    let mut partial_buf = String::new();

    let register_vnode = |fd: libc::c_int, fflags: u32| {
        let ev = libc::kevent {
            ident: fd as usize,
            filter: libc::EVFILT_VNODE,
            flags: libc::EV_ADD | libc::EV_CLEAR,
            fflags,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        unsafe { libc::kevent(kq, &ev, 1, std::ptr::null_mut(), 0, std::ptr::null()) };
    };

    let unregister_vnode = |fd: libc::c_int| {
        let ev = libc::kevent {
            ident: fd as usize,
            filter: libc::EVFILT_VNODE,
            flags: libc::EV_DELETE,
            fflags: 0,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        unsafe { libc::kevent(kq, &ev, 1, std::ptr::null_mut(), 0, std::ptr::null()) };
    };

    let close_file = |file_obj: &mut Option<File>,
                      current_path: &mut Option<PathBuf>,
                      current_ino: &mut Option<u64>,
                      partial_buf: &mut String| {
        if let Some(f) = file_obj.take() {
            unregister_vnode(f.as_raw_fd());
        }
        *current_path = None;
        *current_ino = None;
        partial_buf.clear();
    };

    let open_latest = |seek_to_end: bool,
                           state: &mut NotifierState,
                           file_obj: &mut Option<File>,
                           current_path: &mut Option<PathBuf>,
                           current_ino: &mut Option<u64>,
                           partial_buf: &mut String| {
        let Some(latest) = find_latest_diagnostic_log(&log_dir) else {
            return;
        };
        let Ok(meta) = fs::metadata(&latest) else {
            return;
        };
        if current_path.as_ref() == Some(&latest)
            && *current_ino == Some(meta.ino())
            && file_obj.is_some()
        {
            return;
        }
        close_file(file_obj, current_path, current_ino, partial_buf);
        if let Ok(mut f) = File::open(&latest) {
            if seek_to_end {
                if let Some(id) = find_recent_chat_id_from_log(&latest) {
                    state.last_chat_id = Some(id);
                    state.last_chat_ts = Some(Instant::now());
                }
                let _ = f.seek(SeekFrom::End(0));
            }
            register_vnode(
                f.as_raw_fd(),
                libc::NOTE_WRITE
                    | libc::NOTE_EXTEND
                    | libc::NOTE_DELETE
                    | libc::NOTE_RENAME
                    | libc::NOTE_ATTRIB,
            );
            *current_path = Some(latest);
            *current_ino = Some(meta.ino());
            *file_obj = Some(f);
        }
    };

    let ensure_dir_watch = |dir_fd: &mut Option<libc::c_int>| {
        if dir_fd.is_some() || !log_dir.is_dir() {
            return;
        }
        if let Ok(c_dir) = CString::new(log_dir.as_os_str().as_bytes()) {
            let fd = unsafe { libc::open(c_dir.as_ptr(), libc::O_EVTONLY) };
            if fd >= 0 {
                register_vnode(fd, libc::NOTE_WRITE | libc::NOTE_RENAME | libc::NOTE_DELETE);
                *dir_fd = Some(fd);
            }
        }
    };

    ensure_dir_watch(&mut dir_fd);
    open_latest(
        true,
        &mut state,
        &mut file_obj,
        &mut current_path,
        &mut current_ino,
        &mut partial_buf,
    );

    let mut events = [libc::kevent {
        ident: 0,
        filter: 0,
        flags: 0,
        fflags: 0,
        data: 0,
        udata: std::ptr::null_mut(),
    }; 8];
    let timeout = libc::timespec {
        tv_sec: 30,
        tv_nsec: 0,
    };
    let mut read_buf = vec![0u8; 65_536];

    loop {
        if dir_fd.is_none() {
            ensure_dir_watch(&mut dir_fd);
        }
        if file_obj.is_none() {
            open_latest(
                true,
                &mut state,
                &mut file_obj,
                &mut current_path,
                &mut current_ino,
                &mut partial_buf,
            );
        }

        let nev = unsafe {
            libc::kevent(
                kq,
                std::ptr::null(),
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
            std::thread::sleep(Duration::from_secs(1));
            continue;
        }

        let mut stop_now = false;
        let mut dir_changed = false;
        let mut dir_replaced = false;
        let mut file_rotated = false;
        for ev in &events[..nev as usize] {
            if ev.filter == libc::EVFILT_SIGNAL {
                stop_now = true;
                break;
            }
            if dir_fd.is_some_and(|d| ev.ident == d as usize) {
                dir_changed = true;
                if (ev.fflags & (libc::NOTE_DELETE | libc::NOTE_RENAME)) != 0 {
                    dir_replaced = true;
                }
            } else if file_obj
                .as_ref()
                .is_some_and(|f| ev.ident == f.as_raw_fd() as usize)
                && (ev.fflags & (libc::NOTE_DELETE | libc::NOTE_RENAME)) != 0
            {
                file_rotated = true;
            }
        }
        if stop_now {
            log_event("received stop signal, shutting down cleanly", verbose);
            break;
        }
        if dir_replaced
            && let Some(fd) = dir_fd.take()
        {
            unregister_vnode(fd);
            unsafe { libc::close(fd) };
            ensure_dir_watch(&mut dir_fd);
        }

        if let Some(f) = file_obj.as_mut() {
            if let Some(p) = current_path.as_ref()
                && let Ok(meta) = fs::metadata(p)
                && let Ok(pos) = f.stream_position()
                && meta.len() < pos
            {
                let _ = f.seek(SeekFrom::Start(0));
            }
            loop {
                match f.read(&mut read_buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        partial_buf.push_str(&String::from_utf8_lossy(&read_buf[..n]));
                        while let Some(pos) = partial_buf.find('\n') {
                            let line = partial_buf[..pos].to_owned();
                            partial_buf.drain(..=pos);
                            state.handle_line(&line);
                        }
                    }
                    Err(_) => {
                        file_rotated = true;
                        break;
                    }
                }
            }
        }

        if dir_changed || file_rotated {
            let latest = find_latest_diagnostic_log(&log_dir);
            if latest.is_some() && (latest != current_path || file_rotated) {
                open_latest(
                    false,
                    &mut state,
                    &mut file_obj,
                    &mut current_path,
                    &mut current_ino,
                    &mut partial_buf,
                );
                if let Some(f) = file_obj.as_mut() {
                    while let Ok(n) = f.read(&mut read_buf) {
                        if n == 0 {
                            break;
                        }
                        partial_buf.push_str(&String::from_utf8_lossy(&read_buf[..n]));
                        while let Some(pos) = partial_buf.find('\n') {
                            let line = partial_buf[..pos].to_owned();
                            partial_buf.drain(..=pos);
                            state.handle_line(&line);
                        }
                    }
                }
            }
        }
    }

    close_file(&mut file_obj, &mut current_path, &mut current_ino, &mut partial_buf);
    if let Some(fd) = dir_fd {
        unsafe { libc::close(fd) };
    }
    unsafe { libc::close(kq) };
    Ok(())
}

#[cfg(not(target_os = "macos"))]
pub fn watch_loop(_config_path: &Path, _verbose: bool) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "GeminiNotify watcher is only supported on macOS",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gemini_log_events() {
        let chat_line = "INFO GET /bard-client-sync/c_6bc3cf339f684ea7 HTTP/2";
        assert_eq!(
            extract_chat_id(chat_line),
            Some("c_6bc3cf339f684ea7".to_owned())
        );

        let complete_line =
            "2026-12-21 [Stream] [14.75s] RECV#9: isMessageTreeCompleted=true extra";
        assert_eq!(parse_stream_complete(complete_line), Some(14.75));
        assert_eq!(parse_stream_complete("unrelated line"), None);

        let blocked1 =
            "ChatUpdateCoordinator: Reporting a blocked task whose card arrived after its status.";
        let blocked2 =
            "GoalStore: Deferring blocked notification until streaming turn delivers card or finishes.";
        assert!(is_blocked_event(blocked1));
        assert!(is_blocked_event(blocked2));
        assert!(!is_blocked_event("normal log line"));
    }

    #[test]
    fn evaluates_quiet_hours_including_midnight_wrap() {
        assert!(is_valid_quiet_hours(""));
        assert!(is_valid_quiet_hours("23:00-08:00"));
        assert!(!is_valid_quiet_hours("25:00-08:00"));
        assert!(!is_valid_quiet_hours("invalid"));

        assert!(in_quiet_hours_at("23:00-08:00", 23, 30));
        assert!(in_quiet_hours_at("23:00-08:00", 3, 15));
        assert!(!in_quiet_hours_at("23:00-08:00", 12, 0));

        assert!(in_quiet_hours_at("13:00-14:30", 13, 45));
        assert!(!in_quiet_hours_at("13:00-14:30", 15, 0));
    }

    #[test]
    fn config_round_trip_preserves_all_fields() {
        let path = std::env::temp_dir().join(format!(
            "sweeper-gemini-notify-test-{}.conf",
            std::process::id()
        ));
        let cfg = GeminiNotifyConfig {
            enabled: true,
            notify_complete: true,
            notify_blocked: true,
            mute_when_frontmost: true,
            min_duration_sec: 5,
            quiet_hours: "23:00-08:00".to_owned(),
            cooldown_sec: 8,
            enable_sound: true,
            sound_complete: "Glass".to_owned(),
            sound_blocked: "Hero".to_owned(),
            sound_volume: 1.4,
            enable_banner: true,
            open_on_click_blocked: "needsattention".to_owned(),
        };
        cfg.save(&path).unwrap();
        let loaded = GeminiNotifyConfig::load(&path);
        assert_eq!(loaded.enabled, cfg.enabled);
        assert_eq!(loaded.mute_when_frontmost, cfg.mute_when_frontmost);
        assert_eq!(loaded.min_duration_sec, cfg.min_duration_sec);
        assert_eq!(loaded.quiet_hours, cfg.quiet_hours);
        assert_eq!(loaded.sound_complete, "Glass");
        assert_eq!(loaded.sound_blocked, "Hero");
        assert!((loaded.sound_volume - 1.4).abs() < 0.01);
        assert_eq!(loaded.open_on_click_blocked, "needsattention");
        let _ = fs::remove_file(&path);
    }
}
