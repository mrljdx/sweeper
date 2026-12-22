//! The location preview, scanner, selection and review queue share the same catalog.
use super::{Candidate, ScanProgress, Source};
use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

mod catalog;
pub mod classifier;
pub use catalog::{CacheLanguage, RULES};

#[derive(Clone, Copy, Debug)]
pub struct Rule {
    pub name: &'static str,
    pub english_name: &'static str,
    pub language: CacheLanguage,
    pub tool: &'static str,
    pub ecosystem: &'static str,
    pub purpose: [&'static str; 2],
    pub safe_command: Option<&'static str>,
    pub split: bool,
    pub inspect_only: bool,
    root: Root,
    suffix: &'static str,
    select: Select,
}

#[derive(Clone, Copy, Debug)]
struct Root {
    // Paths use one of the home, native-cache, XDG-cache, local-app-data or XDG-data bases.
    tool_env: &'static str,
    default: &'static str,
}

#[derive(Clone, Copy, Debug)]
enum Select {
    Whole,
    Folders,
    XcodeFolders,
    Versioned(&'static [&'static str]),
    Domain,
    Hex(usize),
    Files(&'static [&'static str]),
    NamedFiles(&'static [&'static str]),
    VersionsWith(&'static str),
    VersionsWithFiles(&'static [&'static str]),
    NestedFiles(&'static [&'static str]),
    NestedFolders,
}

pub fn rule_for(name: &str) -> Option<&'static Rule> {
    RULES.iter().find(|r| r.name == name)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Presence {
    Present,
    Missing,
    Unavailable,
}

#[derive(Clone, Debug)]
pub struct Location {
    pub rule: &'static Rule,
    pub path: PathBuf,
    pub presence: Presence,
    custom: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DetectedTool {
    pub language: CacheLanguage,
    pub tool: &'static str,
    pub unavailable: bool,
}

type Env<'a> = &'a dyn Fn(&str) -> Option<OsString>;

fn absolute(value: OsString) -> Option<PathBuf> {
    let path = PathBuf::from(value);
    (path.is_absolute() && !path.components().any(|c| c == Component::ParentDir)).then_some(path)
}

fn default_path(home: &Path, spec: &str, env: Env<'_>) -> Option<PathBuf> {
    let (base, relative) = spec.split_once('/')?;
    let user_cache = || {
        if cfg!(windows) {
            env("LOCALAPPDATA")
                .and_then(absolute)
                .unwrap_or_else(|| home.join("AppData/Local"))
        } else {
            env("XDG_CACHE_HOME")
                .and_then(absolute)
                .unwrap_or_else(|| home.join(".cache"))
        }
    };
    let base = match base {
        "home" => home.to_owned(),
        "cache" if cfg!(target_os = "macos") => home.join("Library/Caches"),
        "cache" | "xdg" => user_cache(),
        "data" if cfg!(windows) => user_cache(),
        "data" => env("XDG_DATA_HOME")
            .and_then(absolute)
            .unwrap_or_else(|| home.join(".local/share")),
        _ => return None,
    };
    Some(base.join(relative))
}

fn root_path(home: &Path, root: Root, env: Env<'_>) -> Option<PathBuf> {
    let overrides = root.tool_env.split('|').filter(|key| !key.is_empty());
    for key in overrides {
        if let Some(value) = env(key).filter(|v| !v.is_empty()) {
            // Only the first GOPATH supplies the default module cache.
            return if key == "GOPATH" {
                std::env::split_paths(&value)
                    .next()
                    .and_then(|p| absolute(p.into_os_string()))
                    .map(|p| p.join("pkg/mod"))
            } else {
                absolute(value)
            };
        }
    }
    if root.tool_env == "CCACHE_DIR" && !cfg!(windows) {
        let legacy = home.join(".ccache");
        if fs::symlink_metadata(&legacy).is_ok_and(|m| m.is_dir()) {
            return Some(legacy);
        }
        if let Some(xdg) = env("XDG_CACHE_HOME").and_then(absolute) {
            return Some(xdg.join("ccache"));
        }
    }
    if root.tool_env == "CABAL_DIR" {
        let legacy = home.join(".cabal");
        if legacy.join("config").is_file() {
            return Some(legacy);
        }
    }
    if root.tool_env == "R_PKG_CACHE_DIR"
        && let Some(path) = env("R_USER_CACHE_DIR")
            .or_else(|| env("XDG_CACHE_HOME"))
            .and_then(absolute)
    {
        return Some(path.join("R/pkgcache"));
    }
    default_path(home, root.default, env)
}

fn presence(path: &Path) -> Presence {
    match fs::symlink_metadata(path) {
        Ok(meta)
            if meta.is_dir()
                && path.canonicalize().is_ok_and(|p| p == path)
                && fs::read_dir(path).is_ok() =>
        {
            Presence::Present
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Presence::Missing,
        _ => Presence::Unavailable,
    }
}

pub fn locations() -> Vec<Location> {
    dirs::home_dir()
        .map(|home| locations_in(&home, &|key| std::env::var_os(key)))
        .unwrap_or_default()
}

fn locations_in(home: &Path, env: Env<'_>) -> Vec<Location> {
    let home = home.canonicalize().unwrap_or_else(|_| home.to_owned());
    RULES
        .iter()
        .filter_map(|rule| {
            let base = root_path(&home, rule.root, env)?;
            // A misconfigured custom cache path can be a whole drive or the user's home.
            if home.starts_with(&base) || base.parent().is_none() {
                return None;
            }
            let custom = root_path(&home, rule.root, &|_| None).is_some_and(|p| p != base);
            let path = if rule.suffix.is_empty() {
                base.clone()
            } else {
                base.join(rule.suffix)
            };
            let state = presence(&path);
            if custom && state == Presence::Present && !supported_override(&home, &base, rule) {
                return None;
            }
            Some(Location {
                rule,
                presence: state,
                path,
                custom,
            })
        })
        .collect()
}

// External tool configuration is valid evidence only when the layout agrees. It never
// grants permission to recycle arbitrary folders outside the normal managed locations.
fn supported_override(home: &Path, base: &Path, rule: &Rule) -> bool {
    if base.parent() == Some(home)
        && [
            "Documents",
            "Downloads",
            "Desktop",
            "Pictures",
            "Movies",
            "Music",
            "Library",
            "Applications",
            "Workspace",
            "AppData",
        ]
        .iter()
        .any(|n| {
            base.file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(n))
        })
    {
        return false;
    }
    if base.ancestors().take_while(|&p| p != home).any(|p| {
        [
            ".git",
            ".hg",
            ".svn",
            "Cargo.toml",
            "pyproject.toml",
            "package.json",
            "pom.xml",
            "build.gradle",
            "build.gradle.kts",
            "go.mod",
            "CMakeLists.txt",
            "pubspec.yaml",
        ]
        .iter()
        .any(|n| fs::symlink_metadata(p.join(n)).is_ok())
    }) {
        return false;
    }
    // A canonical regular file/directory check also rejects symlinked evidence.
    let marker = |suffix: &str| {
        let p = base.join(suffix);
        p.canonicalize().is_ok_and(|c| c == p)
            && fs::symlink_metadata(p).is_ok_and(|m| m.is_file() || m.is_dir())
    };
    match rule.tool {
        "Go" if rule.suffix.is_empty() => {
            let p = base.join("README");
            marker("README")
                && fs::metadata(&p).is_ok_and(|m| m.len() <= 4096)
                && fs::read_to_string(p).is_ok_and(|s| {
                    s.starts_with(
                        "This directory holds cached build artifacts from the Go build system.",
                    )
                })
        }
        "Go" => marker("cache/download") && marker("cache/lock"),
        "Gradle" => {
            marker("caches/CACHEDIR.TAG") || (marker("caches/modules-2") && marker("wrapper/dists"))
        }
        "Kotlin/Native" => marker("dependencies/.extracted"),
        "Maven" => marker("wrapper/dists"),
        "Cargo" => marker("registry/CACHEDIR.TAG"),
        "Rustup" => marker("settings.toml") && marker("toolchains"),
        "npm" => {
            marker("_cacache/content-v2/sha512")
                || (marker("_cacache/content-v2") && marker("_cacache/index-v5"))
        }
        "uv" | "ccache" => marker("CACHEDIR.TAG"),
        "pip" => marker("selfcheck") || (marker("http-v2") && marker("wheels")),
        "Clang" => marker("modules.timestamp"),
        "Conan" => marker("global.conf") || marker("profiles/default"),
        "Zig" => marker("h") && marker("o"),
        "pnpm" => marker("store"),
        "pub" => marker("hosted") && (marker("hosted-hashes") || marker("README.md")),
        "Cabal" => marker("packages/hackage.haskell.org"),
        "Poetry" => marker("cache/repositories") && (marker("artifacts") || marker("virtualenvs")),
        "Composer" => marker("files") && marker("repo"),
        "Homebrew" => marker("downloads") && (marker("api") || marker("bootsnap")),
        "Hex" => marker("packages/hexpm"),
        "Coursier" => marker("https/repo1.maven.org") || marker("https/repo.maven.apache.org"),
        "pkgcache" => marker("_metadata"),
        "RubyGems" => marker("rubygems.org%443"),
        "NuGet" => fs::read_dir(base).is_ok_and(|mut e| {
            e.any(|e| {
                e.is_ok_and(|e| {
                    e.file_name().to_str().is_some_and(|n| {
                        n.split_once('$').is_some_and(|(hash, _)| {
                            hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                    })
                })
            })
        }),
        _ => false,
    }
}

fn versioned(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
}

fn version_number(name: &str) -> bool {
    name.contains('.')
        && name
            .split('.')
            .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

fn selected_children(
    parent: &Path,
    child: &fs::DirEntry,
    select: Select,
) -> io::Result<Vec<PathBuf>> {
    let file_type = child.file_type()?;
    let name = child.file_name();
    let Some(name) = name.to_str() else {
        return Ok(Vec::new());
    };
    if name.starts_with('.') || file_type.is_symlink() {
        return Ok(Vec::new());
    }
    let is_dir = file_type.is_dir();
    let matches = match select {
        Select::Whole => false,
        Select::Folders => is_dir,
        Select::XcodeFolders => is_dir && name != "ModuleCache.noindex",
        Select::Domain => {
            is_dir
                && name.contains('.')
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-%_".contains(&b))
        }
        Select::Versioned(prefixes) => is_dir && prefixes.iter().any(|p| versioned(name, p)),
        Select::Hex(n) => is_dir && name.len() == n && name.bytes().all(|c| c.is_ascii_hexdigit()),
        Select::NamedFiles(names) => file_type.is_file() && names.contains(&name),
        Select::Files(suffixes) => {
            file_type.is_file() && suffixes.iter().any(|s| name.ends_with(s))
        }
        Select::VersionsWith(leaf) => {
            if is_dir && version_number(name) {
                let path = parent.join(name).join(leaf);
                return match presence(&path) {
                    Presence::Present => Ok(vec![path]),
                    Presence::Missing => Ok(Vec::new()),
                    Presence::Unavailable => Err(io::Error::other("unreadable cache directory")),
                };
            }
            false
        }
        Select::VersionsWithFiles(suffixes) => {
            if is_dir && version_number(name) {
                let dir = parent.join(name);
                let mut out = Vec::new();
                for entry in fs::read_dir(&dir)? {
                    let entry = entry?;
                    let ft = entry.file_type()?;
                    if ft.is_file() && !ft.is_symlink() {
                        let fname = entry.file_name();
                        if let Some(s) = fname.to_str()
                            && !s.starts_with('.')
                            && suffixes.iter().any(|suf| s.ends_with(suf))
                        {
                            out.push(entry.path());
                        }
                    }
                }
                return Ok(out);
            }
            false
        }
        Select::NestedFiles(suffixes) => {
            if is_dir {
                let dir = child.path();
                let mut out = Vec::new();
                for entry in fs::read_dir(&dir)? {
                    let entry = entry?;
                    let ft = entry.file_type()?;
                    let fname = entry.file_name();
                    if let Some(s) = fname.to_str() {
                        if matches!(s, ".git" | ".hg" | ".svn") {
                            return Err(io::Error::other("vcs directory inside cache"));
                        }
                        if ft.is_file()
                            && !ft.is_symlink()
                            && !s.starts_with('.')
                            && suffixes.iter().any(|suf| s.ends_with(suf))
                        {
                            out.push(entry.path());
                        }
                    }
                }
                return Ok(out);
            }
            false
        }
        Select::NestedFolders => {
            if is_dir {
                let dir = child.path();
                let mut out = Vec::new();
                for entry in fs::read_dir(&dir)? {
                    let entry = entry?;
                    let ft = entry.file_type()?;
                    let fname = entry.file_name();
                    if let Some(s) = fname.to_str() {
                        if matches!(s, ".git" | ".hg" | ".svn") {
                            return Err(io::Error::other("vcs directory inside cache"));
                        }
                        if ft.is_dir() && !ft.is_symlink() && !s.starts_with('.') {
                            out.push(entry.path());
                        }
                    }
                }
                return Ok(out);
            }
            false
        }
    };
    Ok(if matches { vec![child.path()] } else { Vec::new() })
}

fn executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            m.is_file() && m.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        {
            m.is_file()
        }
    })
}

fn command_on_path(cmd: &str, bins: &[PathBuf]) -> bool {
    !cmd.is_empty()
        && bins.iter().any(|p| {
            if cfg!(windows) {
                ["exe", "cmd", "bat"]
                    .iter()
                    .any(|ext| executable(&p.join(cmd).with_extension(ext)))
            } else {
                executable(&p.join(cmd))
            }
        })
}

pub(super) fn candidates(progress: &ScanProgress, tools: &mut Vec<DetectedTool>) -> Vec<Candidate> {
    let bins: Vec<_> = std::env::var_os("PATH")
        .map(|p| {
            std::env::split_paths(&p)
                .filter(|p| p.is_absolute())
                .collect()
        })
        .unwrap_or_default();
    discover(locations(), &bins, progress, tools)
}

fn discover(
    locations: Vec<Location>,
    bins: &[PathBuf],
    progress: &ScanProgress,
    tools: &mut Vec<DetectedTool>,
) -> Vec<Candidate> {
    let mut found = Vec::new();
    let mut inventory = BTreeMap::new();
    let mut checked = HashSet::new();
    for location in locations {
        if progress.cancelled() {
            break;
        }
        let rule = location.rule;
        let key = (rule.language, rule.tool);
        if checked.insert(key) && command_on_path(catalog::command(rule.tool), bins) {
            inventory.entry(key).or_insert(false);
        }
        if location.presence == Presence::Missing {
            continue;
        }
        let incomplete = inventory.entry(key).or_insert(false);
        if location.presence == Presence::Unavailable {
            *incomplete = true;
            progress.skipped();
            continue;
        }
        let source = Source::Global(rule.name, rule.ecosystem, location.custom);
        if matches!(rule.select, Select::Whole) {
            found.push(Candidate {
                path: location.path,
                source,
            });
            continue;
        }
        let entries = match fs::read_dir(&location.path) {
            Ok(entries) => entries,
            Err(_) => {
                *incomplete = true;
                progress.skipped();
                continue;
            }
        };
        for entry in entries.take_while(|_| !progress.cancelled()) {
            match entry.and_then(|e| selected_children(&location.path, &e, rule.select)) {
                Ok(paths) => {
                    for path in paths {
                        found.push(Candidate { path, source });
                    }
                }
                Err(_) => {
                    *incomplete = true;
                    progress.skipped();
                }
            }
        }
    }
    for &(language, name, command) in catalog::RUNTIMES {
        if progress.cancelled() {
            break;
        }
        if command_on_path(command, bins) {
            inventory.entry((language, name)).or_insert(false);
        }
    }
    tools.extend(
        inventory
            .into_iter()
            .map(|((language, tool), unavailable)| DetectedTool {
                language,
                tool,
                unavailable,
            }),
    );
    found
}

#[cfg(test)]
mod tests;
