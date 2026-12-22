use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

pub const DEFAULT_COMPLETE_SOUND: &str = "Tink";
pub const DEFAULT_BLOCKED_SOUND: &str = "Pop";

const FALLBACK_SOUNDS: &[&str] = &[
    "Basso",
    "Blow",
    "Bottle",
    "Frog",
    "Funk",
    "Glass",
    "Hero",
    "Morse",
    "Ping",
    "Pop",
    "Purr",
    "Sosumi",
    "Submarine",
    "Tink",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemSound {
    pub name: String,
    pub path: PathBuf,
}

pub fn list_system_sounds() -> Vec<SystemSound> {
    let dir = Path::new("/System/Library/Sounds");
    let mut sounds = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("aiff")
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            {
                sounds.push(SystemSound {
                    name: stem.to_owned(),
                    path,
                });
            }
        }
    }
    if sounds.is_empty() {
        for name in FALLBACK_SOUNDS {
            sounds.push(SystemSound {
                name: (*name).to_owned(),
                path: dir.join(format!("{name}.aiff")),
            });
        }
    }
    sounds.sort_by(|a, b| a.name.cmp(&b.name));
    sounds
}

pub fn resolve_sound_path(sound_name_or_path: &str) -> PathBuf {
    let trimmed = sound_name_or_path.trim();
    if trimmed.contains('/') {
        return PathBuf::from(trimmed);
    }
    let clean = trimmed.strip_suffix(".aiff").unwrap_or(trimmed);
    Path::new("/System/Library/Sounds").join(format!("{clean}.aiff"))
}

pub fn normalize_sound_name(sound_name_or_path: &str, fallback: &str) -> String {
    let trimmed = sound_name_or_path.trim();
    if trimmed.is_empty() {
        return fallback.to_owned();
    }
    Path::new(trimmed)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .to_owned()
}

static PREVIEW_CHILD: Mutex<Option<Child>> = Mutex::new(None);

pub fn preview_sound(sound_name_or_path: &str, volume: f32) {
    #[cfg(target_os = "macos")]
    {
        let path = resolve_sound_path(sound_name_or_path);
        if !path.is_file() {
            return;
        }
        let vol = volume.clamp(0.05, 2.0);
        if let Ok(mut guard) = PREVIEW_CHILD.lock() {
            if let Some(mut prev) = guard.take() {
                let _ = prev.kill();
                let _ = prev.wait();
            }
            if let Ok(child) = Command::new("/usr/bin/afplay")
                .arg("-v")
                .arg(format!("{vol:.2}"))
                .arg(&path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                *guard = Some(child);
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (sound_name_or_path, volume);
}

pub fn play_sound_detached(sound_name_or_path: &str, volume: f32) {
    #[cfg(target_os = "macos")]
    {
        let path = resolve_sound_path(sound_name_or_path);
        if !path.is_file() {
            return;
        }
        let vol = volume.clamp(0.05, 2.0);
        let _ = Command::new("/usr/bin/afplay")
            .arg("-v")
            .arg(format!("{vol:.2}"))
            .arg(&path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (sound_name_or_path, volume);
}
