use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Fast static reference index extracted from all registered workspace roots
/// before evaluating global toolchain caches.
#[derive(Debug, Default, Clone)]
pub struct WorkspaceReferenceIndex {
    /// Exact Gradle wrapper dist names referenced, e.g. `gradle-9.8.0-bin`, `gradle-9.6.0-all`.
    pub referenced_gradle_dists: HashSet<String>,
    /// Gradle version strings referenced, e.g. `9.8.0`, `9.6.0`.
    pub referenced_gradle_versions: HashSet<String>,
    /// Maven/Gradle group prefixes referenced in build scripts or `libs.versions.toml` / `pom.xml`.
    pub referenced_maven_groups: HashSet<String>,
    /// Exact `(crate_name, version)` pairs locked in `Cargo.lock`.
    pub referenced_cargo_crates: HashSet<(String, String)>,
    /// Fallback crate names referenced in `Cargo.toml` when no `Cargo.lock` is present.
    pub referenced_cargo_names: HashSet<String>,
    /// Rust toolchain channels referenced in `rust-toolchain` / `rust-toolchain.toml`.
    pub referenced_rust_channels: HashSet<String>,
    /// Exact `(package, version)` pairs locked in `pubspec.lock`.
    pub referenced_pub_packages: HashSet<(String, String)>,
    /// Canonical paths to existing `.xcodeproj` / `.xcworkspace` bundles.
    pub existing_xcode_projects: HashSet<PathBuf>,
    /// Whether an active `GradleDaemon` process was detected during this scan.
    pub gradle_daemon_active: bool,
}

impl WorkspaceReferenceIndex {
    pub fn build(roots: &[PathBuf], cancelled: &AtomicBool) -> Self {
        let mut index = Self::default();
        let mut visited_roots = HashSet::new();
        for root in roots {
            if cancelled.load(Ordering::Relaxed) {
                break;
            }
            let canon = root.canonicalize().unwrap_or_else(|_| root.clone());
            if !canon.is_dir() || !visited_roots.insert(canon.clone()) {
                continue;
            }
            walk_workspace(&canon, 0, cancelled, &mut index);
        }
        #[cfg(not(test))]
        {
            if !cancelled.load(Ordering::Relaxed) {
                index.gradle_daemon_active = detect_gradle_daemon_active();
            }
        }
        index
    }

    /// Checks whether a Gradle `files-2.1/<group>` directory matches any referenced Maven group.
    pub fn matches_maven_group(&self, group_dir_name: &str) -> bool {
        if self.referenced_maven_groups.contains(group_dir_name) {
            return true;
        }
        // Also match parent/child prefix relationships (e.g. `com.android.tools.build` vs `com.android.tools`)
        self.referenced_maven_groups.iter().any(|g| {
            group_dir_name.starts_with(g.as_str())
                && group_dir_name
                    .as_bytes()
                    .get(g.len())
                    .is_none_or(|&b| b == b'.')
                || g.starts_with(group_dir_name)
                    && g.as_bytes()
                        .get(group_dir_name.len())
                        .is_none_or(|&b| b == b'.')
        })
    }

    /// Checks whether a Cargo crate archive/source entry (e.g. `serde-1.0.219.crate` or `serde-1.0.219`)
    /// is referenced by any workspace `Cargo.lock` or `Cargo.toml`.
    pub fn matches_cargo_crate(&self, entry_name: &str) -> bool {
        let stem = entry_name.strip_suffix(".crate").unwrap_or(entry_name);
        if let Some((name, ver)) = split_crate_name_version(stem) {
            if self
                .referenced_cargo_crates
                .contains(&(name.to_owned(), ver.to_owned()))
            {
                return true;
            }
            if self.referenced_cargo_names.contains(name) {
                return true;
            }
        }
        false
    }
}

/// Splits `foo-bar-1.2.3-alpha.1` into `("foo-bar", "1.2.3-alpha.1")`.
pub fn split_crate_name_version(stem: &str) -> Option<(&str, &str)> {
    let bytes = stem.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'-'
            && let Some(&next) = bytes.get(idx + 1)
            && next.is_ascii_digit()
        {
            let name = &stem[..idx];
            let ver = &stem[idx + 1..];
            if !name.is_empty() && ver.contains('.') {
                return Some((name, ver));
            }
        }
    }
    None
}

const MAX_WALK_DEPTH: usize = 6;

fn walk_workspace(
    dir: &Path,
    depth: usize,
    cancelled: &AtomicBool,
    index: &mut WorkspaceReferenceIndex,
) {
    if depth > MAX_WALK_DEPTH || cancelled.load(Ordering::Relaxed) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if cancelled.load(Ordering::Relaxed) {
            break;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let path = entry.path();
        if ft.is_dir() {
            if name_str.ends_with(".xcodeproj") || name_str.ends_with(".xcworkspace") {
                if let Ok(canon) = path.canonicalize() {
                    index.existing_xcode_projects.insert(canon);
                } else {
                    index.existing_xcode_projects.insert(path);
                }
                continue;
            }
            if should_skip_dir(name_str) {
                continue;
            }
            walk_workspace(&path, depth + 1, cancelled, index);
        } else if ft.is_file() {
            parse_manifest_file(name_str, &path, index);
        }
    }
}

fn should_skip_dir(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "node_modules"
                | "target"
                | "build"
                | "dist"
                | "out"
                | "Pods"
                | "DerivedData"
                | "Library"
                | "venv"
                | "__pycache__"
                | "vendor"
                | "bin"
                | "obj"
        )
        || name.ends_with(".app")
        || name.ends_with(".framework")
        || name.ends_with(".xcarchive")
}

fn read_bounded(path: &Path, max_bytes: u64) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    fs::read_to_string(path).ok()
}

fn parse_manifest_file(name: &str, path: &Path, index: &mut WorkspaceReferenceIndex) {
    match name {
        "gradle-wrapper.properties" => {
            if let Some(text) = read_bounded(path, 32 * 1024) {
                parse_gradle_wrapper(&text, index);
            }
        }
        "libs.versions.toml" => {
            if let Some(text) = read_bounded(path, 256 * 1024) {
                parse_gradle_toml_or_script(&text, index);
            }
        }
        "build.gradle" | "build.gradle.kts" | "settings.gradle" | "settings.gradle.kts" => {
            if let Some(text) = read_bounded(path, 256 * 1024) {
                parse_gradle_toml_or_script(&text, index);
            }
        }
        "Cargo.lock" => {
            if let Some(text) = read_bounded(path, 2 * 1024 * 1024) {
                parse_cargo_lock(&text, index);
            }
        }
        "Cargo.toml" => {
            if let Some(text) = read_bounded(path, 128 * 1024) {
                parse_cargo_toml(&text, index);
            }
        }
        "rust-toolchain" | "rust-toolchain.toml" => {
            if let Some(text) = read_bounded(path, 8 * 1024) {
                parse_rust_toolchain(&text, index);
            }
        }
        "pom.xml" => {
            if let Some(text) = read_bounded(path, 256 * 1024) {
                parse_pom_xml(&text, index);
            }
        }
        "pubspec.lock" => {
            if let Some(text) = read_bounded(path, 512 * 1024) {
                parse_pubspec_lock(&text, index);
            }
        }
        _ => {}
    }
}

pub fn extract_gradle_dist_and_version(url_or_name: &str) -> Option<(String, String)> {
    let idx = url_or_name.rfind("gradle-")?;
    let tail = &url_or_name[idx..];
    let dist = tail
        .strip_suffix(".zip")
        .or_else(|| tail.split(".zip").next())
        .unwrap_or(tail)
        .trim();
    let rest = dist.strip_prefix("gradle-")?;
    let ver = rest
        .strip_suffix("-bin")
        .or_else(|| rest.strip_suffix("-all"))
        .unwrap_or(rest);
    if !ver.is_empty() && ver.as_bytes()[0].is_ascii_digit() {
        Some((dist.to_owned(), ver.to_owned()))
    } else {
        None
    }
}

fn parse_gradle_wrapper(text: &str, index: &mut WorkspaceReferenceIndex) {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=')
            && k.trim() == "distributionUrl"
            && let Some((dist, ver)) = extract_gradle_dist_and_version(v.trim())
        {
            index.referenced_gradle_dists.insert(dist);
            index.referenced_gradle_versions.insert(ver);
        }
    }
}

fn parse_gradle_toml_or_script(text: &str, index: &mut WorkspaceReferenceIndex) {
    // Extract quoted strings containing Maven coordinates (`group:artifact...`),
    // `group = "..."` declarations, or plugin IDs (`id("com.android.application")`).
    for quote in ['"', '\''] {
        let mut parts = text.split(quote);
        let _ = parts.next();
        while let Some(token) = parts.next() {
            let candidate = token.trim();
            if candidate.len() >= 4 && candidate.len() <= 160 && !candidate.contains(' ') {
                if let Some((group, _rest)) = candidate.split_once(':') {
                    if looks_like_maven_group(group) {
                        index.referenced_maven_groups.insert(group.to_owned());
                    }
                } else if looks_like_maven_group(candidate) {
                    index.referenced_maven_groups.insert(candidate.to_owned());
                    // Common Gradle plugin ID -> Maven group mappings
                    if candidate.starts_with("com.android.") {
                        index
                            .referenced_maven_groups
                            .insert("com.android.tools.build".to_owned());
                        index
                            .referenced_maven_groups
                            .insert("com.android.tools".to_owned());
                    } else if candidate.starts_with("org.jetbrains.kotlin") {
                        index
                            .referenced_maven_groups
                            .insert("org.jetbrains.kotlin".to_owned());
                    }
                }
            }
            // Skip text outside quotes
            let _ = parts.next();
        }
    }
}

fn looks_like_maven_group(s: &str) -> bool {
    if !s.contains('.') || s.starts_with('.') || s.ends_with('.') || s.contains('/') {
        return false;
    }
    let first = s.split('.').next().unwrap_or("");
    matches!(
        first,
        "com" | "org" | "net" | "io" | "dev" | "me" | "app" | "androidx" | "javax" | "jakarta" | "kotlin" | "kotlinx" | "co" | "de" | "uk" | "cn" | "jp"
    ) && s
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn parse_cargo_lock(text: &str, index: &mut WorkspaceReferenceIndex) {
    let mut in_pkg = false;
    let mut name: Option<String> = None;
    let mut version: Option<String> = None;

    for raw in text.lines() {
        let line = raw.trim();
        if line == "[[package]]" {
            if let (Some(n), Some(v)) = (name.take(), version.take()) {
                index.referenced_cargo_crates.insert((n, v));
            }
            in_pkg = true;
            continue;
        }
        if line.starts_with('[') {
            if let (Some(n), Some(v)) = (name.take(), version.take()) {
                index.referenced_cargo_crates.insert((n, v));
            }
            in_pkg = false;
            continue;
        }
        if !in_pkg {
            continue;
        }
        if let Some(rest) = line.strip_prefix("name = ") {
            name = unquote_toml_str(rest);
        } else if let Some(rest) = line.strip_prefix("version = ") {
            version = unquote_toml_str(rest);
        }
    }
    if let (Some(n), Some(v)) = (name, version) {
        index.referenced_cargo_crates.insert((n, v));
    }
}

fn parse_cargo_toml(text: &str, index: &mut WorkspaceReferenceIndex) {
    let mut in_deps = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let section = &line[1..line.len() - 1];
            in_deps = section == "dependencies"
                || section == "dev-dependencies"
                || section == "build-dependencies"
                || section == "workspace.dependencies"
                || section.ends_with(".dependencies");
            continue;
        }
        if in_deps
            && let Some((k, _)) = line.split_once('=')
        {
            let crate_name = k.trim().trim_matches('"').trim_matches('\'');
            if !crate_name.is_empty()
                && crate_name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                index.referenced_cargo_names.insert(crate_name.to_owned());
            }
        }
    }
}

fn parse_rust_toolchain(text: &str, index: &mut WorkspaceReferenceIndex) {
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("channel")
            && let Some((_, val)) = rest.split_once('=')
            && let Some(ch) = unquote_toml_str(val.trim())
        {
            index.referenced_rust_channels.insert(ch);
            return;
        }
        if !line.contains('=') {
            index.referenced_rust_channels.insert(line.to_owned());
            return;
        }
    }
}

fn parse_pom_xml(text: &str, index: &mut WorkspaceReferenceIndex) {
    let mut rest = text;
    while let Some(start) = rest.find("<groupId>") {
        let after = &rest[start + "<groupId>".len()..];
        let Some(end) = after.find("</groupId>") else {
            break;
        };
        let group = after[..end].trim();
        if looks_like_maven_group(group) {
            index.referenced_maven_groups.insert(group.to_owned());
        }
        rest = &after[end + "</groupId>".len()..];
    }
}

fn parse_pubspec_lock(text: &str, index: &mut WorkspaceReferenceIndex) {
    let mut in_packages = false;
    let mut current_pkg: Option<String> = None;
    for raw in text.lines() {
        if raw.starts_with("packages:") {
            in_packages = true;
            continue;
        }
        if !in_packages {
            continue;
        }
        if !raw.starts_with(' ') && !raw.trim().is_empty() {
            in_packages = false;
            continue;
        }
        let indent = raw.bytes().take_while(|&b| b == b' ').count();
        let trimmed = raw.trim();
        if indent == 2 && trimmed.ends_with(':') {
            current_pkg = Some(trimmed.trim_end_matches(':').to_owned());
        } else if indent >= 4
            && let Some(ver_raw) = trimmed.strip_prefix("version:")
            && let Some(pkg) = current_pkg.as_ref()
        {
            let ver = ver_raw.trim().trim_matches('"').trim_matches('\'');
            if !ver.is_empty() {
                index
                    .referenced_pub_packages
                    .insert((pkg.clone(), ver.to_owned()));
            }
        }
    }
}

fn unquote_toml_str(s: &str) -> Option<String> {
    let trimmed = s.trim();
    if let Some(inner) = trimmed.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
        Some(inner.to_owned())
    } else {
        trimmed
            .strip_prefix('\'')
            .and_then(|t| t.strip_suffix('\''))
            .map(ToOwned::to_owned)
    }
}

#[cfg(all(unix, not(test)))]
fn detect_gradle_daemon_active() -> bool {
    use std::process::{Command, Stdio};
    Command::new("/usr/bin/pgrep")
        .args(["-f", "GradleDaemon"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(all(not(unix), not(test)))]
fn detect_gradle_daemon_active() -> bool {
    false
}
