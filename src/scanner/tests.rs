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
    let mut paths: HashSet<_> =
        agents::system_temps(&f.0, &[AiToolKind::Codex, AiToolKind::Gemini], &progress)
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
    assert!(agents::system_temps(&f.0, &[AiToolKind::Codex], &ScanProgress::default()).is_empty());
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
    f.file("workspace/tasks/.codex-tmp/check.py", true);
    let external = f.file("tmp/claude-501/-project/tasks/run.output", true);
    let workspace = f.0.join("workspace");
    for root in [None, Some(workspace.as_path())] {
        let snap = scan_one(ScanCategory::Ai, root, Arc::default(), |c, p, _| {
            assert_eq!(c, ScanCategory::Ai);
            agents::system_temps(&f.0.join("tmp"), &[], p)
        })
        .unwrap();
        assert!(snap.projects.is_empty() && snap.global_caches.is_empty());
        let expected = HashSet::from([external.clone()]);
        let paths: HashSet<_> = snap.ai_temps.iter().map(|a| a.path.clone()).collect();
        assert_eq!(paths, expected);
        assert_eq!(snap.total_files_scanned, expected.len() as u64);
        assert_eq!(
            snap.metrics(ScanCategory::Ai).unwrap().workspace.as_deref(),
            None
        );
        assert!(snap.has_category(ScanCategory::Ai));
        assert!(
            !snap.has_category(ScanCategory::Global) && !snap.has_category(ScanCategory::Projects)
        );
    }
}

#[test]
fn global_scan_ignores_invalid_workspace() {
    let f = Fixture::new();
    let cache = f.file("global/cache/archive", false);
    let missing = f.0.join("missing");
    let snap = scan_one(
        ScanCategory::Global,
        Some(&missing),
        Arc::default(),
        |c, _, _| {
            assert_eq!(c, ScanCategory::Global);
            vec![Candidate {
                path: cache.parent().unwrap().to_owned(),
                source: Source::Global("示例缓存", "Rust", false),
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
    assert!(scan_category(ScanCategory::Projects, None, Arc::default()).is_err());
}

#[test]
fn category_refresh_retains_other_signatures_and_deduplicates_both_overlap_directions() {
    let f = Fixture::new();
    f.file("project/Cargo.toml", false);
    let leaf = f.file("project/target/verify.py", true);
    let independent = f.file("tmp/report.log", true);
    let root = f.0.join("project");
    let projects = scan_category(ScanCategory::Projects, Some(&root), Arc::default()).unwrap();
    let ai = scan_one(ScanCategory::Ai, None, Arc::default(), |_, _, _| {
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

    let empty = scan_one(ScanCategory::Ai, None, Arc::default(), |_, _, _| Vec::new()).unwrap();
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
fn shared_temp_roots_use_only_agent_specific_rules() {
    let f = Fixture::new();
    let system = f.0.join("shared");
    let direct = f.file("shared/codex-verify-result.py", true);
    f.file("shared/unrelated.log", true);
    f.file("shared/cleanup.py", true);
    f.file("shared/task/layout.py", true);
    let roots = vec![system.clone(), system];
    assert!(agents::temp_candidates(&roots, &[], &ScanProgress::default()).is_empty());
    let items = agents::temp_candidates(&roots, &[AiToolKind::Codex], &ScanProgress::default());
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].path, direct);
    assert!(matches!(items[0].source, Source::Ai(AiToolKind::Codex, _)));
}

fn agent_locations(f: &Fixture) -> agents::apps::Locations {
    agents::apps::Locations {
        home: f.0.clone(),
        codex: f.0.join(".codex"),
        claude: f.0.join(".claude"),
        bin_dirs: vec![f.0.join("bin")],
        app_dirs: vec![f.0.join("Applications")],
        profiles: f.0.join("Library/Application Support"),
        caches: f.0.join("Library/Caches"),
    }
}

#[test]
fn inventory_records_specific_evidence_even_without_disposable_files() {
    let f = Fixture::new();
    let bundle = f.file("Applications/Gemini.app/Contents/Info.plist", false);
    let cli = f.file("bin/cursor", false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o755)).unwrap();
    }
    f.file(".codex/auth.json", true);
    f.file(".gemini/antigravity-ide/conversations/chat.json", true);
    f.file(
        "Library/Caches/com.google.GeminiMacOS/Gemini/user1/ChatInfo2.store",
        true,
    );
    f.file(
        "Library/Application Support/Claude-3p/IndexedDB/session.ldb",
        true,
    );
    f.file(
        "Library/Application Support/Windsurf/User/workspaceStorage/state.vscdb",
        true,
    );
    let (agents, files) = agents::apps::app_sources(&agent_locations(&f), &ScanProgress::default());
    assert!(files.is_empty());
    let gemini = agents
        .iter()
        .find(|a| a.tool == AiToolKind::Gemini)
        .unwrap();
    assert!(
        gemini
            .evidence
            .iter()
            .any(|e| e.kind == "应用程序" && bundle.starts_with(&e.path))
    );
    assert!(
        !gemini
            .evidence
            .iter()
            .any(|e| e.path == f.0.join(".gemini"))
    );
    #[cfg(unix)]
    assert!(
        agents
            .iter()
            .any(|a| a.tool == AiToolKind::Cursor && a.evidence.iter().any(|e| e.path == cli))
    );
    for kind in [
        AiToolKind::Antigravity,
        AiToolKind::Claude,
        AiToolKind::Codex,
        AiToolKind::Windsurf,
    ] {
        assert!(agents.iter().any(|a| a.tool == kind));
    }
    // Partial refreshes preserve inventory until the AI category itself is refreshed.
    let mut ai = scan_one(ScanCategory::Ai, None, Arc::default(), |_, _, _| Vec::new()).unwrap();
    ai.detected_agents = agents.clone();
    let mut combined = ScanSnapshot::default();
    combined.replace_category(ScanCategory::Ai, ai);
    let other = scan_one(ScanCategory::Global, None, Arc::default(), |_, _, _| {
        Vec::new()
    })
    .unwrap();
    combined.replace_category(ScanCategory::Global, other);
    assert_eq!(combined.detected_agents, agents);
    combined.replace_category(
        ScanCategory::Ai,
        scan_one(ScanCategory::Ai, None, Arc::default(), |_, _, _| Vec::new()).unwrap(),
    );
    assert!(combined.detected_agents.is_empty());
}

#[test]
fn auto_caches_require_precise_layout_dormancy_and_an_unlocked_profile() {
    let f = Fixture::new();
    let loc = agent_locations(&f);
    let cutoff = SystemTime::now() - Duration::from_secs(172800);
    let profile = loc.profiles.join("Cursor");
    for (rel, recent) in [
        ("Cursor/Cache/Cache_Data/index", false),
        ("Cursor/Cache/Cache_Data/0123456789abcdef_0", false),
        ("Cursor/Code Cache/js/index", false),
        ("Cursor/Code Cache/js/0123456789abcdef_0", true),
        ("Cursor/GPUCache/index", false),
        ("Cursor/GPUCache/data_0", false),
        ("Cursor/GPUCache/workspace.json", false),
        ("Windsurf/GPUCache/index", false),
        ("Windsurf/GPUCache/data_0", false),
        ("Windsurf/SingletonLock", false),
        ("Cursor/Local Storage/chat.ldb", false),
    ] {
        let path = Path::new("Library/Application Support").join(rel);
        f.file(path.to_str().unwrap(), !recent);
    }
    for dir in [
        profile.join("Cache/Cache_Data"),
        profile.join("Code Cache/js"),
        profile.join("GPUCache"),
        loc.profiles.join("Windsurf/GPUCache"),
    ] {
        File::open(dir).unwrap().set_modified(cutoff).unwrap();
    }
    let (agents, candidates) = agents::apps::app_sources(&loc, &ScanProgress::default());
    assert_eq!(agents.len(), 2);
    let snap = scan_one(ScanCategory::Ai, None, Arc::default(), |_, _, _| candidates).unwrap();
    let allowed = profile.join("Cache/Cache_Data");
    assert_eq!(snap.ai_temps.len(), 1);
    assert_eq!(snap.ai_temps[0].path, allowed);
    assert!(snap.ai_temps[0].is_dir && snap.ai_temps[0].file_count == 2);
    assert!(!active_agent_cache(&allowed));
    fs::write(profile.join("SingletonCookie"), b"live").unwrap();
    assert!(active_agent_cache(&allowed));
    assert!(
        agents::apps::app_sources(&loc, &ScanProgress::default())
            .1
            .is_empty()
    );
}

#[test]
fn agent_catalogs_and_rotated_logs_are_separate_from_credentials_and_sessions() {
    let f = Fixture::new();
    let codex = f.file(
        ".codex/cache/remote_plugin_catalog/d1d1d1d1d1d1d1d1.json",
        true,
    );
    let antigravity = f.file(".gemini/antigravity/log/cli-20261101_120000.log", true);
    f.file(".codex/cache/remote_plugin_catalog/auth.json", true);
    f.file(".claude/debug/export.credentials.txt", true);
    f.file(".codex/tmp/writer/codex.check.token.json", true);
    f.file(
        ".codex/cache/remote_plugin_catalog/1111111111111111.json",
        false,
    );
    f.file(".codex/plugins/d1d1d1d1d1d1d1d1.json", true);
    f.file(".gemini/antigravity/log/latest.log", true);
    f.file(".gemini/antigravity/brain/changes.md", true);
    f.file(
        "Library/Caches/com.google.GeminiMacOS/Gemini/user1/ChatInfo2.store",
        true,
    );
    f.file(
        "Library/Caches/com.google.GeminiMacOS/fsCachedData/credentials.json",
        true,
    );
    let loc = agent_locations(&f);
    let files = agents::home_temps(&loc.home, &loc.codex, &loc.claude, &ScanProgress::default());
    assert_eq!(
        files.into_iter().map(|c| c.path).collect::<HashSet<_>>(),
        HashSet::from([codex, antigravity])
    );
}

#[test]
fn orphan_task_output_appears_in_tools_only_while_verified_files_remain() {
    let f = Fixture::new();
    let first = f.file("claude-501/-old-project/tasks/a.output", true);
    let second = f.file("claude-501/-old-project/tasks/b.output", true);
    f.file("claude-501/-old-project/tasks/current.output", false);
    f.file("claude-verify-unattributed.py", true);
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        &first,
        f.0.join("claude-501/-old-project/tasks/linked.output"),
    )
    .unwrap();

    let scan = || {
        scan_one(
            ScanCategory::Ai,
            None,
            Arc::default(),
            |_, progress, evidence| {
                assert!(evidence.detected_agents.is_empty());
                agents::system_temps(&f.0, &[], progress)
            },
        )
        .unwrap()
    };
    let fresh = scan();
    let paths: HashSet<_> = fresh.ai_temps.iter().map(|a| a.path.clone()).collect();
    assert_eq!(paths, HashSet::from([first.clone(), second.clone()]));
    let expected = vec![crate::model::DetectedAgent {
        tool: AiToolKind::Claude,
        evidence: vec![crate::model::AgentEvidence {
            kind: "任务产物",
            path: first.parent().unwrap().to_owned(),
        }],
    }];
    assert_eq!(fresh.detected_agents, expected);
    assert_eq!(english_agent_reason("任务产物"), "Task output");

    let mut combined = ScanSnapshot::default();
    combined.replace_category(ScanCategory::Ai, fresh.clone());
    combined.replace_category(
        ScanCategory::Global,
        scan_one(ScanCategory::Global, None, Arc::default(), |_, _, _| {
            Vec::new()
        })
        .unwrap(),
    );
    assert_eq!(combined.detected_agents, expected);
    combined.exclude(&HashSet::from([first.clone()]));
    assert_eq!(combined.detected_agents, expected);
    combined.exclude(&HashSet::from([second.clone()]));
    assert!(combined.detected_agents.is_empty());

    combined.replace_category(ScanCategory::Ai, fresh);
    for p in [first, second] {
        File::options()
            .write(true)
            .open(p)
            .unwrap()
            .set_modified(SystemTime::now())
            .unwrap();
    }
    combined.replace_category(ScanCategory::Ai, scan());
    assert!(combined.ai_temps.is_empty() && combined.detected_agents.is_empty());
}

#[test]
fn gemini_app_tasks_are_discovered_per_task_including_backed_up_repos() {
    let f = Fixture::new();
    // Task 1: recent backup of two git repos (sweeper + Winc), modified today.
    f.file(
        ".gemini/tasks/c_5dedbf6b53f1ba0f/backup/Users/dev/Workspace/Cached/sweeper/.git/HEAD",
        false,
    );
    f.file(
        ".gemini/tasks/c_5dedbf6b53f1ba0f/backup/Users/dev/Workspace/Cached/sweeper/Cargo.toml",
        false,
    );
    f.file(
        ".gemini/tasks/c_5dedbf6b53f1ba0f/backup/Users/dev/Workspace/Github/Winc/README.md",
        false,
    );
    // Task 2: both backup and planner task.md.
    f.file(
        ".gemini/tasks/c_c1da03d9ed0a41b1/backup/Users/dev/Workspace/Products/AILive2D/app.rs",
        false,
    );
    let plan = f.file(
        ".gemini/tasks/c_c1da03d9ed0a41b1/workspace/artifacts/planner/task.md",
        false,
    );
    fs::write(&plan, "# Project Aether2D Checklist\n- [x] step 1\n").unwrap();
    // Task 3: workspace only.
    f.file(
        ".gemini/tasks/c_02a0f2e9ba7bc88b/workspace/notes.txt",
        false,
    );
    // Empty task dir and unrelated dir name must be ignored.
    fs::create_dir_all(f.0.join(".gemini/tasks/c_0000000000000000/workspace")).unwrap();
    f.file(".gemini/tasks/not_a_task/workspace/ignore.txt", true);

    let loc = agent_locations(&f);
    let snap = scan_one(ScanCategory::Ai, None, Arc::default(), |_, progress, _| {
        agents::home_temps(&loc.home, &loc.codex, &loc.claude, progress)
    })
    .unwrap();

    assert_eq!(snap.ai_temps.len(), 3);
    let by_path: std::collections::HashMap<_, _> = snap
        .ai_temps
        .iter()
        .map(|entry| (entry.path.clone(), entry))
        .collect();

    let t1 = by_path[&f.0.join(".gemini/tasks/c_5dedbf6b53f1ba0f")];
    assert_eq!(t1.tool, AiToolKind::Gemini);
    assert_eq!(t1.category, "Gemini 任务文件备份");
    assert_eq!(t1.name, "sweeper, Winc (c_5dedbf6b53f1ba0f)");
    assert_eq!(t1.file_count, 3);
    assert!(t1.stamp.allows_vcs());

    let t2 = by_path[&f.0.join(".gemini/tasks/c_c1da03d9ed0a41b1")];
    assert_eq!(t2.category, "Gemini 任务备份与工作区");
    assert_eq!(
        t2.name,
        "AILive2D · Project Aether2D Checklist (c_c1da03d9ed0a41b1)"
    );

    let t3 = by_path[&f.0.join(".gemini/tasks/c_02a0f2e9ba7bc88b")];
    assert_eq!(t3.category, "Gemini 任务工作区");
    assert_eq!(t3.name, "c_02a0f2e9ba7bc88b");

    // Detail browsing with allow_vcs=true can inspect the backed-up repo without failing on .git.
    let cancel = AtomicBool::new(false);
    let contents = crate::cleaner::read_contents(&t1.path, &t1.path, true, &cancel).unwrap();
    assert!(matches!(contents, crate::cleaner::Contents::Folder(entries) if !entries.is_empty()));
    assert!(t1.needs_manual_review);
}

#[test]
fn gemini_multi_user_tasks_under_users_dir_are_discovered_and_labeled() {
    let f = Fixture::new();
    // Multi-user layout: ~/.gemini/tasks/users/user1/c_*
    f.file(
        ".gemini/tasks/users/user1/c_1af4989abb102859/backup/Users/dev/Workspace/Cached/sweeper/Cargo.toml",
        false,
    );
    f.file(
        ".gemini/tasks/users/user1/c_4dcc7de9350576a7/workspace/output.txt",
        false,
    );
    // 0-byte backup placeholder file must not be treated as a non-empty backup dir
    let placeholder_task = f.0.join(".gemini/tasks/users/user1/c_6ceaa5861206d586");
    fs::create_dir_all(placeholder_task.join("workspace")).unwrap();
    fs::write(placeholder_task.join("backup"), b"").unwrap();
    // Unrelated user subdir without c_* prefix must be ignored
    f.file(".gemini/tasks/users/user1/misc/file.txt", true);

    let loc = agent_locations(&f);
    let snap = scan_one(ScanCategory::Ai, None, Arc::default(), |_, progress, _| {
        agents::home_temps(&loc.home, &loc.codex, &loc.claude, progress)
    })
    .unwrap();

    assert_eq!(snap.ai_temps.len(), 2);
    let by_path: std::collections::HashMap<_, _> = snap
        .ai_temps
        .iter()
        .map(|entry| (entry.path.clone(), entry))
        .collect();

    let t1 = by_path[&f.0.join(".gemini/tasks/users/user1/c_1af4989abb102859")];
    assert_eq!(t1.tool, AiToolKind::Gemini);
    assert_eq!(t1.category, "Gemini 任务文件备份");
    assert_eq!(t1.name, "sweeper (user1/c_1af4989abb102859)");

    let t2 = by_path[&f.0.join(".gemini/tasks/users/user1/c_4dcc7de9350576a7")];
    assert_eq!(t2.category, "Gemini 任务工作区");
    assert_eq!(t2.name, "user1/c_4dcc7de9350576a7");
}

#[test]
fn codex_project_temp_dirs_in_tmp_are_discovered_and_guarded() {
    let f = Fixture::new();
    // Pattern A: mktemp random suffix containing a git worktree / Cargo project (cold).
    f.file("forgeai-plan-check.NfQHTM4z/.git/HEAD", true);
    f.file("forgeai-plan-check.NfQHTM4z/Cargo.toml", true);
    // Pattern B: hyphenated <project>-<task> with build output (cold).
    f.file("sweeper-size-release/target/release/sweeper", true);
    // Pattern A with fresh mtime (< 1 day) must wait for dormancy.
    f.file("active-app-check.Ab12Cd/Cargo.toml", false);
    // Locked directory must be excluded.
    f.file("locked-app-check.Xy89Za/.lock", true);
    f.file("locked-app-check.Xy89Za/Cargo.toml", true);
    // System/tool prefixes must never be matched.
    f.file("com.apple.launch-1234/Cargo.toml", true);
    f.file("rust-analyzer-Ab12Cd/Cargo.toml", true);
    f.file("sweeper-fixture-9999/Cargo.toml", true);
    // Make sure directory mtimes themselves are cold for the cold fixtures.
    let old = SystemTime::now() - Duration::from_secs(86_400 * 3);
    for dir in [
        "forgeai-plan-check.NfQHTM4z/.git",
        "forgeai-plan-check.NfQHTM4z",
        "sweeper-size-release/target/release",
        "sweeper-size-release/target",
        "sweeper-size-release",
        "locked-app-check.Xy89Za",
        "com.apple.launch-1234",
        "rust-analyzer-Ab12Cd",
        "sweeper-fixture-9999",
    ] {
        File::open(f.0.join(dir))
            .unwrap()
            .set_modified(old)
            .unwrap();
    }

    let snap = scan_one(ScanCategory::Ai, None, Arc::default(), |_, progress, _| {
        agents::system_temps(&f.0, &[AiToolKind::Codex], progress)
    })
    .unwrap();

    let paths: HashSet<_> = snap.ai_temps.iter().map(|e| e.path.clone()).collect();
    assert_eq!(
        paths,
        HashSet::from([
            f.0.join("forgeai-plan-check.NfQHTM4z"),
            f.0.join("sweeper-size-release"),
        ])
    );
    for entry in &snap.ai_temps {
        assert_eq!(entry.tool, AiToolKind::Codex);
        assert_eq!(entry.category, "Codex 临时项目目录 (/tmp)");
        // Heuristic /tmp project dirs allow VCS metadata, so they require manual review.
        assert!(entry.needs_manual_review);
        assert!(entry.stamp.allows_vcs());
    }
    assert_eq!(
        english_agent_reason("Codex 临时项目目录 (/tmp)"),
        "Codex temporary project dir (/tmp)"
    );
}

#[test]
fn safe_default_paths_and_manual_review_stats_split_risk_tiers() {
    let f = Fixture::new();
    let idle_artifact = f.file("idle_proj/target/out.bin", true);
    let active_artifact = f.file("active_proj/target/out.bin", false);
    let safe_ai = f.file("safe_ai/output.log", true);
    let review_ai = f.file("review_ai/backup.txt", false);
    let safe_global = f.file("safe_global/cache.bin", true);
    let readonly_global = f.file("readonly_global/repo.jar", true);

    let stamp = |p: &Path| PathStamp::inspect(p, &|_, _| true).unwrap().0;
    let cleanable_rule = global::RULES.iter().find(|r| !r.inspect_only).unwrap();
    let readonly_rule = global::RULES.iter().find(|r| r.inspect_only).unwrap();

    let snap = ScanSnapshot {
        projects: vec![
            ProjectReport {
                name: "idle_proj".into(),
                root_path: f.0.join("idle_proj"),
                lang: crate::model::ProjectLang::Rust,
                artifacts: vec![ArtifactEntry {
                    path: idle_artifact.clone(),
                    relative_label: "target".into(),
                    size_bytes: 100,
                    file_count: 1,
                    stamp: stamp(&idle_artifact),
                }],
                total_bytes: 100,
                total_files: 1,
                last_modified: Some(SystemTime::now() - Duration::from_secs(86_400 * 20)),
                days_since_modified: 20,
            },
            ProjectReport {
                name: "active_proj".into(),
                root_path: f.0.join("active_proj"),
                lang: crate::model::ProjectLang::Rust,
                artifacts: vec![ArtifactEntry {
                    path: active_artifact.clone(),
                    relative_label: "target".into(),
                    size_bytes: 200,
                    file_count: 1,
                    stamp: stamp(&active_artifact),
                }],
                total_bytes: 200,
                total_files: 1,
                last_modified: Some(SystemTime::now()),
                days_since_modified: 0,
            },
        ],
        ai_temps: vec![
            AiTempEntry {
                tool: AiToolKind::Codex,
                category: "Codex 任务临时文件".into(),
                name: "safe_ai".into(),
                path: safe_ai.clone(),
                is_dir: false,
                size_bytes: 300,
                file_count: 1,
                days_since_modified: 2,
                needs_manual_review: false,
                stamp: stamp(&safe_ai),
            },
            AiTempEntry {
                tool: AiToolKind::Gemini,
                category: "Gemini 任务文件备份".into(),
                name: "review_ai".into(),
                path: review_ai.clone(),
                is_dir: false,
                size_bytes: 400,
                file_count: 1,
                days_since_modified: 0,
                needs_manual_review: true,
                stamp: stamp(&review_ai),
            },
        ],
        global_caches: vec![
            GlobalCacheEntry {
                name: cleanable_rule.name.into(),
                ecosystem: cleanable_rule.ecosystem.into(),
                path: safe_global.clone(),
                size_bytes: 500,
                file_count: 1,
                days_since_modified: 45,
                impact: Default::default(),
                custom_location: false,
                stamp: stamp(&safe_global),
            },
            GlobalCacheEntry {
                name: readonly_rule.name.into(),
                ecosystem: readonly_rule.ecosystem.into(),
                path: readonly_global.clone(),
                size_bytes: 900,
                file_count: 1,
                days_since_modified: 45,
                impact: Default::default(),
                custom_location: false,
                stamp: stamp(&readonly_global),
            },
        ],
        total_project_bytes: 300,
        total_ai_bytes: 700,
        total_global_bytes: 1400,
        ..Default::default()
    };

    let safe = snap.safe_default_paths();
    assert_eq!(safe, HashSet::from([idle_artifact, safe_ai, safe_global]));
    assert_eq!(snap.manual_review_stats(ScanCategory::Projects), (1, 200));
    assert_eq!(snap.manual_review_stats(ScanCategory::Ai), (1, 400));
    assert_eq!(snap.manual_review_stats(ScanCategory::Global), (0, 0));
    assert_eq!(snap.inspect_only_global_stats(), (1, 900));
    assert_eq!(snap.cleanable_total_bytes(), 1500);
    assert_eq!(snap.grand_total_bytes(), 2400);
}
