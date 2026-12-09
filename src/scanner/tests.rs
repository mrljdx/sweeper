use super::*;
use std::fs::File;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static SERIAL: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "sweeper-fixture-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn file(&self, rel: &str, cold: bool) -> PathBuf {
        let path = self.0.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"fixture data").unwrap();
        if cold {
            File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(SystemTime::now() - Duration::from_secs(86_400 * 2))
                .unwrap();
        }
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn selected_project_is_scanned_and_unrelated_source_folders_survive() {
    let f = Fixture::new();
    f.file("Cargo.toml", false);
    f.file("target/release/binary", false);
    f.file("src/build/source.rs", false);
    f.file("examples/target/source.rs", false);
    f.file("client/package.json", false);
    f.file("client/node_modules/mod/a", false);
    f.file("client/dist/authored.js", false);
    f.file("fixtures/worktree/Cargo.toml", false);
    f.file("fixtures/worktree/target/.git", false);
    let snap = scan_all(&f.0, ScanOptions::default(), Arc::default()).unwrap();
    let paths: HashSet<_> = snap
        .projects
        .iter()
        .flat_map(|p| p.artifacts.iter().map(|a| a.path.clone()))
        .collect();
    assert_eq!(
        paths,
        HashSet::from([f.0.join("target"), f.0.join("client/node_modules")])
    );
    assert!(snap.total_files_scanned >= 2);
    assert!(snap.ai_temps.is_empty() && snap.global_caches.is_empty());
}

#[test]
fn only_stale_scoped_agent_outputs_survive_the_scan() {
    let f = Fixture::new();
    let stale = f.file("codex-probe-render.py", true);
    let nested = f.file("gemini-tmp-82/check.py", true);
    f.file("gemini-tmp-82/auth.json", true);
    let claude = f.file("claude-501/-project/tasks/abc.output", true);
    for rel in [
        "codex-probe-live.py",
        "misc-codex-test.py",
        "save.bak",
        "queue.tmp",
        "codex-arg0af/apply_patch",
        "claude-501/-project/tasks/archived.jsonl",
        "codex-daemon-501/server.js",
        "codex-qa-project/Cargo.toml",
        "codex-qa-project/source.py",
    ] {
        f.file(rel, rel != "codex-probe-live.py");
    }
    let progress = ScanProgress::default();
    let mut paths: HashSet<_> = agents::system_temps(&f.0, &progress)
        .into_iter()
        .filter(|c| days_since(fs::metadata(&c.path).unwrap().modified().unwrap()) >= 1)
        .map(|c| c.path)
        .collect();
    assert!(paths.remove(&stale) && paths.remove(&claude));
    assert!(
        !paths.contains(&nested),
        "mixed credential folder must stay intact"
    );
    assert!(paths.is_empty());
    // Generic unmarked files in an arbitrary workspace never qualify.
    assert_eq!(projects::discover(&f.0, &progress).1.len(), 0);
}

#[test]
fn custom_task_folder_only_offers_direct_owned_stale_outputs() {
    let f = Fixture::new();
    let expected = f.file("scratch/verify-layout.py", true);
    f.file("scratch/live.log", false);
    f.file("scratch/patch.diff", true);
    f.file("scratch/deep/output.log", true);
    let scratch = f.0.join("scratch");
    let source = Source::Ai(AiToolKind::OtherAi, "指定任务目录");
    assert_eq!(validate_scratch_dir(&scratch).unwrap(), scratch);
    let result = agents::direct_outputs(&scratch, source, &ScanProgress::default());
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].path, expected);
    f.file("scratch/.git/config", true);
    assert!(validate_scratch_dir(&scratch).is_err());
    assert!(validate_scratch_dir(&scratch.join("deep")).is_err());
    assert_eq!(
        validate_scratch_dir(&std::env::temp_dir()).unwrap(),
        std::env::temp_dir().canonicalize().unwrap()
    );
}

#[test]
#[cfg(unix)]
fn symlinks_do_not_expand_a_scan_scope() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let other = Fixture::new();
    f.file("Cargo.toml", false);
    other.file("codex-tmp-probe.py", true);
    symlink(&other.0, f.0.join("target")).unwrap();
    symlink(
        other.0.join("codex-tmp-probe.py"),
        f.0.join("codex-tmp-alias.py"),
    )
    .unwrap();
    assert!(validate_scratch_dir(&f.0.join("target")).is_err());
    assert!(agents::system_temps(&f.0, &ScanProgress::default()).is_empty());
    assert!(
        scan_all(&f.0, ScanOptions::default(), Arc::default())
            .unwrap()
            .projects
            .is_empty()
    );
}

#[test]
fn cancelled_and_unreadable_roots_do_not_report_a_successful_empty_scan() {
    let progress = Arc::new(ScanProgress::default());
    progress.cancelled.store(true, Ordering::Relaxed);
    let f = Fixture::new();
    assert!(scan_all(&f.0, ScanOptions::default(), progress).is_err());
    assert!(scan_all(&f.0.join("missing"), ScanOptions::default(), Arc::default()).is_err());
    assert!(
        scan_all(
            &f.file("regular-file", false),
            ScanOptions::default(),
            Arc::default()
        )
        .is_err()
    );
}

#[test]
fn agent_home_rules_preserve_conversations_and_runtime_helpers() {
    let f = Fixture::new();
    let expected: HashSet<_> = [
        ".codex/tmp/test/check.js",
        ".gemini/tmp/proj/tool-outputs/old.txt",
        ".gemini/tmp/proj/tool-outputs/session-15/shell.txt",
        ".claude/debug/test.log",
    ]
    .iter()
    .map(|p| f.file(p, true))
    .collect();
    for protected in [
        ".codex/tmp/arg0-macos/example.log",
        ".codex/worktrees/a/verify.py",
        ".codex/sessions/session.jsonl",
        ".gemini/tmp/proj/chats/session.json",
        ".gemini/tmp/proj/shell_history",
        ".gemini/antigravity/brain/plan.md",
        ".claude/file-history/backup.txt",
    ] {
        f.file(protected, true);
    }
    let actual: HashSet<_> = agents::home_temps(
        &f.0,
        &f.0.join(".codex"),
        &f.0.join(".claude"),
        &ScanProgress::default(),
    )
    .into_iter()
    .map(|c| c.path)
    .collect();
    assert_eq!(expected, actual);
}

#[test]
fn kotlin_groovy_build_keeps_its_project_classification() {
    let f = Fixture::new();
    fs::write(
        f.0.join("build.gradle"),
        "plugins { id 'org.jetbrains.kotlin.jvm' }",
    )
    .unwrap();
    f.file("build/classes/output.class", false);
    let snap = scan_all(&f.0, ScanOptions::default(), Arc::default()).unwrap();
    assert_eq!(snap.projects.len(), 1);
    assert_eq!(snap.projects[0].lang, crate::model::ProjectLang::KotlinKmp);
}

#[test]
fn an_explicit_worktree_root_can_scan_build_outputs() {
    let f = Fixture::new();
    let repo = f.0.join(".codex/worktrees/123/repo");
    f.file(".codex/worktrees/123/repo/Cargo.toml", false);
    f.file(".codex/worktrees/123/repo/.git", false);
    f.file(".codex/worktrees/123/repo/target/a", false);
    let snap = scan_all(&repo, ScanOptions::default(), Arc::default()).unwrap();
    assert_eq!(snap.projects[0].artifacts[0].path, repo.join("target"));
    assert!(
        scan_all(&f.0, ScanOptions::default(), Arc::default())
            .unwrap()
            .projects
            .is_empty()
    );
}

#[test]
fn ai_scan_reads_only_agent_candidates_with_or_without_workspace() {
    let f = Fixture::new();
    f.file("workspace/Cargo.toml", false);
    f.file("workspace/target/codex-tmp-build/should-stay.py", true);
    f.file(
        "workspace/client/node_modules/claude-tmp-probe/stay.log",
        true,
    );
    f.file("workspace/cmake-build-debug/gemini-tmp-qa/stay.log", true);
    f.file("workspace/source.rs", false);
    let local = f.file("workspace/tasks/.codex-tmp/check.py", true);
    let external = f.file("tmp/claude-501/-project/tasks/run.output", true);
    let workspace = f.0.join("workspace");
    for root in [None, Some(workspace.as_path())] {
        let snap = scan_one(ScanCategory::Ai, root, None, Arc::default(), |c, _, p| {
            assert_eq!(c, ScanCategory::Ai);
            agents::system_temps(&f.0.join("tmp"), p)
        })
        .unwrap();
        assert!(snap.projects.is_empty() && snap.global_caches.is_empty());
        let mut expected = HashSet::from([external.clone()]);
        if root.is_some() {
            expected.insert(local.clone());
        }
        let paths: HashSet<_> = snap.ai_temps.iter().map(|a| a.path.clone()).collect();
        assert_eq!(paths, expected);
        assert_eq!(snap.total_files_scanned, expected.len() as u64);
        assert_eq!(
            snap.metrics(ScanCategory::Ai).unwrap().workspace.as_deref(),
            root
        );
        assert!(snap.has_category(ScanCategory::Ai));
        assert!(
            !snap.has_category(ScanCategory::Global) && !snap.has_category(ScanCategory::Projects)
        );
    }
}

#[test]
fn global_scan_ignores_invalid_workspace_and_irrelevant_scratch_settings() {
    let f = Fixture::new();
    let cache = f.file("global/cache/archive", false);
    let missing = f.0.join("missing");
    let snap = scan_one(
        ScanCategory::Global,
        Some(&missing),
        Some(&missing),
        Arc::default(),
        |c, scratch, _| {
            assert_eq!(c, ScanCategory::Global);
            assert!(scratch.is_none());
            vec![Candidate {
                path: cache.parent().unwrap().to_owned(),
                source: Source::Global("示例缓存", "Rust"),
            }]
        },
    )
    .unwrap();
    assert_eq!(snap.global_caches.len(), 1);
    assert!(snap.projects.is_empty() && snap.ai_temps.is_empty());
    assert_eq!(snap.metrics(ScanCategory::Global).unwrap().files_scanned, 1);
    assert!(
        snap.metrics(ScanCategory::Global)
            .unwrap()
            .workspace
            .is_none()
    );
    assert!(scan_category(ScanCategory::Projects, None, None, Arc::default()).is_err());
}

#[test]
fn category_refresh_retains_other_signatures_and_deduplicates_both_overlap_directions() {
    let f = Fixture::new();
    f.file("project/Cargo.toml", false);
    let leaf = f.file("project/target/verify.py", true);
    let independent = f.file("tmp/report.log", true);
    let root = f.0.join("project");
    let projects =
        scan_category(ScanCategory::Projects, Some(&root), None, Arc::default()).unwrap();
    let ai = scan_one(ScanCategory::Ai, None, None, Arc::default(), |_, _, _| {
        [leaf.clone(), independent.clone()]
            .into_iter()
            .map(|path| Candidate {
                path,
                source: Source::Ai(AiToolKind::Codex, "验证输出"),
            })
            .collect()
    })
    .unwrap();
    let mut merged = projects.clone();
    let target_stamp = projects.projects[0].artifacts[0].stamp.clone();
    merged.replace_category(ScanCategory::Ai, ai.clone());
    assert_eq!(merged.ai_temps.len(), 1);
    assert_eq!(merged.ai_temps[0].path, independent);
    assert_eq!(merged.projects[0].artifacts[0].stamp, target_stamp);
    assert_eq!(merged.total_files_scanned, projects.total_files_scanned + 2);
    assert_eq!(
        merged.grand_total_bytes(),
        projects.total_project_bytes + merged.ai_temps[0].size_bytes
    );

    let empty = scan_one(ScanCategory::Ai, None, None, Arc::default(), |_, _, _| {
        Vec::new()
    })
    .unwrap();
    merged.replace_category(ScanCategory::Ai, empty);
    assert!(merged.has_category(ScanCategory::Ai) && merged.ai_temps.is_empty());
    assert_eq!(merged.total_files_scanned, projects.total_files_scanned);
    assert_eq!(merged.grand_total_bytes(), projects.total_project_bytes);
    assert_eq!(merged.projects[0].artifacts[0].stamp, target_stamp);

    let mut reverse = ai;
    reverse.replace_category(ScanCategory::Projects, projects);
    assert!(reverse.projects.is_empty());
    assert_eq!(reverse.ai_temps.len(), 2);
    assert_eq!(reverse.total_project_bytes, 0);
}

#[test]
fn accepting_a_shared_temp_root_keeps_strict_agent_rules() {
    let f = Fixture::new();
    let system = f.0.join("shared");
    let direct = f.file("shared/codex-verify-result.py", true);
    f.file("shared/unrelated.log", true);
    f.file("shared/cleanup.py", true);
    let custom = f.file("shared/task/layout.py", true);
    f.file("shared/task/new.log", false);
    let roots = vec![(system.clone(), system.clone())];
    let validated = agents::validate_scratch_in(&system, &roots).unwrap();
    let items = agents::temp_candidates(Some(&validated), &roots, &ScanProgress::default());
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].path, direct);
    assert!(matches!(items[0].source, Source::Ai(AiToolKind::Codex, _)));

    let child = agents::validate_scratch_in(&system.join("task"), &roots).unwrap();
    let items = agents::temp_candidates(Some(&child), &roots, &ScanProgress::default());
    assert_eq!(items.len(), 2);
    assert!(items.iter().any(|item| item.path == custom
        && matches!(item.source, Source::Ai(AiToolKind::OtherAi, "指定任务目录"))));
    assert!(agents::validate_scratch_in(&f.0, &roots).is_err());
    assert!(
        agents::validate_scratch_in(&system.join("cleanup.py"), &roots)
            .unwrap_err()
            .contains("文件夹")
    );
}

#[cfg(unix)]
#[test]
fn system_root_aliases_are_deduplicated_and_other_links_are_rejected() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let root = f.0.join("real");
    let expected = f.file("real/claude-qa-probe.sh", true);
    let child = f.file("real/custom/output.log", true);
    let alias = f.0.join("tmp");
    symlink(&root, &alias).unwrap();
    symlink(&root, root.join("untrusted-link")).unwrap();
    let roots = vec![(alias.clone(), root.clone()), (root.clone(), root.clone())];
    for input in [&alias, &root] {
        let normalized = agents::validate_scratch_in(input, &roots).unwrap();
        assert_eq!(normalized, root);
        let items = agents::temp_candidates(Some(&normalized), &roots, &ScanProgress::default());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].path, expected);
        assert_eq!(
            agents::validate_scratch_in(&input.join("custom"), &roots).unwrap(),
            child.parent().unwrap()
        );
        assert!(agents::validate_scratch_in(&input.join("untrusted-link"), &roots).is_err());
    }
}

#[cfg(target_os = "macos")]
#[test]
fn macos_temp_roots_work_in_scan_options_with_their_native_and_canonical_paths() {
    let output = std::process::Command::new("/usr/bin/getconf")
        .arg("DARWIN_USER_TEMP_DIR")
        .output()
        .unwrap();
    assert!(output.status.success());
    let user_temp = PathBuf::from(std::str::from_utf8(&output.stdout).unwrap().trim_end());
    for path in [
        PathBuf::from("/private/tmp"),
        PathBuf::from("/tmp"),
        user_temp.clone(),
        user_temp.canonicalize().unwrap(),
    ] {
        let canonical = path.canonicalize().unwrap();
        assert!(is_system_temp_root(&path));
        let snap = scan_one(
            ScanCategory::Ai,
            None,
            Some(&path),
            Arc::default(),
            |_, scratch, _| {
                assert_eq!(scratch, Some(canonical.as_path()));
                Vec::new()
            },
        )
        .unwrap();
        assert_eq!(
            snap.metrics(ScanCategory::Ai)
                .unwrap()
                .scratch_dir
                .as_deref(),
            Some(canonical.as_path())
        );
    }
    assert!(!is_system_temp_root(Path::new("/")));
    assert!(validate_scratch_dir(Path::new("/")).is_err());
}
