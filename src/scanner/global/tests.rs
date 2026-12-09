use super::*;
use std::collections::HashSet;

#[test]
fn preview_and_discovery_share_the_same_roots_but_only_independent_children_are_candidates() {
    use std::time::{SystemTime, UNIX_EPOCH};
    let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
        "sweeper-dev-scope-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(root.clone());
    let modules = root.join(".gradle/caches/modules-2/files-2.1");
    for name in ["org.example", "net.example", ".private"] {
        fs::create_dir_all(modules.join(name)).unwrap();
        fs::write(modules.join(name).join("artifact"), b"one").unwrap();
    }
    fs::write(modules.join("lock"), b"x").unwrap();
    let wrapper = root.join(".gradle/wrapper/dists");
    fs::create_dir_all(wrapper.join("gradle-9.0-bin")).unwrap();
    let npm = root.join(".npm/_cacache");
    fs::create_dir_all(npm.join("index-v5")).unwrap();
    fs::create_dir_all(npm.join("content-v2")).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&npm, modules.join("link")).unwrap();
        fs::create_dir_all(root.join(".cargo/registry")).unwrap();
        std::os::unix::fs::symlink(&npm, root.join(".cargo/registry/src")).unwrap();
    }
    let locations = locations_in(&root, &|_| None);
    assert!(
        locations
            .iter()
            .any(|l| l.path == modules && l.presence == Presence::Present)
    );
    assert!(
        locations
            .iter()
            .any(|l| l.path == root.join(".rustup/downloads") && l.presence == Presence::Missing)
    );
    #[cfg(unix)]
    assert!(
        locations
            .iter()
            .any(|l| l.path == root.join(".cargo/registry/src")
                && l.presence == Presence::Unavailable)
    );
    let actual: HashSet<_> = discover(locations, &[], &ScanProgress::default(), &mut Vec::new())
        .into_iter()
        .map(|c| c.path)
        .collect();
    assert_eq!(
        actual,
        [
            modules.join("org.example"),
            modules.join("net.example"),
            wrapper.join("gradle-9.0-bin"),
            npm
        ]
        .into()
    );
}

struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static ID: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "sweeper-dev-test-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn file(&self, name: &str) -> PathBuf {
        let p = self.0.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, b"development cache fixture").unwrap();
        p
    }
    fn scan(&self, env: Env<'_>, bins: &[PathBuf]) -> crate::model::ScanSnapshot {
        super::super::scan_one(
            crate::model::ScanCategory::Global,
            None,
            Default::default(),
            |_, progress, snapshot| {
                discover(
                    locations_in(&self.0, env),
                    bins,
                    progress,
                    &mut snapshot.detected_dev_tools,
                )
            },
        )
        .unwrap()
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn configured_roots_require_tool_evidence_and_are_read_only() {
    let home = Home::new();
    let archive = home.file("relocated/_cacache/content-v2/sha512/00/item");
    home.file(".npm/_cacache/content-v2/sha512/00/old-default");
    home.file("Documents/ab/private-record");
    home.file("project/pyproject.toml");
    home.file("project/http-v2/a/private-record");
    home.file("project/wheels/placeholder");
    home.file("accidental-cache/ab/private-record");
    for go in ["Documents", "accidental-cache", "."] {
        let snapshot = home.scan(
            &|key| match key {
                "GOCACHE" => Some(home.0.join(go).into_os_string()),
                "PIP_CACHE_DIR" => Some(home.0.join("project").into_os_string()),
                "npm_config_cache" => Some(home.0.join("relocated").into_os_string()),
                _ => None,
            },
            &[],
        );
        assert_eq!(snapshot.global_caches.len(), 1);
        let entry = &snapshot.global_caches[0];
        assert!(archive.starts_with(&entry.path));
        assert!(entry.inspect_only() && entry.custom_location);
        assert!(
            snapshot
                .entries_in(crate::model::ScanCategory::Global)
                .next()
                .is_none()
        );
    }
}

#[test]
fn shared_stores_are_measured_while_working_environments_and_private_files_stay_out() {
    let home = Home::new();
    let uv_root = default_path(
        &home.0,
        catalog::RULES
            .iter()
            .find(|r| r.tool == "uv")
            .unwrap()
            .root
            .default,
        &|_| None,
    )
    .unwrap();
    let pub_root = default_path(
        &home.0,
        catalog::RULES
            .iter()
            .find(|r| r.tool == "pub")
            .unwrap()
            .root
            .default,
        &|_| None,
    )
    .unwrap();
    let write_at = |base: &Path, rel: &str| {
        let p = base.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b"test").unwrap()
    };
    for name in [
        "archive-v0/hash/data",
        "simple-v15/index",
        "environments-v2/private/app",
        "tmp/script.py",
        "sdists-version/file",
    ] {
        write_at(&uv_root, name);
    }
    for name in [
        "hosted/pub.dev/lib-1.0.0/lib/code.dart",
        "global_packages/active/package.dart",
        "git/workingtree/edited.dart",
    ] {
        write_at(&pub_root, name);
    }
    home.file(".m2/repository/com/local-only/1/hand-built.jar");
    home.file("go/src/unique/module.go");
    home.file("go/pkg/mod/cache/download/github.com/example/@v/v1.0.zip");
    home.file(".cargo/bin/my-tool");
    home.file(".nuget/packages/installed/lib.dll");
    home.file(".conan2/profiles/default");
    let snapshot = home.scan(&|_| None, &[]);
    let seen: HashSet<_> = snapshot
        .global_caches
        .iter()
        .map(|e| e.path.clone())
        .collect();
    assert_eq!(
        seen,
        [
            uv_root.join("archive-v0"),
            uv_root.join("simple-v15"),
            pub_root.join("hosted/pub.dev"),
            home.0.join(".m2/repository/com"),
            home.0.join("go/pkg/mod/cache/download/github.com"),
        ]
        .into()
    );
    assert_eq!(
        snapshot
            .entries_in(crate::model::ScanCategory::Global)
            .count(),
        1
    );
    assert!(
        !snapshot
            .global_caches
            .iter()
            .find(|e| e.ecosystem == "Go")
            .unwrap()
            .inspect_only()
    );
}

#[test]
fn empty_or_unreadable_caches_and_an_installed_runtime_survive_only_the_relevant_refresh() {
    use crate::model::{ScanCategory, ScanSnapshot};
    let home = Home::new();
    fs::create_dir_all(home.0.join(".rustup/downloads")).unwrap();
    home.file(".cargo/registry/cache/example/.git/config");
    let cmd = home.file(if cfg!(windows) { "bin/R.exe" } else { "bin/R" });
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&cmd, fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = cmd;
    let fresh = home.scan(&|_| None, &[home.0.join("bin")]);
    assert!(fresh.global_caches.is_empty());
    assert!(
        fresh
            .detected_dev_tools
            .iter()
            .any(|t| t.tool == "Rustup" && !t.unavailable)
    );
    assert!(
        fresh
            .detected_dev_tools
            .iter()
            .any(|t| t.tool == "Cargo" && t.unavailable)
    );
    assert!(
        fresh
            .detected_dev_tools
            .iter()
            .any(|t| t.language == CacheLanguage::R && t.tool == "R")
    );
    assert!(!fresh.detected_dev_tools.iter().any(|t| t.tool == "Maven"));
    let mut combined = ScanSnapshot::default();
    combined.replace_category(ScanCategory::Global, fresh.clone());
    combined.replace_category(ScanCategory::Ai, ScanSnapshot::default());
    assert_eq!(combined.detected_dev_tools, fresh.detected_dev_tools);
    combined.replace_category(ScanCategory::Global, ScanSnapshot::default());
    assert!(combined.detected_dev_tools.is_empty());
}
