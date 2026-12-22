#![cfg_attr(test, allow(dead_code))]

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const BACKUP_LABEL: &str = "dev.sweeper.gemini-backup";
pub const NOTIFY_LABEL: &str = "dev.sweeper.gemini-notify";
pub const LOGIN_LABEL: &str = "dev.sweeper.login";

const LEGACY_BACKUP_LABEL: &str = "com.user.disable-gemini-backup";
const LEGACY_NOTIFY_LABEL: &str = "com.user.gemini-notify";

fn launch_agents_dir() -> io::Result<PathBuf> {
    let home = dirs::home_dir()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "home directory not found"))?;
    Ok(home.join("Library").join("LaunchAgents"))
}

pub fn plist_path(label: &str) -> io::Result<PathBuf> {
    Ok(launch_agents_dir()?.join(format!("{label}.plist")))
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(target_os = "macos")]
fn uid() -> u32 {
    unsafe { libc::getuid() }
}

#[cfg(target_os = "macos")]
pub fn is_agent_loaded(label: &str) -> bool {
    let target = format!("gui/{}/{label}", uid());
    Command::new("/bin/launchctl")
        .args(["print", &target])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(not(target_os = "macos"))]
pub fn is_agent_loaded(_label: &str) -> bool {
    false
}

pub fn is_plist_installed(label: &str) -> bool {
    plist_path(label).is_ok_and(|p| p.is_file())
}

#[cfg(target_os = "macos")]
fn bootout_and_remove(label: &str) -> io::Result<()> {
    let path = plist_path(label)?;
    let domain = format!("gui/{}", uid());
    let _ = Command::new("/bin/launchctl")
        .args(["bootout", &domain])
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = Command::new("/bin/launchctl")
        .args(["bootout", &format!("{domain}/{label}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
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
fn write_and_bootstrap(label: &str, xml: &str) -> io::Result<()> {
    let dir = launch_agents_dir()?;
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{label}.plist"));
    fs::write(&path, xml)?;

    let lint = Command::new("/usr/bin/plutil")
        .args(["-lint"])
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if let Ok(status) = lint
        && !status.success()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("plutil validation failed for {label}"),
        ));
    }

    let domain = format!("gui/{}", uid());
    let _ = Command::new("/bin/launchctl")
        .args(["bootout", &domain])
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    let status = Command::new("/bin/launchctl")
        .args(["bootstrap", &domain])
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "launchctl bootstrap failed for {label} (exit {:?})",
            status.code()
        )));
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn write_and_bootstrap(_label: &str, _xml: &str) -> io::Result<()> {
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

fn render_backup_plist(exe: &Path, lock: bool, tasks_dir: &Path, watch_paths: &[PathBuf]) -> String {
    let exe_xml = xml_escape(&exe.to_string_lossy());
    let tasks_xml = xml_escape(&tasks_dir.to_string_lossy());
    let lock_arg = if lock {
        "        <string>--lock</string>\n"
    } else {
        ""
    };
    let mut watch_xml = String::new();
    for path in watch_paths {
        watch_xml.push_str("        <string>");
        watch_xml.push_str(&xml_escape(&path.to_string_lossy()));
        watch_xml.push_str("</string>\n");
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{BACKUP_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe_xml}</string>
        <string>--gemini-backup-run</string>
{lock_arg}        <string>{tasks_xml}</string>
    </array>
    <key>WatchPaths</key>
    <array>
{watch_xml}    </array>
    <key>RunAtLoad</key>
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
    let exe = current_exe_path()?;
    let watch_paths = super::backup::watch_dirs(tasks_dir);
    let xml = render_backup_plist(&exe, lock, tasks_dir, &watch_paths);
    write_and_bootstrap(BACKUP_LABEL, &xml)
}

/// Called from `--gemini-backup-run` so if Gemini creates a new `users/<user_id>`
/// directory at runtime, the LaunchAgent's non-recursive `WatchPaths` automatically
/// expands to watch it too (only re-bootstraps when a watch path is actually missing).
pub fn ensure_backup_watch_paths_current(lock: bool, tasks_dir: &Path) {
    let Ok(path) = plist_path(BACKUP_LABEL) else {
        return;
    };
    let Ok(existing) = fs::read_to_string(&path) else {
        return;
    };
    let watch_paths = super::backup::watch_dirs(tasks_dir);
    let needs_update = watch_paths.iter().any(|p| {
        let needle = format!("<string>{}</string>", xml_escape(&p.to_string_lossy()));
        !existing.contains(&needle)
    });
    if needs_update {
        let _ = sync_backup_agent(true, lock, tasks_dir);
    }
}

pub fn sync_notify_agent(enabled: bool, config_path: &Path) -> io::Result<()> {
    if !enabled {
        bootout_and_remove(LEGACY_NOTIFY_LABEL)?;
        return bootout_and_remove(NOTIFY_LABEL);
    }
    // Migrate legacy standalone GeminiNotify LaunchAgent if present.
    let _ = bootout_and_remove(LEGACY_NOTIFY_LABEL);

    let exe = current_exe_path()?;
    let exe_xml = xml_escape(&exe.to_string_lossy());
    let cfg_xml = xml_escape(&config_path.to_string_lossy());
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{NOTIFY_LABEL}</string>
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
    <integer>5</integer>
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
    <string>/tmp/sweeper-gemini-notify.log</string>
</dict>
</plist>
"#
    );
    write_and_bootstrap(NOTIFY_LABEL, &xml)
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
    fs::write(&path, xml)?;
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
    fn backup_plist_lists_all_multi_user_watch_paths() {
        let plist = render_backup_plist(
            Path::new("/Applications/Sweeper.app/Contents/MacOS/sweeper"),
            false,
            Path::new("/Users/dev/.gemini/tasks"),
            &[
                PathBuf::from("/Users/dev/.gemini/tasks"),
                PathBuf::from("/Users/dev/.gemini/tasks/users"),
                PathBuf::from("/Users/dev/.gemini/tasks/users/user1"),
            ],
        );
        assert!(plist.contains("<string>/Users/dev/.gemini/tasks</string>"));
        assert!(plist.contains("<string>/Users/dev/.gemini/tasks/users</string>"));
        assert!(plist.contains("<string>/Users/dev/.gemini/tasks/users/user1</string>"));
    }
}
