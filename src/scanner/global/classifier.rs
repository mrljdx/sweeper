use std::fs;
use std::path::Path;

use crate::model::{CleanupImpactKind, CleanupImpactMeta, CleanupTier, GlobalCacheEntry};
use crate::scanner::workspace_index::{WorkspaceReferenceIndex, extract_gradle_dist_and_version};

use super::rule_for;

/// Compares dotted numeric version strings (e.g. `9.8.0` > `8.11.1` > `8.4`).
pub fn compare_version_str(a: &str, b: &str) -> std::cmp::Ordering {
    let parse = |s: &str| -> Vec<u64> {
        s.split('.')
            .map(|part| {
                part.chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<String>()
                    .parse::<u64>()
                    .unwrap_or(0)
            })
            .collect()
    };
    parse(a).cmp(&parse(b))
}

/// Extracts `<ver>` from a `~/.gradle/caches/<ver>/...` or `~/.gradle/wrapper/dists/gradle-<ver>-bin` path.
fn gradle_version_from_path(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    if let Some((_, ver)) = extract_gradle_dist_and_version(name) {
        return Some(ver);
    }
    if looks_like_version_dir(name) {
        return Some(name.to_owned());
    }
    // Check parent directory for `caches/<ver>/transforms`
    let parent_name = path.parent()?.file_name()?.to_str()?;
    if looks_like_version_dir(parent_name) {
        return Some(parent_name.to_owned());
    }
    None
}

fn looks_like_version_dir(name: &str) -> bool {
    name.contains('.')
        && name
            .split('.')
            .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

/// Classifies all discovered `GlobalCacheEntry` items using the 4-tier cold/hot + cost model
/// backed by `WorkspaceReferenceIndex`.
pub fn classify_global_caches(
    entries: &mut [GlobalCacheEntry],
    index: &WorkspaceReferenceIndex,
) {
    // 1. Pre-compute highest installed Gradle version across wrapper/dists & caches/<ver>
    let mut highest_gradle_ver: Option<String> = None;
    for entry in entries.iter() {
        let Some(rule) = rule_for(&entry.name) else {
            continue;
        };
        if rule.tool == "Gradle"
            && let Some(ver) = gradle_version_from_path(&entry.path)
            && highest_gradle_ver
                .as_deref()
                .is_none_or(|cur| compare_version_str(&ver, cur).is_gt())
        {
            highest_gradle_ver = Some(ver);
        }
    }

    for entry in entries.iter_mut() {
        entry.impact = classify_one(entry, index, highest_gradle_ver.as_deref());
    }
}

fn classify_one(
    entry: &GlobalCacheEntry,
    index: &WorkspaceReferenceIndex,
    highest_gradle_ver: Option<&str>,
) -> CleanupImpactMeta {
    let rule = rule_for(&entry.name);
    if entry.custom_location || rule.is_none_or(|r| r.inspect_only) {
        return CleanupImpactMeta {
            tier: CleanupTier::Tier0Protected,
            impact_kind: CleanupImpactKind::ProtectedResource,
            evidence_zh: if entry.custom_location {
                "自定义环境变量路径 · 受保护仅查看".into()
            } else {
                "硬链接仓库或本地独有制品 · 禁止直接删除".into()
            },
            evidence_en: if entry.custom_location {
                "Custom env override · Protected inspect-only".into()
            } else {
                "Shared hardlink store or local-only repo · Protected".into()
            },
        };
    }

    let tool = rule.map(|r| r.tool).unwrap_or(entry.ecosystem.as_str());
    let days = entry.days_since_modified;

    match tool {
        "Gradle" => classify_gradle(entry, index, highest_gradle_ver),
        "Cargo" => classify_cargo(entry, index),
        "Xcode" => classify_xcode(entry, index),
        "Maven" => {
            if days >= 30 {
                cold_meta(
                    format!("无工程引用 · 已闲置 {days} 天"),
                    format!("Idle {days}d · Zero side-effect"),
                )
            } else {
                hot_network_meta(
                    format!("近期活跃发行包（{days} 天前）· 删后需重新联网下载"),
                    format!("Active ({days}d ago) · Requires re-download"),
                )
            }
        }
        "Go" | "CocoaPods" | "Homebrew" | "npm" | "pip" | "Coursier" | "Composer" | "RubyGems"
        | "Poetry" | "Cabal" | "Hex" | "Rustup" | "pkgcache" => {
            if days >= 30 {
                cold_meta(
                    format!("已闲置 {days} 天 · 零副作用冷缓存"),
                    format!("Idle {days}d · Cold archive"),
                )
            } else {
                hot_network_meta(
                    format!("近期活跃下载缓存（{days} 天前）· 删后需重新联网拉取"),
                    format!("Recent download cache ({days}d ago) · Requires re-download"),
                )
            }
        }
        "Kotlin/Native" | "ccache" | "Zig" => {
            if days >= 30 {
                cold_meta(
                    format!("已闲置 {days} 天 · 历史编译缓存"),
                    format!("Idle {days}d · Cold compiler cache"),
                )
            } else {
                hot_rebuild_meta(
                    format!("近期活跃编译缓存（{days} 天前）· 删后下次编译变慢"),
                    format!("Active build cache ({days}d ago) · Slows next build"),
                )
            }
        }
        _ => {
            if days >= 30 {
                cold_meta(
                    format!("已闲置 {days} 天 · 历史缓存"),
                    format!("Idle {days}d · Cold cache"),
                )
            } else {
                hot_rebuild_meta(
                    format!("近期活跃缓存（{days} 天前）"),
                    format!("Active cache ({days}d ago)"),
                )
            }
        }
    }
}

fn classify_gradle(
    entry: &GlobalCacheEntry,
    index: &WorkspaceReferenceIndex,
    highest_gradle_ver: Option<&str>,
) -> CleanupImpactMeta {
    let days = entry.days_since_modified;
    let name = entry.name.as_str();

    // 1. Zero-cost historical daemon logs & stale temp files -> ALWAYS Tier1SafeCold
    if name == "Gradle 守护进程日志" {
        return cold_meta(
            "历史 Daemon 日志 · 零构建与流量代价".into(),
            "Historical daemon log · Zero rebuild or network cost".into(),
        );
    }
    if name == "Gradle 临时文件" {
        return cold_meta(
            "中断残留临时文件 · 零副作用".into(),
            "Stale temporary file · Zero side-effect".into(),
        );
    }

    // 2. Gradle Wrapper Distributions (`~/.gradle/wrapper/dists/gradle-<ver>-*`)
    if name == "Gradle Wrapper 发行包" {
        let ver = gradle_version_from_path(&entry.path);
        let dist_name = entry
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let referenced = index.referenced_gradle_dists.contains(dist_name)
            || ver
                .as_deref()
                .is_some_and(|v| index.referenced_gradle_versions.contains(v));
        if referenced {
            let v_label = ver.as_deref().unwrap_or(dist_name);
            return hot_network_meta(
                format!("Workspace 工程引用中 (Gradle {v_label}) · 删后需重新下载"),
                format!("Referenced by workspace (Gradle {v_label}) · Re-download needed"),
            );
        }
        if ver.is_some() && ver.as_deref() == highest_gradle_ver {
            let v_label = ver.as_deref().unwrap_or(dist_name);
            return hot_network_meta(
                format!("本机最新 Gradle 发行版 ({v_label}) · 默认保留防重下"),
                format!("Latest installed Gradle ({v_label}) · Kept to avoid re-download"),
            );
        }
        if days < 30 {
            return hot_network_meta(
                format!("近 30 天内活跃（{days} 天前）· 删后需重新联网下载"),
                format!("Active within 30d ({days}d ago) · Re-download needed"),
            );
        }
        return cold_meta(
            format!("历史闲置版本 · 无工程引用且已闲置 {days} 天"),
            format!("Unused old Gradle version · Idle {days}d"),
        );
    }

    // 3. Versioned Gradle caches (`~/.gradle/caches/<ver>/transforms` or whole old `<ver>` dir)
    if name == "Gradle 版本转换缓存" || name == "Gradle 制品转换缓存" {
        let ver = gradle_version_from_path(&entry.path);
        let referenced = ver
            .as_deref()
            .is_some_and(|v| index.referenced_gradle_versions.contains(v));
        if referenced {
            let v_label = ver.as_deref().unwrap_or("current");
            return hot_rebuild_meta(
                format!("Gradle {v_label} 活跃转换缓存 · 删后下次编译显著变慢"),
                format!("Active Gradle {v_label} transforms · Slows next build"),
            );
        }
        if ver.is_some() && ver.as_deref() == highest_gradle_ver {
            let v_label = ver.as_deref().unwrap_or("latest");
            return hot_rebuild_meta(
                format!("本机最新 Gradle {v_label} 转换缓存 · 默认保留防重编"),
                format!("Latest Gradle {v_label} transforms · Kept for fast builds"),
            );
        }
        if days < 30 {
            return hot_rebuild_meta(
                format!("近期活跃转换缓存（{days} 天前）· 删后触发全量重转换"),
                format!("Active transform cache ({days}d ago) · Triggers full re-transform"),
            );
        }
        return cold_meta(
            format!("无工程引用的旧版 Gradle 缓存 · 已闲置 {days} 天"),
            format!("Unreferenced old Gradle version cache · Idle {days}d"),
        );
    }

    // 4. Gradle Dependency Downloads (`~/.gradle/caches/modules-2/files-2.1/<group>`)
    if name == "Gradle 依赖下载" {
        let group_name = entry
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if index.matches_maven_group(group_name) {
            return hot_network_meta(
                if index.gradle_daemon_active {
                    "Workspace 引用中 · GradleDaemon 运行中，删后将重下且易致 VFS 失步".into()
                } else {
                    "Workspace 活跃工程依赖 · 删后将重新联网下载".into()
                },
                if index.gradle_daemon_active {
                    "Workspace dependency · GradleDaemon active (avoid deleting)".into()
                } else {
                    "Workspace dependency · Requires re-download".into()
                },
            );
        }
        if index.gradle_daemon_active {
            return hot_network_meta(
                "检测到 GradleDaemon 正在运行 · 避免破坏 modules-2 缓存一致性".into(),
                "GradleDaemon is running · Kept to protect modules-2 VFS consistency".into(),
            );
        }
        if days < 90 {
            return hot_network_meta(
                format!("活跃依赖缓存（{days} 天前）· 删后需重新联网拉取"),
                format!("Active dependency cache ({days}d ago) · Requires re-download"),
            );
        }
        return hot_network_meta(
            format!("陈旧依赖组（闲置 {days} 天）· 建议停止 Daemon 后按需手动清理"),
            format!("Stale dependency group (idle {days}d) · Manual clean recommended"),
        );
    }

    // 5. Gradle Build Cache (`caches/build-cache-1`)
    if days >= 30 {
        cold_meta(
            format!("构建缓存已闲置 {days} 天 · 零副作用"),
            format!("Build cache idle {days}d · Zero side-effect"),
        )
    } else {
        hot_rebuild_meta(
            format!("活跃构建任务缓存（{days} 天前）· 删后拖慢增量编译"),
            format!("Active build cache ({days}d ago) · Slows incremental builds"),
        )
    }
}

fn classify_cargo(entry: &GlobalCacheEntry, index: &WorkspaceReferenceIndex) -> CleanupImpactMeta {
    let days = entry.days_since_modified;
    let file_name = entry
        .path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let is_src = entry.name == "Cargo 依赖源码缓存";

    if index.matches_cargo_crate(file_name) {
        return if is_src {
            hot_rebuild_meta(
                "Cargo.lock 活跃锁版本源码 · 删后需重新解包编译".into(),
                "Locked in workspace Cargo.lock · Kept for fast builds".into(),
            )
        } else {
            hot_network_meta(
                "Cargo.lock 活跃锁版本归档 · 删后需重新联网下载".into(),
                "Locked in workspace Cargo.lock · Requires re-download".into(),
            )
        };
    }

    if days >= 30 {
        cold_meta(
            format!("无 Cargo.lock 引用 · 已闲置 {days} 天"),
            format!("Not in any Cargo.lock · Idle {days}d"),
        )
    } else if is_src {
        hot_rebuild_meta(
            format!("近期活跃依赖源码（{days} 天前）· 删后下次编译需重解包"),
            format!("Recent crate source ({days}d ago) · Slows rebuilds"),
        )
    } else {
        hot_network_meta(
            format!("近期活跃 crate 归档（{days} 天前）· 删后需重新下载"),
            format!("Recent crate archive ({days}d ago) · Requires re-download"),
        )
    }
}

fn classify_xcode(entry: &GlobalCacheEntry, index: &WorkspaceReferenceIndex) -> CleanupImpactMeta {
    let days = entry.days_since_modified;
    // Check DerivedData/<Project-hash>/info.plist for WorkspacePath
    let info_plist = entry.path.join("info.plist");
    if let Ok(text) = fs::read_to_string(&info_plist)
        && let Some(ws_path) = extract_plist_string(&text, "WorkspacePath")
    {
        let p = Path::new(&ws_path);
        if !p.exists() {
            return cold_meta(
                "原工程已从磁盘移除 · 孤儿 DerivedData 零副作用".into(),
                "Orphaned DerivedData (source project removed) · Safe to clean".into(),
            );
        }
        let canon = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        if days < 14 || index.existing_xcode_projects.contains(&canon) && days < 14 {
            return hot_rebuild_meta(
                format!("活跃 Xcode 工程缓存（{days} 天前）· 删后重编与索引变慢"),
                format!("Active Xcode project ({days}d ago) · Slows rebuild & indexing"),
            );
        }
    }

    if days >= 14 {
        cold_meta(
            format!("Xcode 构建缓存已闲置 {days} 天 · 推荐清理"),
            format!("Xcode DerivedData idle {days}d · Safe to clean"),
        )
    } else {
        hot_rebuild_meta(
            format!("近期活跃 Xcode 缓存（{days} 天前）· 删后重编索引变慢"),
            format!("Active Xcode cache ({days}d ago) · Slows rebuild & indexing"),
        )
    }
}

fn extract_plist_string(xml: &str, key: &str) -> Option<String> {
    let key_tag = format!("<key>{key}</key>");
    let idx = xml.find(&key_tag)?;
    let rest = &xml[idx + key_tag.len()..];
    let start = rest.find("<string>")? + "<string>".len();
    let tail = &rest[start..];
    let end = tail.find("</string>")?;
    Some(tail[..end].trim().to_owned())
}

fn cold_meta(evidence_zh: String, evidence_en: String) -> CleanupImpactMeta {
    CleanupImpactMeta {
        tier: CleanupTier::Tier1SafeCold,
        impact_kind: CleanupImpactKind::ZeroSideEffect,
        evidence_zh,
        evidence_en,
    }
}

fn hot_rebuild_meta(evidence_zh: String, evidence_en: String) -> CleanupImpactMeta {
    CleanupImpactMeta {
        tier: CleanupTier::Tier2ActiveHotCache,
        impact_kind: CleanupImpactKind::RebuildSlowdown,
        evidence_zh,
        evidence_en,
    }
}

fn hot_network_meta(evidence_zh: String, evidence_en: String) -> CleanupImpactMeta {
    CleanupImpactMeta {
        tier: CleanupTier::Tier2ActiveHotCache,
        impact_kind: CleanupImpactKind::NetworkRedownload,
        evidence_zh,
        evidence_en,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleaner::PathStamp;
    use crate::model::{ArtifactEntry, ProjectLang, ProjectReport, ScanCategory, ScanSnapshot};
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, SystemTime};

    fn make_entry(
        name: &str,
        ecosystem: &str,
        path: PathBuf,
        days_since_modified: u64,
        stamp: PathStamp,
    ) -> GlobalCacheEntry {
        GlobalCacheEntry {
            stamp,
            name: name.into(),
            ecosystem: ecosystem.into(),
            custom_location: false,
            path,
            size_bytes: 1024,
            file_count: 1,
            days_since_modified,
            impact: CleanupImpactMeta::default(),
        }
    }

    #[test]
    fn gradle_rules_test() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("sweeper-gradle-rules-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("ws/apex/gradle/wrapper")).unwrap();
        fs::create_dir_all(root.join("ws/apex/gradle")).unwrap();
        fs::write(
            root.join("ws/apex/gradle/wrapper/gradle-wrapper.properties"),
            "distributionUrl=https\\://services.gradle.org/distributions/gradle-9.8.0-bin.zip\n",
        )
        .unwrap();
        fs::write(
            root.join("ws/apex/gradle/libs.versions.toml"),
            "[libraries]\ngdx = { module = \"com.badlogicgames.gdx:gdx\", version = \"1.13.1\" }\n",
        )
        .unwrap();
        let dummy = root.join("dummy.bin");
        fs::write(&dummy, b"x").unwrap();
        let (stamp, _, _) = PathStamp::inspect(&dummy, &|_, _| true).unwrap();

        let cancel = AtomicBool::new(false);
        let index = WorkspaceReferenceIndex::build(&[root.join("ws")], &cancel);

        let mut entries = vec![
            make_entry(
                "Gradle Wrapper 发行包",
                "Gradle",
                root.join(".gradle/wrapper/dists/gradle-9.8.0-bin"),
                45,
                stamp.clone(),
            ),
            make_entry(
                "Gradle Wrapper 发行包",
                "Gradle",
                root.join(".gradle/wrapper/dists/gradle-8.4-bin"),
                60,
                stamp.clone(),
            ),
            make_entry(
                "Gradle 版本转换缓存",
                "Gradle",
                root.join(".gradle/caches/9.8.0/transforms"),
                40,
                stamp.clone(),
            ),
            make_entry(
                "Gradle 版本转换缓存",
                "Gradle",
                root.join(".gradle/caches/8.4/transforms"),
                60,
                stamp.clone(),
            ),
            make_entry(
                "Gradle 依赖下载",
                "Gradle",
                root.join(".gradle/caches/modules-2/files-2.1/com.badlogicgames.gdx"),
                50,
                stamp.clone(),
            ),
            make_entry(
                "Gradle 守护进程日志",
                "Gradle",
                root.join(".gradle/daemon/9.8.0/daemon-1234.out.log"),
                1,
                stamp.clone(),
            ),
        ];

        classify_global_caches(&mut entries, &index);

        // 9.8.0 wrapper -> Tier2 (referenced + highest)
        assert_eq!(entries[0].impact.tier, CleanupTier::Tier2ActiveHotCache);
        assert!(!entries[0].is_auto_selectable());
        // 8.4 wrapper -> Tier1 (unreferenced, not highest, >= 30d)
        assert_eq!(entries[1].impact.tier, CleanupTier::Tier1SafeCold);
        assert!(entries[1].is_auto_selectable());
        // 9.8.0 transforms -> Tier2 (referenced)
        assert_eq!(entries[2].impact.tier, CleanupTier::Tier2ActiveHotCache);
        assert!(!entries[2].is_auto_selectable());
        // 8.4 transforms -> Tier1 (unreferenced old version >= 30d)
        assert_eq!(entries[3].impact.tier, CleanupTier::Tier1SafeCold);
        assert!(entries[3].is_auto_selectable());
        // com.badlogicgames.gdx -> Tier2 (referenced in libs.versions.toml)
        assert_eq!(entries[4].impact.tier, CleanupTier::Tier2ActiveHotCache);
        assert!(!entries[4].is_auto_selectable());
        // daemon log -> Tier1 (always zero side-effect)
        assert_eq!(entries[5].impact.tier, CleanupTier::Tier1SafeCold);
        assert!(entries[5].is_auto_selectable());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cargo_lock_cross_ref_test() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("sweeper-cargo-lock-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("ws/app")).unwrap();
        fs::write(
            root.join("ws/app/Cargo.lock"),
            "[[package]]\nname = \"serde\"\nversion = \"1.0.219\"\n",
        )
        .unwrap();
        let dummy = root.join("dummy.bin");
        fs::write(&dummy, b"x").unwrap();
        let (stamp, _, _) = PathStamp::inspect(&dummy, &|_, _| true).unwrap();

        let cancel = AtomicBool::new(false);
        let index = WorkspaceReferenceIndex::build(&[root.join("ws")], &cancel);

        let mut entries = vec![
            make_entry(
                "Cargo 压缩包",
                "Cargo",
                root.join(".cargo/registry/cache/index.crates.io-abc/serde-1.0.219.crate"),
                60,
                stamp.clone(),
            ),
            make_entry(
                "Cargo 压缩包",
                "Cargo",
                root.join(".cargo/registry/cache/index.crates.io-abc/oldcrate-0.1.0.crate"),
                60,
                stamp.clone(),
            ),
        ];

        classify_global_caches(&mut entries, &index);
        assert_eq!(entries[0].impact.tier, CleanupTier::Tier2ActiveHotCache);
        assert!(!entries[0].is_auto_selectable());
        assert_eq!(entries[1].impact.tier, CleanupTier::Tier1SafeCold);
        assert!(entries[1].is_auto_selectable());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn active_project_idle_days_test() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("sweeper-idle-days-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let p_active = root.join("active/target");
        let p_idle = root.join("idle/target");
        fs::create_dir_all(&p_active).unwrap();
        fs::create_dir_all(&p_idle).unwrap();
        fs::write(p_active.join("a"), b"1").unwrap();
        fs::write(p_idle.join("b"), b"2").unwrap();
        let (s1, _, _) = PathStamp::inspect(&p_active, &|_, _| true).unwrap();
        let (s2, _, _) = PathStamp::inspect(&p_idle, &|_, _| true).unwrap();

        let mut snap = ScanSnapshot {
            project_idle_days: 14,
            projects: vec![
                ProjectReport {
                    name: "active".into(),
                    root_path: root.join("active"),
                    lang: ProjectLang::Rust,
                    total_bytes: 100,
                    total_files: 1,
                    last_modified: Some(SystemTime::now() - Duration::from_secs(86_400 * 10)),
                    days_since_modified: 10,
                    artifacts: vec![ArtifactEntry {
                        stamp: s1,
                        path: p_active.clone(),
                        relative_label: "target".into(),
                        size_bytes: 100,
                        file_count: 1,
                    }],
                },
                ProjectReport {
                    name: "idle".into(),
                    root_path: root.join("idle"),
                    lang: ProjectLang::Rust,
                    total_bytes: 200,
                    total_files: 1,
                    last_modified: Some(SystemTime::now() - Duration::from_secs(86_400 * 20)),
                    days_since_modified: 20,
                    artifacts: vec![ArtifactEntry {
                        stamp: s2,
                        path: p_idle.clone(),
                        relative_label: "target".into(),
                        size_bytes: 200,
                        file_count: 1,
                    }],
                },
            ],
            ..Default::default()
        };

        // At 14d threshold: only 20d idle project is auto-selected
        let safe_14 = snap.safe_default_paths_for(ScanCategory::Projects);
        assert!(safe_14.contains(&p_idle));
        assert!(!safe_14.contains(&p_active));

        // At 7d threshold: both 10d and 20d projects are auto-selected
        snap.project_idle_days = 7;
        let safe_7 = snap.safe_default_paths_for(ScanCategory::Projects);
        assert!(safe_7.contains(&p_idle));
        assert!(safe_7.contains(&p_active));

        // At 30d threshold: neither is auto-selected
        snap.project_idle_days = 30;
        let safe_30 = snap.safe_default_paths_for(ScanCategory::Projects);
        assert!(safe_30.is_empty());

        let _ = fs::remove_dir_all(&root);
    }
}
