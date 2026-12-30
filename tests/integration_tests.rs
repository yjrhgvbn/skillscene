use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;
use walkdir::WalkDir;

struct Harness {
    _tmp: TempDir,
    ss_home: PathBuf,
    user_home: PathBuf,
    sources: PathBuf,
}

impl Harness {
    fn new() -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let ss_home = tmp.path().join("ss-home");
        let user_home = tmp.path().join("user-home");
        let sources = tmp.path().join("sources");
        fs::create_dir_all(&user_home).unwrap();
        fs::create_dir_all(&sources).unwrap();
        Self {
            _tmp: tmp,
            ss_home,
            user_home,
            sources,
        }
    }

    fn run_raw(&self, args: &[&str]) -> (i32, String, String) {
        let bin = env!("CARGO_BIN_EXE_skillscene");
        let out = Command::new(bin)
            .arg("--home")
            .arg(&self.ss_home)
            .arg("--user-home")
            .arg(&self.user_home)
            .args(args)
            .output()
            .expect("failed to execute skillscene binary");
        let code = out.status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        (code, stdout, stderr)
    }

    fn run_json(&self, args: &[&str]) -> (i32, Value, String) {
        let mut full: Vec<&str> = Vec::with_capacity(args.len() + 1);
        full.push("--json");
        full.extend_from_slice(args);
        let (code, stdout, stderr) = self.run_raw(&full);
        let parsed: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| {
            panic!(
                "Expected valid JsonEnvelope on stdout for args {:?} (exit={code}): {e}\nSTDOUT:\n{stdout}\nSTDERR:\n{stderr}",
                args
            )
        });
        (code, parsed, stderr)
    }

    fn write_skill(
        &self,
        dir: &Path,
        name: &str,
        desc: &str,
        extra_frontmatter: &str,
        body: &str,
        extra_files: &[(&str, &str)],
    ) {
        fs::create_dir_all(dir).unwrap();
        let fm = if extra_frontmatter.trim().is_empty() {
            format!("---\nname: {name}\ndescription: {desc}\n---\n{body}\n")
        } else {
            format!("---\nname: {name}\ndescription: {desc}\n{extra_frontmatter}\n---\n{body}\n")
        };
        fs::write(dir.join("SKILL.md"), fm).unwrap();
        for (rel, content) in extra_files {
            let p = dir.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(p, content).unwrap();
        }
    }
}

fn run_git(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(repo)
        .env("GIT_AUTHOR_NAME", "Tester")
        .env("GIT_AUTHOR_EMAIL", "tester@example.com")
        .env("GIT_COMMITTER_NAME", "Tester")
        .env("GIT_COMMITTER_EMAIL", "tester@example.com")
        .args(args)
        .output()
        .expect("git failed to spawn");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Playbook 1: Cold-start `lib scan` -> `adopt` -> `scene create` -> `scene add-skill`
/// -> `compile --dry-run --json` -> `compile` -> assert Tier 1 has only `guide.md` and zero nested `SKILL.md`.
#[test]
fn playbook_1_cold_start_scan_adopt_scene_and_compile() {
    let h = Harness::new();

    // Seed isolated fake user-home tool dirs (including shared ~/.agents/skills + symlink alias)
    let claude_skill = h.user_home.join(".claude/skills/react-rules");
    h.write_skill(
        &claude_skill,
        "react-rules",
        "React component and hooks guidelines.",
        "",
        "Read [hooks guide](references/hooks.md) before refactoring.",
        &[("references/hooks.md", "# React Hooks Checklist\nKeep effects pure.")],
    );

    let shared_skill = h.user_home.join(".agents/skills/a11y-checklist");
    h.write_skill(
        &shared_skill,
        "a11y-checklist",
        "WCAG 2.1 AA accessibility checklist.",
        "",
        "Ensure keyboard navigation and ARIA roles.",
        &[],
    );

    #[cfg(unix)]
    {
        let codex_dir = h.user_home.join(".codex/skills");
        fs::create_dir_all(&codex_dir).unwrap();
        std::os::unix::fs::symlink(&shared_skill, codex_dir.join("a11y-checklist")).unwrap();
    }

    // 1. lib scan --json deduplicates symlinked ~/.agents/skills
    let (code, scan, _) = h.run_json(&["lib", "scan"]);
    assert_eq!(code, 0);
    assert_eq!(scan["ok"], true);
    let discovered = scan["data"]["discovered"].as_array().unwrap();
    assert_eq!(discovered.len(), 2);

    // 2. lib adopt by discovered skill name
    let (code, adopt1, _) = h.run_json(&["lib", "adopt", "react-rules"]);
    assert_eq!(code, 0);
    assert_eq!(adopt1["data"]["record"]["id"], "react-rules");

    let (code, adopt2, _) = h.run_json(&["lib", "adopt", "a11y-checklist"]);
    assert_eq!(code, 0);
    assert_eq!(adopt2["data"]["record"]["id"], "a11y-checklist");

    // 3. scene create & add-skill (deferred with --no-sync to test explicit compile dry-run)
    let (code, created, _) = h.run_json(&[
        "--no-sync",
        "scene",
        "create",
        "frontend-craft",
        "--description",
        "Frontend UI, React, and accessibility craft guidelines.",
        "--mode",
        "explicit",
        "--not-for",
        "Backend APIs or git commits",
    ]);
    assert_eq!(code, 0);
    assert_eq!(created["ok"], true);

    let (code, _, _) = h.run_json(&[
        "--no-sync",
        "scene",
        "add-skill",
        "frontend-craft",
        "react-rules",
        "--use-when",
        "Writing React components",
    ]);
    assert_eq!(code, 0);

    let (code, _, _) = h.run_json(&[
        "--no-sync",
        "scene",
        "add-skill",
        "frontend-craft",
        "a11y-checklist",
        "--role",
        "review-checklist",
        "--note",
        "Check WCAG 2.1 AA",
    ]);
    assert_eq!(code, 0);

    let (code, _, _) = h.run_json(&[
        "--no-sync",
        "tools",
        "set-targets",
        "claude-code,codex,antigravity",
    ]);
    assert_eq!(code, 0);

    // 4. compile --dry-run --json previews actions without writing scene artifacts
    let (code, dry, _) = h.run_json(&["compile", "--dry-run"]);
    assert_eq!(code, 0);
    assert_eq!(dry["ok"], true);
    assert_eq!(dry["data"]["dry_run"], true);
    assert!(!h.user_home.join(".claude/skills/scene-frontend-craft").exists());

    // 5. compile materializes Tier 1 scene into claude-code, codex, and antigravity
    let (code, applied, _) = h.run_json(&["compile"]);
    assert_eq!(code, 0);
    assert_eq!(applied["ok"], true);

    let claude_scene = h.user_home.join(".claude/skills/scene-frontend-craft");
    let codex_scene = h.user_home.join(".codex/skills/scene-frontend-craft");
    let agy_scene = h.user_home.join(".gemini/config/skills/scene-frontend-craft");
    for scene_root in [&claude_scene, &codex_scene, &agy_scene] {
        assert!(scene_root.join("SKILL.md").is_file());
        assert!(scene_root.join(".skillscene-managed.json").is_file());
        assert!(scene_root.join("references/react-rules/guide.md").is_file());
        assert!(scene_root.join("references/a11y-checklist/guide.md").is_file());

        // Verify ZERO nested SKILL.md / skill.md inside materialized Tier 1 directory (Codex depth-6 safety)
        for entry in WalkDir::new(scene_root).into_iter().filter_map(|e| e.ok()) {
            if entry.depth() > 1 {
                let fname = entry.file_name().to_string_lossy().to_ascii_lowercase();
                assert_ne!(
                    fname,
                    "skill.md",
                    "Found forbidden nested SKILL.md at {}",
                    entry.path().display()
                );
            }
        }
    }
}

/// Playbook 3: Tier 0-Stub auto-mount + upstream `lib update`
/// + explicit `--mount inline` capability gate (`E_CAPABILITY_VIOLATION`) -> `scene promote --to tier0`
/// + hand-edit conflict (`E_TARGET_CONFLICT`) -> `--force` backup in `kept-copies/`
/// + `compile --check` drift detection -> `undo` atomic rollback -> `scene delete`.
#[test]
fn playbook_3_capability_gate_promote_conflict_force_check_and_undo() {
    let h = Harness::new();

    // 1. Add pure knowledge skill + script/allowed-tools/fork skill (with +x script on Unix)
    let pure_src = h.sources.join("pure-css");
    h.write_skill(
        &pure_src,
        "pure-css",
        "Modern CSS layout and typography patterns.",
        "",
        "Use CSS Grid and logical properties.",
        &[],
    );
    let script_src = h.sources.join("playwright-runner");
    h.write_skill(
        &script_src,
        "playwright-runner",
        "Run Playwright end-to-end tests.",
        "allowed-tools:\n  - Bash\ncontext: fork",
        "Execute scripts/run.sh to run tests.",
        &[("scripts/run.sh", "#!/bin/sh\necho playwright\n")],
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            script_src.join("scripts/run.sh"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }

    assert_eq!(
        h.run_json(&["lib", "add", pure_src.to_str().unwrap()]).0,
        0
    );
    assert_eq!(
        h.run_json(&["lib", "add", script_src.to_str().unwrap()]).0,
        0
    );

    let store_script_md_path = h.ss_home.join("store/playwright-runner/SKILL.md");
    let original_store_script_md = fs::read_to_string(&store_script_md_path).unwrap();

    // 2. Create scene and add both skills under default `--mount auto` (Stub policy)
    assert_eq!(
        h.run_json(&[
            "scene",
            "create",
            "frontend-dev",
            "--description",
            "Frontend CSS layout and visual craft v1."
        ])
        .0,
        0
    );
    assert_eq!(
        h.run_json(&["scene", "add-skill", "frontend-dev", "pure-css"]).0,
        0
    );
    let (code, add_stub, _) = h.run_json(&[
        "scene",
        "add-skill",
        "frontend-dev",
        "playwright-runner",
    ]);
    assert_eq!(code, 0);
    assert_eq!(add_stub["data"]["mount"], "auto");

    // 2b. `scene show` renders live preview with resolved_mount (`inline` vs `stub`)
    let (code, shown, _) = h.run_json(&["scene", "show", "frontend-dev"]);
    assert_eq!(code, 0);
    let preview_members = shown["data"]["preview"]["members"].as_array().unwrap();
    let pw_member = preview_members
        .iter()
        .find(|m| m["skill_id"] == "playwright-runner")
        .unwrap();
    assert_eq!(pw_member["requested_mount"], "auto");
    assert_eq!(pw_member["resolved_mount"], "stub");

    // 2c. Compile under default Stub policy -> succeeds as Tier 0-Stub (native top-level copy + Via scene-...)
    let (code, stub_comp, _) = h.run_json(&["compile", "--target", "claude-code"]);
    assert_eq!(code, 0);
    assert_eq!(stub_comp["ok"], true);

    let claude_scene_dir = h.user_home.join(".claude/skills/scene-frontend-dev");
    let claude_scene_md = claude_scene_dir.join("SKILL.md");
    let claude_stub_dir = h.user_home.join(".claude/skills/playwright-runner");
    let claude_stub_md = claude_stub_dir.join("SKILL.md");

    assert!(claude_stub_md.is_file());
    let stub_md_text = fs::read_to_string(&claude_stub_md).unwrap();
    assert!(stub_md_text.contains("Via scene-frontend-dev"));
    assert!(stub_md_text.contains("allowed-tools:"));
    assert!(stub_md_text.contains("context: fork"));
    assert!(claude_stub_dir.join("scripts/run.sh").is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(claude_stub_dir.join("scripts/run.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_ne!(mode & 0o111, 0, "Tier 0-Stub must preserve +x on scripts");
    }
    let stub_manifest: Value = serde_json::from_str(
        &fs::read_to_string(claude_stub_dir.join(".skillscene-managed.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(stub_manifest["tier"], "tier0_stub");

    // Central store SKILL.md MUST remain byte-for-byte untouched!
    assert_eq!(
        fs::read_to_string(&store_script_md_path).unwrap(),
        original_store_script_md
    );

    // Scene SKILL.md marks `[Native Stub]` and MUST NOT copy stub into `references/`
    let scene_md_text = fs::read_to_string(&claude_scene_md).unwrap();
    assert!(scene_md_text.contains("[Native Stub]"));
    assert!(claude_scene_dir.join("references/pure-css/guide.md").is_file());
    assert!(!claude_scene_dir.join("references/playwright-runner").exists());

    // 2d. `status`, `doctor`, and `audit` accurately report `tier0_stub` without trust warnings
    let (code, st, _) = h.run_json(&["status"]);
    assert_eq!(code, 0);
    assert_eq!(st["data"]["global"]["tier0_stub_count"], 1);
    assert_eq!(
        st["data"]["global"]["host_budgets"][0]["tier0_stub_count"],
        1
    );

    let (code, doc, _) = h.run_json(&["doctor"]);
    assert_eq!(code, 0);
    let doc_findings = doc["data"]["findings"].as_array().unwrap();
    assert!(!doc_findings
        .iter()
        .any(|f| f["code"] == "E_CAPABILITY_VIOLATION"));

    let (code, aud, _) = h.run_json(&["audit", "--days", "30"]);
    assert_eq!(code, 0);
    assert_eq!(aud["data"]["tier0_tier1_static"]["tier0_stub_count"], 1);
    let stub_audit_item = aud["data"]["tier0_tier1_static"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["tier"] == "tier0_stub" && i["id"] == "playwright-runner")
        .expect("tier0_stub item in audit");
    assert_eq!(stub_audit_item["id"], "playwright-runner");

    // 2e. Modify upstream script and run `lib update` -> updates store hash cleanly
    fs::write(
        script_src.join("scripts/run.sh"),
        "#!/bin/sh\necho playwright-v2\n",
    )
    .unwrap();
    let (code, upd, _) = h.run_json(&["lib", "update", "playwright-runner"]);
    assert_eq!(code, 0);
    assert_eq!(upd["data"]["changed"], true);
    let (code, listed, _) = h.run_json(&["lib", "list"]);
    assert_eq!(code, 0);
    let pw_rec = listed["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "playwright-runner")
        .unwrap();
    assert_eq!(pw_rec["risk_level"], "scripts_unreviewed");

    // 2f. Explicit `--mount inline` on a scripted skill STILL hard-blocks with `E_CAPABILITY_VIOLATION`
    assert_eq!(
        h.run_json(&[
            "scene",
            "add-skill",
            "frontend-dev",
            "playwright-runner",
            "--mount",
            "inline"
        ])
        .0,
        0
    );
    let (code, doc_inline, _) = h.run_json(&["doctor"]);
    assert_eq!(code, 0);
    assert!(doc_inline["data"]["findings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["code"] == "E_CAPABILITY_VIOLATION" && f["severity"] == "error"));

    let (code, cap_err, _) = h.run_json(&["compile", "--target", "claude-code"]);
    assert_ne!(code, 0);
    assert_eq!(cap_err["ok"], false);
    assert_eq!(cap_err["errors"][0]["code"], "E_CAPABILITY_VIOLATION");

    // 3. Promote playwright-runner to Tier 0 -> removes from scene and adds to direct
    let (code, promoted, _) = h.run_json(&[
        "scene",
        "promote",
        "playwright-runner",
        "--to",
        "tier0",
        "--reason",
        "has-scripts",
    ]);
    assert_eq!(code, 0);
    assert_eq!(promoted["data"]["removed_from_scenes"][0], "frontend-dev");

    // 4. Now compile succeeds with full Tier 0 + pure-knowledge Tier 1
    let (code, comp1, _) = h.run_json(&["compile", "--target", "claude-code"]);
    assert_eq!(code, 0);
    assert_eq!(comp1["ok"], true);
    assert!(claude_scene_md.is_file());
    assert!(claude_stub_md.is_file());
    assert!(!fs::read_to_string(&claude_stub_md)
        .unwrap()
        .contains("Via scene-frontend-dev"));

    // 5. `compile --check` passes when in sync
    let (code, chk_ok, _) = h.run_json(&["compile", "--target", "claude-code", "--check"]);
    assert_eq!(code, 0);
    assert_eq!(chk_ok["ok"], true);
    assert_eq!(chk_ok["data"]["in_sync"], true);

    // 6. Hand-edit deployed Tier 1 SKILL.md -> `--check` reports drift AND compile hits E_TARGET_CONFLICT
    let mut edited = fs::read_to_string(&claude_scene_md).unwrap();
    edited.push_str("\n<!-- hand modified by user -->\n");
    fs::write(&claude_scene_md, edited).unwrap();

    let (code, chk_drift, _) = h.run_json(&["compile", "--target", "claude-code", "--check"]);
    assert_ne!(code, 0);
    assert_eq!(chk_drift["ok"], false);
    assert_eq!(chk_drift["data"]["in_sync"], false);
    assert!(!chk_drift["data"]["drift"].as_array().unwrap().is_empty());

    let (code, conflict, _) = h.run_json(&["compile", "--target", "claude-code"]);
    assert_ne!(code, 0);
    assert_eq!(conflict["ok"], false);
    assert_eq!(conflict["errors"][0]["code"], "E_TARGET_CONFLICT");

    // 7. Re-run with `--force` -> succeeds and creates backup in kept-copies/
    let (code, forced, _) = h.run_json(&["compile", "--target", "claude-code", "--force"]);
    assert_eq!(code, 0);
    assert_eq!(forced["ok"], true);
    let kept = forced["data"]["kept_copies"].as_array().unwrap();
    assert_eq!(kept.len(), 1);
    let backup_path = PathBuf::from(kept[0]["backup_path"].as_str().unwrap());
    assert!(backup_path.is_dir());
    assert!(backup_path.join("SKILL.md").is_file());

    // 8. Edit scene description and recompile, then verify `undo` rolls back both config and disk!
    assert_eq!(
        h.run_json(&[
            "scene",
            "edit",
            "frontend-dev",
            "--description",
            "Frontend CSS layout and visual craft v2."
        ])
        .0,
        0
    );
    assert_eq!(h.run_json(&["compile", "--target", "claude-code"]).0, 0);
    assert!(fs::read_to_string(&claude_scene_md)
        .unwrap()
        .contains("visual craft v2."));

    let (code, snaps, _) = h.run_json(&["snapshots"]);
    assert_eq!(code, 0);
    assert!(snaps["data"].as_array().unwrap().len() >= 2);

    let (code, undone, _) = h.run_json(&["undo"]);
    assert_eq!(code, 0);
    assert_eq!(undone["ok"], true);
    let restored_md = fs::read_to_string(&claude_scene_md).unwrap();
    assert!(restored_md.contains("visual craft v1."));
    assert!(!restored_md.contains("visual craft v2."));

    // 9. `scene delete` removes scene cleanly and records snapshot
    let (code, deleted, _) = h.run_json(&["scene", "delete", "frontend-dev"]);
    assert_eq!(code, 0);
    assert_eq!(deleted["data"]["scene_id"], "frontend-dev");
    assert!(deleted["data"]["snapshot_id"].as_str().is_some());
    assert_eq!(h.run_json(&["compile", "--target", "claude-code"]).0, 0);
    assert!(!claude_scene_dir.exists());
}

/// Playbook 4: Tier 2 `find` (FTS5 + Chinese fallback) + `load` + `load --resource` (with `../` guard)
/// + `status` / `doctor` / honest split `audit --json` + `bridge install --with-meta-skill`.
#[test]
fn playbook_4_find_load_resource_guard_inspect_audit_and_bridge() {
    let h = Harness::new();

    let next_src = h.sources.join("nextjs-app-router");
    h.write_skill(
        &next_src,
        "nextjs-app-router",
        "NextJsAppRouter server components, streaming, and route handlers.",
        "",
        "Use Server Components by default.",
        &[("references/routing.md", "# App Router Checklist\nPrefer layouts.")],
    );

    let cn_src = h.sources.join("cn-design-doc");
    h.write_skill(
        &cn_src,
        "cn-design-doc",
        "撰写技术架构评审文档与分布式系统容灾设计规范。",
        "",
        "包含可观测性与降级检查清单。",
        &[],
    );

    let t0_src = h.sources.join("git-helper");
    h.write_skill(
        &t0_src,
        "git-helper",
        "Conventional commits and PR workflows.",
        "",
        "Keep commits atomic.",
        &[],
    );

    assert_eq!(h.run_json(&["lib", "add", next_src.to_str().unwrap()]).0, 0);
    assert_eq!(h.run_json(&["lib", "add", cn_src.to_str().unwrap()]).0, 0);
    assert_eq!(h.run_json(&["lib", "add", t0_src.to_str().unwrap()]).0, 0);

    // Promote git-helper to Tier 0 and create two overlapping scenes (one > 256B for Codex budget warning)
    assert_eq!(
        h.run_json(&["scene", "promote", "git-helper", "--to", "tier0"])
            .0,
        0
    );
    let long_desc = "Frontend React styling typography components layout accessibility performance optimization audit guidelines checklist for modern web applications and responsive design systems with extensive detail exceeding two hundred fifty six bytes so codex grouped catalog warns cleanly.";
    assert!(long_desc.len() > 256);
    assert_eq!(
        h.run_json(&["scene", "create", "ui-alpha", "--description", long_desc])
            .0,
        0
    );
    assert_eq!(
        h.run_json(&[
            "scene",
            "create",
            "ui-beta",
            "--description",
            "Frontend React styling typography components layout accessibility design systems"
        ])
        .0,
        0
    );

    // 1. Tier 2 `find` (English FTS5 + Chinese LIKE fallback)
    let (code, en_hits, _) = h.run_json(&["find", "app router", "--limit", "5"]);
    assert_eq!(code, 0);
    assert_eq!(en_hits["data"][0]["id"], "nextjs-app-router");
    assert_eq!(en_hits["data"][0]["match_source"], "fts5");

    let (code, cn_hits, _) = h.run_json(&["find", "架构评审", "--limit", "5"]);
    assert_eq!(code, 0);
    assert_eq!(cn_hits["data"][0]["id"], "cn-design-doc");
    assert_eq!(cn_hits["data"][0]["match_source"], "like");

    // 2. Tier 2 `load` + `load --resource` + `../` traversal rejection
    let (code, loaded, _) = h.run_json(&["load", "nextjs-app-router"]);
    assert_eq!(code, 0);
    assert_eq!(loaded["data"]["kind"], "skill");
    assert!(loaded["data"]["instructions"]
        .as_str()
        .unwrap()
        .contains("SKILL_ROOT:"));

    let (code, res, _) = h.run_json(&[
        "load",
        "nextjs-app-router",
        "--resource",
        "references/routing.md",
    ]);
    assert_eq!(code, 0);
    assert_eq!(res["data"]["kind"], "resource");
    assert!(res["data"]["content"]
        .as_str()
        .unwrap()
        .contains("App Router Checklist"));

    let (code, traversal_err, _) = h.run_json(&[
        "load",
        "nextjs-app-router",
        "--resource",
        "../outside-secret.txt",
    ]);
    assert_ne!(code, 0);
    assert_eq!(traversal_err["ok"], false);
    assert_eq!(traversal_err["errors"][0]["code"], "E_CAPABILITY_VIOLATION");

    // 3. `status --json`
    let (code, status, _) = h.run_json(&["status"]);
    assert_eq!(code, 0);
    assert_eq!(status["data"]["library_total"], 3);
    assert!(!status["data"]["global"]["host_budgets"]
        .as_array()
        .unwrap()
        .is_empty());

    // 4. `doctor --json` catches missing bridge, Codex >256B budget warning, and trigger overlap
    let (code, doc, _) = h.run_json(&["doctor"]);
    assert_eq!(code, 0);
    let findings = doc["data"]["findings"].as_array().unwrap();
    assert!(findings.iter().any(|f| f["category"] == "bridge"));
    assert!(findings.iter().any(|f| f["category"] == "codex_budget"));
    assert!(findings.iter().any(|f| f["category"] == "trigger_overlap"));

    // 5. `audit --days 30 --json` strictly separates exact Tier 2 telemetry from static Tier 0/1 health
    let (code, audit, _) = h.run_json(&["audit", "--days", "30"]);
    assert_eq!(code, 0);
    assert_eq!(
        audit["data"]["tier2_observed"]["observability"],
        "exact_cli_telemetry"
    );
    let loads = audit["data"]["tier2_observed"]["loads"].as_array().unwrap();
    let next_stat = loads
        .iter()
        .find(|s| s["skill_id"] == "nextjs-app-router")
        .expect("nextjs-app-router load stat");
    assert_eq!(next_stat["load_count"], 1);
    assert_eq!(next_stat["resource_load_count"], 1);

    assert_eq!(
        audit["data"]["tier0_tier1_static"]["observability"],
        "static_health_only"
    );
    assert!(audit["data"]["tier0_tier1_static"]["disclaimer"]
        .as_str()
        .unwrap()
        .contains("NOT fabricated"));

    // 6. `bridge install --with-meta-skill --promote-meta-skill` & `bridge status`
    let (code, br_inst, _) = h.run_json(&[
        "bridge",
        "install",
        "--with-meta-skill",
        "--promote-meta-skill",
    ]);
    assert_eq!(code, 0);
    assert_eq!(br_inst["data"]["meta_skill_installed"], true);
    assert_eq!(br_inst["data"]["meta_skill_promoted"], true);
    assert!(h.ss_home.join("bin/skillscene").is_file());
    assert!(h.ss_home.join("bin/.version").is_file());

    let (code, br_stat, _) = h.run_json(&["bridge", "status"]);
    assert_eq!(code, 0);
    assert_eq!(br_stat["data"]["bridge"]["status"], "up_to_date");
    assert_eq!(br_stat["data"]["meta_skill_installed"], true);
    assert_eq!(br_stat["data"]["meta_skill_in_global_direct"], true);
}

/// Playbook 5: Upstream `lib update` held-back removals guard (`E_HELD_BACK_REMOVALS` -> `--allow-removals`),
/// `scene demote`, `clean`, and strict JSON errors.
#[test]
fn playbook_5_update_held_back_removals_demote_clean_and_json_errors() {
    let h = Harness::new();

    // 1. Local git upstream repo to test `lib add` + `lib update` held-back removals
    let upstream = h.sources.join("upstream-skill");
    h.write_skill(
        &upstream,
        "git-tracked-skill",
        "Upstream tracked skill v1.",
        "",
        "Keep both docs.",
        &[
            ("references/keep.md", "keep v1"),
            ("references/old.md", "will be deleted upstream"),
        ],
    );
    run_git(&upstream, &["init"]);
    run_git(&upstream, &["add", "."]);
    run_git(&upstream, &["commit", "-m", "v1"]);

    let git_url = format!("file://{}", upstream.display());
    let (code, added, _) = h.run_json(&["lib", "add", &git_url]);
    assert_eq!(code, 0);
    assert_eq!(added["data"]["record"]["id"], "git-tracked-skill");

    // Upstream deletes references/old.md
    fs::remove_file(upstream.join("references/old.md")).unwrap();
    fs::write(upstream.join("references/keep.md"), "keep v2").unwrap();
    run_git(&upstream, &["add", "-A"]);
    run_git(&upstream, &["commit", "-m", "v2 removes old.md"]);

    let (code, held, _) = h.run_json(&["lib", "update", "git-tracked-skill"]);
    assert_ne!(code, 0);
    assert_eq!(held["ok"], false);
    assert_eq!(held["errors"][0]["code"], "E_HELD_BACK_REMOVALS");

    let (code, updated, _) = h.run_json(&[
        "lib",
        "update",
        "git-tracked-skill",
        "--allow-removals",
    ]);
    assert_eq!(code, 0);
    assert_eq!(updated["ok"], true);
    assert_eq!(updated["data"]["changed"], true);

    // 2. Target claude-code -> promote -> compile -> demote (--no-sync) -> clean
    assert_eq!(
        h.run_json(&["--no-sync", "tools", "set-targets", "claude-code"])
            .0,
        0
    );
    assert_eq!(
        h.run_json(&["scene", "promote", "git-tracked-skill", "--to", "tier0"])
            .0,
        0
    );
    assert!(h
        .user_home
        .join(".claude/skills/git-tracked-skill/SKILL.md")
        .is_file());

    // Demote to Tier 2 (deferring sync with `--no-sync` so `clean` exercises disk removal)
    let (code, demoted, _) = h.run_json(&[
        "scene",
        "demote",
        "git-tracked-skill",
        "--to",
        "tier2",
        "--no-sync",
    ]);
    assert_eq!(code, 0);
    assert_eq!(demoted["data"]["removed_from_direct"], true);

    let (code, cleaned, _) = h.run_json(&["clean", "--target", "claude-code"]);
    assert_eq!(code, 0);
    assert_eq!(cleaned["data"]["removed"].as_array().unwrap().len(), 1);
    assert!(!h
        .user_home
        .join(".claude/skills/git-tracked-skill")
        .exists());

    // 3. Invalid CLI arguments under `--json` MUST still output valid JsonEnvelope on stdout
    let (code, bad_args, _) = h.run_json(&["scene", "create", "only-id-missing-desc"]);
    assert_ne!(code, 0);
    assert_eq!(bad_args["ok"], false);
    assert_eq!(bad_args["errors"][0]["code"], "E_INVALID_CONFIG");
}

/// Playbook 6: Full Takeover mode (`compile --takeover --dry-run` / `--takeover --shared`)
/// preserving `.system`, cleaning legacy `.skills-manager` symlinks + `~/.agents/skills/`,
/// backing up unmanaged dirs to `kept-copies/takeover-...`, AND `lib remove --prune-refs`.
#[test]
fn playbook_6_takeover_and_lib_remove_prune_refs() {
    let h = Harness::new();

    // 1. Install two clean skills into central store and declare global + project config
    let keep_src = h.sources.join("keep-skill");
    h.write_skill(
        &keep_src,
        "keep-skill",
        "Core skill retained across takeover.",
        "",
        "Stay concise.",
        &[],
    );
    let prune_src = h.sources.join("retire-skill");
    h.write_skill(
        &prune_src,
        "retire-skill",
        "Skill to be removed with --prune-refs.",
        "",
        "Soon retired.",
        &[],
    );
    assert_eq!(h.run_json(&["lib", "add", keep_src.to_str().unwrap()]).0, 0);
    assert_eq!(
        h.run_json(&["lib", "add", prune_src.to_str().unwrap()]).0,
        0
    );

    assert_eq!(
        h.run_json(&[
            "scene",
            "create",
            "core-pack",
            "--description",
            "Core workspace guidelines."
        ])
        .0,
        0
    );
    assert_eq!(
        h.run_json(&["scene", "add-skill", "core-pack", "keep-skill"]).0,
        0
    );
    assert_eq!(
        h.run_json(&["scene", "add-skill", "core-pack", "retire-skill"])
            .0,
        0
    );
    assert_eq!(
        h.run_json(&["scene", "promote", "retire-skill", "--to", "tier0"])
            .0,
        0
    );
    // Also put `retire-skill` back into a second scene to test full prune
    assert_eq!(
        h.run_json(&[
            "scene",
            "create",
            "extra-pack",
            "--description",
            "Extra guidelines."
        ])
        .0,
        0
    );
    assert_eq!(
        h.run_json(&["scene", "add-skill", "extra-pack", "retire-skill"])
            .0,
        0
    );

    // 2. Seed fake `~/.codex/skills/` (with protected `.system/`, legacy `.skills-manager` symlink, unmanaged dir)
    //    and `~/.agents/skills/` (legacy symlink + unmanaged dir)
    let codex_skills = h.user_home.join(".codex/skills");
    let agents_skills = h.user_home.join(".agents/skills");
    let fake_legacy_store = h.user_home.join(".skills-manager/skills/legacy-one");
    h.write_skill(
        &fake_legacy_store,
        "legacy-one",
        "Old skills-manager skill.",
        "",
        "Old body.",
        &[],
    );

    let dot_system = codex_skills.join(".system");
    fs::create_dir_all(&dot_system).unwrap();
    fs::write(dot_system.join("builtin.md"), "CODEX SYSTEM BUILTIN").unwrap();

    let unmanaged_codex = codex_skills.join("hand-crafted-skill");
    h.write_skill(
        &unmanaged_codex,
        "hand-crafted-skill",
        "Unmanaged local skill.",
        "",
        "Custom notes.",
        &[],
    );

    let unmanaged_agents = agents_skills.join("old-shared-dir");
    h.write_skill(
        &unmanaged_agents,
        "old-shared-dir",
        "Old shared skill dir.",
        "",
        "Shared notes.",
        &[],
    );

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&fake_legacy_store, codex_skills.join("legacy-one")).unwrap();
        std::os::unix::fs::symlink(&fake_legacy_store, agents_skills.join("legacy-shared"))
            .unwrap();
    }

    // 3. `compile --takeover --dry-run --json` predicts removals with ZERO disk deletion
    let (code, dry, _) = h.run_json(&["compile", "--target", "codex", "--takeover", "--dry-run"]);
    assert_eq!(code, 0);
    assert_eq!(dry["ok"], true);
    let planned = dry["data"]["takeover_removed"].as_array().unwrap();
    assert!(planned.iter().any(|e| e["entry_name"] == "hand-crafted-skill"));
    assert!(planned.iter().any(|e| e["entry_name"] == "old-shared-dir"));
    assert!(!planned.iter().any(|e| e["entry_name"] == ".system"));
    assert!(unmanaged_codex.is_dir());
    assert!(unmanaged_agents.is_dir());
    assert!(dot_system.join("builtin.md").is_file());

    // 4. `compile --takeover` WITHOUT `--shared` MUST fail with E_SHARED_DIR_IMPACT
    let (code, no_shared, _) = h.run_json(&["compile", "--target", "codex", "--takeover"]);
    assert_ne!(code, 0);
    assert_eq!(no_shared["ok"], false);
    assert_eq!(no_shared["errors"][0]["code"], "E_SHARED_DIR_IMPACT");
    assert!(unmanaged_codex.is_dir());
    assert!(unmanaged_agents.is_dir());

    // 5. `compile --takeover --shared --json` takes over cleanly, backs up real dirs, preserves `.system`
    let (code, applied, _) = h.run_json(&["compile", "--target", "codex", "--takeover", "--shared"]);
    assert_eq!(code, 0);
    assert_eq!(applied["ok"], true);
    let removed = applied["data"]["takeover_removed"].as_array().unwrap();

    // Unmanaged real directories removed and backed up under `kept-copies/takeover-...`
    assert!(!unmanaged_codex.exists());
    assert!(!unmanaged_agents.exists());
    let backed_up = removed
        .iter()
        .find(|e| e["entry_name"] == "hand-crafted-skill")
        .expect("hand-crafted-skill takeover record");
    let backup_path = PathBuf::from(backed_up["backup_path"].as_str().unwrap());
    assert!(backup_path.to_string_lossy().contains("kept-copies"));
    assert!(backup_path.to_string_lossy().contains("takeover-"));
    assert!(backup_path.join("SKILL.md").is_file());

    #[cfg(unix)]
    {
        assert!(fs::symlink_metadata(codex_skills.join("legacy-one")).is_err());
        assert!(fs::symlink_metadata(agents_skills.join("legacy-shared")).is_err());
        // Legacy `.skills-manager` link triggers deactivation warning
        assert!(applied["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap_or("").contains(".skills-manager")));
    }

    // `.system` MUST be 100% untouched!
    assert_eq!(
        fs::read_to_string(dot_system.join("builtin.md")).unwrap(),
        "CODEX SYSTEM BUILTIN"
    );
    assert!(codex_skills.join("scene-core-pack/SKILL.md").is_file());

    // 6. `lib remove --prune-refs` cleans both direct and scene references cleanly
    let (code, pruned, _) = h.run_json(&["lib", "remove", "retire-skill", "--prune-refs", "--no-sync"]);
    assert_eq!(code, 0);
    assert_eq!(pruned["ok"], true);
    assert_eq!(pruned["data"]["removed"], "retire-skill");
    assert!(pruned["data"]["snapshot_id"].as_str().is_some());
    assert_eq!(pruned["data"]["pruned_from"]["direct"], true);
    assert_eq!(
        pruned["data"]["pruned_from"]["scenes"],
        serde_json::json!(["extra-pack"])
    );
    assert!(pruned["next_actions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a == "skillscene compile --dry-run"));

    // Immediate full compile MUST succeed cleanly with zero dangling-skill errors!
    let (code, post_prune_compile, _) = h.run_json(&["compile", "--target", "claude-code"]);
    assert_eq!(code, 0);
    assert_eq!(post_prune_compile["ok"], true);
}

/// Playbook 7: Local-only skill notes (`lib note <id> [text] [--clear]`):
/// writes to SQLite without touching disk `SKILL.md` or `content_sha256`,
/// appears in `lib list` (JSON + human preview), survives upstream `lib update`, and clears cleanly.
#[test]
fn playbook_7_lib_local_skill_notes() {
    let h = Harness::new();

    // 1. Seed a local Git repo skill so we can verify notes survive `lib update`
    let upstream = h.sources.join("note-skill-repo");
    h.write_skill(
        &upstream,
        "api-audit",
        "REST API design and backward-compatibility audit guide.",
        "",
        "Check pagination and error contracts v1.",
        &[],
    );
    run_git(&upstream, &["init"]);
    run_git(&upstream, &["add", "."]);
    run_git(&upstream, &["commit", "-m", "v1"]);

    let git_url = format!("file://{}", upstream.display());
    assert_eq!(h.run_json(&["lib", "add", &git_url]).0, 0);

    let store_skill_md = h.ss_home.join("store/api-audit/SKILL.md");
    let orig_skill_md = fs::read_to_string(&store_skill_md).unwrap();

    let (code, list_before, _) = h.run_json(&["lib", "list"]);
    assert_eq!(code, 0);
    let orig_sha = list_before["data"][0]["content_sha256"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(list_before["data"][0].get("note").is_none());

    // 2. Read-only `lib note api-audit` before setting -> note is null
    let (code, empty_note, _) = h.run_json(&["lib", "note", "api-audit"]);
    assert_eq!(code, 0);
    assert_eq!(empty_note["ok"], true);
    assert_eq!(empty_note["data"]["skill_id"], "api-audit");
    assert!(empty_note["data"]["note"].is_null());

    // 3. Set a local note -> verify JSON response & read-only getter
    let note_text = "公司内部要求：所有分页接口必须使用游标分页，禁止 offset。";
    let (code, set_res, _) = h.run_json(&["lib", "note", "api-audit", note_text]);
    assert_eq!(code, 0);
    assert_eq!(set_res["ok"], true);
    assert_eq!(set_res["data"]["note"], note_text);
    assert_eq!(set_res["data"]["cleared"], false);
    assert!(set_res["data"]["updated_at"].as_str().is_some());

    let (code, got_res, _) = h.run_json(&["lib", "note", "api-audit"]);
    assert_eq!(code, 0);
    assert_eq!(got_res["data"]["note"], note_text);

    // 4. `lib list --json` includes `note` & `note_updated_at`, human output prints preview,
    //    AND disk `SKILL.md` + `content_sha256` are 100% untouched!
    let (code, list_with_note, _) = h.run_json(&["lib", "list"]);
    assert_eq!(code, 0);
    assert_eq!(list_with_note["data"][0]["note"], note_text);
    assert!(list_with_note["data"][0]["note_updated_at"]
        .as_str()
        .is_some());
    assert_eq!(list_with_note["data"][0]["content_sha256"], orig_sha);
    assert_eq!(fs::read_to_string(&store_skill_md).unwrap(), orig_skill_md);

    let (code, human_list, _) = h.run_raw(&["lib", "list"]);
    assert_eq!(code, 0);
    assert!(
        human_list.contains("note: 公司内部要求"),
        "Expected compact note preview in human lib list, got:\n{human_list}"
    );

    // 5. Upstream `lib update` updates SKILL.md while preserving the user's local note!
    h.write_skill(
        &upstream,
        "api-audit",
        "REST API design and backward-compatibility audit guide.",
        "",
        "Check pagination, idempotency, and error contracts v2.",
        &[],
    );
    run_git(&upstream, &["add", "."]);
    run_git(&upstream, &["commit", "-m", "v2"]);

    let (code, upd, _) = h.run_json(&["lib", "update", "api-audit"]);
    assert_eq!(code, 0);
    assert_eq!(upd["data"]["changed"], true);

    let (code, after_upd_note, _) = h.run_json(&["lib", "note", "api-audit"]);
    assert_eq!(code, 0);
    assert_eq!(after_upd_note["data"]["note"], note_text);

    // 6. Clear note via `--clear` -> note removed and omitted from `lib list --json`
    let (code, cleared, _) = h.run_json(&["lib", "note", "api-audit", "--clear"]);
    assert_eq!(code, 0);
    assert_eq!(cleared["data"]["cleared"], true);
    assert!(cleared["data"]["note"].is_null());

    let (code, list_cleared, _) = h.run_json(&["lib", "list"]);
    assert_eq!(code, 0);
    assert!(list_cleared["data"][0].get("note").is_none());

    // 7. Unknown skill returns E_NOT_FOUND
    let (code, missing_err, _) = h.run_json(&["lib", "note", "does-not-exist"]);
    assert_ne!(code, 0);
    assert_eq!(missing_err["ok"], false);
    assert_eq!(missing_err["errors"][0]["code"], "E_NOT_FOUND");
}

/// Playbook 8: 57-tool registry, local auto-detection (no false positive on empty ~/.agents),
/// custom tool registration (`--no-symlink`), `tools set-targets` (with alias normalization),
/// full compile + scan + clean + `remove-custom`.
#[test]
fn playbook_8_tools_registry_detect_custom_and_targets() {
    let h = Harness::new();

    // 1. `tools list --json` returns >= 56 built-in tools (50 Coding + 7 Assistant = 57)
    let (code, all_tools, _) = h.run_json(&["tools", "list"]);
    assert_eq!(code, 0);
    assert!(all_tools["data"]["builtin_total"].as_u64().unwrap() >= 56);
    assert_eq!(all_tools["data"]["total"].as_u64().unwrap(), 57);

    // Filter by category=assistant -> exactly 7 personal assistant (Lobster) tools
    let (code, assistants, _) = h.run_json(&["tools", "list", "--category", "assistant"]);
    assert_eq!(code, 0);
    assert_eq!(assistants["data"]["total"].as_u64().unwrap(), 7);

    // 2. Empty `~/.agents/skills/` MUST NOT trigger false-positive detections
    fs::create_dir_all(h.user_home.join(".agents/skills")).unwrap();
    let (code, det_empty, _) = h.run_json(&["tools", "detect"]);
    assert_eq!(code, 0);
    assert_eq!(det_empty["data"]["total"].as_u64().unwrap(), 0);

    // Create real footprints for Antigravity, OpenCode, and Hermes -> exact 3 detected (NOT gemini-cli!)
    fs::create_dir_all(h.user_home.join(".gemini/antigravity")).unwrap();
    fs::create_dir_all(h.user_home.join(".config/opencode")).unwrap();
    fs::create_dir_all(h.user_home.join(".hermes")).unwrap();

    let (code, det_real, _) = h.run_json(&["tools", "detect"]);
    assert_eq!(code, 0);
    let det_keys: Vec<&str> = det_real["data"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["key"].as_str())
        .collect();
    assert_eq!(det_keys, vec!["antigravity", "opencode", "hermes"]);

    // 3. Register a custom tool with `--no-symlink`
    let (code, added, _) = h.run_json(&[
        "tools",
        "add-custom",
        "my_lab_bot",
        "--name",
        "My Lab Bot",
        "--global-dir",
        ".my-lab-bot/skills",
        "--no-symlink",
    ]);
    assert_eq!(code, 0);
    assert_eq!(added["data"]["key"], "my-lab-bot");
    assert_eq!(added["data"]["tool"]["supports_symlink"], false);
    assert!(added["data"]["snapshot_id"].as_str().is_some());

    // Attempting to shadow a built-in tool key fails cleanly with E_INVALID_CONFIG
    let (code, shadow_err, _) = h.run_json(&[
        "tools",
        "add-custom",
        "cursor",
        "--name",
        "Fake",
        "--global-dir",
        ".fake/skills",
    ]);
    assert_ne!(code, 0);
    assert_eq!(shadow_err["errors"][0]["code"], "E_INVALID_CONFIG");

    // 4. `tools set-targets` accepts aliases (`claude_code`, `cursor`, `windsurf`) + custom tool
    let (code, set_res, _) = h.run_json(&[
        "tools",
        "set-targets",
        "claude_code",
        "cursor",
        "windsurf",
        "my-lab-bot",
    ]);
    assert_eq!(code, 0);
    let active: Vec<&str> = set_res["data"]["targets"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(
        active,
        vec!["claude-code", "grok-build", "devin-local", "my-lab-bot"]
    );

    // 5. Add a skill, promote to global Tier 0, compile -> verify custom tool gets Copy & Windsurf/Claude get deployed
    let src = h.sources.join("lab-guide");
    h.write_skill(
        &src,
        "lab-guide",
        "Lab automation standards.",
        "",
        "Run deterministic checks.",
        &[],
    );
    assert_eq!(h.run_json(&["lib", "add", src.to_str().unwrap()]).0, 0);
    assert_eq!(
        h.run_json(&["scene", "promote", "lab-guide", "--to", "tier0"])
            .0,
        0
    );
    let (code, comp, _) = h.run_json(&["compile"]);
    assert_eq!(code, 0);
    assert_eq!(comp["data"]["in_sync"], true);

    let lab_deployed = h.user_home.join(".my-lab-bot/skills/lab-guide");
    assert!(lab_deployed.join("SKILL.md").is_file());
    assert!(
        !fs::symlink_metadata(&lab_deployed)
            .unwrap()
            .file_type()
            .is_symlink(),
        "custom tool with --no-symlink must deploy as physical copy"
    );
    assert!(h
        .user_home
        .join(".codeium/windsurf/skills/lab-guide/SKILL.md")
        .is_file());

    // 6. `lib scan` discovers skills inside custom tool dir & recursive Hermes category subdir
    h.write_skill(
        &h.user_home.join(".hermes/skills/ops/k8s-helper"),
        "k8s-helper",
        "Kubernetes triage guide.",
        "",
        "Check pod events.",
        &[],
    );
    let (code, scanned, _) = h.run_json(&["lib", "scan"]);
    assert_eq!(code, 0);
    assert!(scanned["data"]["discovered"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["suggested_id"] == "k8s-helper"));

    // 7. `tools remove-custom` cleans up custom tool and removes it from global defaults.targets
    let (code, removed, _) = h.run_json(&["tools", "remove-custom", "my-lab-bot"]);
    assert_eq!(code, 0);
    assert_eq!(removed["data"]["removed"], "my-lab-bot");
    assert_eq!(removed["data"]["removed_from_global_targets"], true);
}

/// Playbook 9: One-step `skillscene init` auto-detects installed AI tools, installs the binary,
/// deploys the bundled `skillscene` skill directly to detected tool directories, supports
/// `--no-skill --no-sync` (for skills.sh bootstrapper), and cleanly migrates legacy `manage-skillscene`.
#[test]
fn playbook_9_init_auto_detects_deploys_skillscene_and_migrates_legacy() {
    let h = Harness::new();

    // Simulate Claude Code + Cursor installed under isolated user_home
    fs::create_dir_all(h.user_home.join(".claude")).unwrap();
    fs::create_dir_all(h.user_home.join(".cursor")).unwrap();

    // 1. Fresh `skillscene init --lang zh-CN`
    let (code, init_out, stderr) = h.run_json(&["init", "--lang", "zh-CN"]);
    assert_eq!(code, 0, "init failed: {stderr}");
    assert_eq!(init_out["ok"], true);
    assert_eq!(init_out["data"]["fresh_config"], true);
    assert_eq!(init_out["data"]["skill_id"], "skillscene");
    assert_eq!(init_out["data"]["skill_lang"], "zh-CN");
    assert_eq!(init_out["data"]["skill_installed"], true);
    assert_eq!(init_out["data"]["synced"], true);
    assert_eq!(
        init_out["data"]["deployed_paths"].as_array().unwrap().len(),
        2
    );

    assert!(h.ss_home.join("bin/skillscene").is_file());
    assert!(h.ss_home.join("store/skillscene/SKILL.md").is_file());
    let claude_deployed = h.user_home.join(".claude/skills/skillscene/SKILL.md");
    let cursor_deployed = h.user_home.join(".cursor/skills/skillscene/SKILL.md");
    assert!(
        claude_deployed.is_file(),
        "init should immediately deploy skillscene into ~/.claude/skills/skillscene/"
    );
    assert!(
        cursor_deployed.is_file(),
        "init should immediately deploy skillscene into ~/.cursor/skills/skillscene/"
    );
    let deployed_body = fs::read_to_string(&claude_deployed).unwrap();
    assert!(deployed_body.contains("简体中文"));

    // Verify bundled `skillscene` is recorded as `source_type = "bundled"` and `lib update` produces ZERO warnings
    let (code, listed, _) = h.run_json(&["lib", "list"]);
    assert_eq!(code, 0);
    let ss_rec = listed["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "skillscene")
        .expect("skillscene record listed");
    assert_eq!(ss_rec["source_type"], "bundled");

    let (code, upd_all, upd_stderr) = h.run_json(&["lib", "update"]);
    assert_eq!(code, 0, "lib update failed: {upd_stderr}");
    assert!(
        upd_all["warnings"].as_array().unwrap().is_empty(),
        "bundled skillscene must not trigger E_NOT_FOUND warning during lib update: {:?}",
        upd_all["warnings"]
    );

    // 2. Legacy `manage-skillscene` migration: simulate an older installation and re-run `init`
    let h2 = Harness::new();
    fs::create_dir_all(h2.user_home.join(".claude")).unwrap();
    let legacy_src = h2.sources.join("manage-skillscene");
    h2.write_skill(
        &legacy_src,
        "manage-skillscene",
        "Legacy management skill.",
        "",
        "Old body.",
        &[],
    );
    assert_eq!(
        h2.run_json(&["lib", "add", legacy_src.to_str().unwrap()]).0,
        0
    );
    assert_eq!(
        h2.run_json(&["tools", "set-targets", "claude-code"]).0,
        0
    );
    assert_eq!(
        h2.run_json(&["scene", "promote", "manage-skillscene", "--to", "tier0"])
            .0,
        0
    );
    assert_eq!(h2.run_json(&["compile"]).0, 0);
    assert!(h2
        .user_home
        .join(".claude/skills/manage-skillscene/SKILL.md")
        .is_file());

    let (code, mig_out, stderr) = h2.run_json(&["init", "--lang", "en"]);
    assert_eq!(code, 0, "migration init failed: {stderr}");
    assert_eq!(mig_out["data"]["migrated_legacy_skill"], true);
    assert_eq!(mig_out["data"]["synced"], true);
    assert!(
        !h2.ss_home.join("store/manage-skillscene").exists(),
        "legacy manage-skillscene store dir should be removed"
    );
    assert!(
        !h2.user_home.join(".claude/skills/manage-skillscene").exists(),
        "legacy deployed manage-skillscene should be cleaned on sync"
    );
    assert!(h2
        .user_home
        .join(".claude/skills/skillscene/SKILL.md")
        .is_file());

    // 3. `--no-skill --no-sync` (used by skills.sh bootstrap script) installs CLI without deploying skill
    let h3 = Harness::new();
    fs::create_dir_all(h3.user_home.join(".claude")).unwrap();
    let (code, no_sk, stderr) = h3.run_json(&["init", "--no-skill", "--no-sync"]);
    assert_eq!(code, 0, "no-skill init failed: {stderr}");
    assert_eq!(no_sk["data"]["skill_installed"], false);
    assert_eq!(no_sk["data"]["synced"], false);
    assert!(h3.ss_home.join("bin/skillscene").is_file());
    assert!(!h3.ss_home.join("store/skillscene").exists());
    assert!(!h3.user_home.join(".claude/skills/skillscene").exists());
}

/// Playbook 10: Unified CLI auto-sync behavior (always on by default), `--no-sync` /
/// `SKILLSCENE_NO_SYNC=1` escape hatches, immediate sync on `lib update`, `scene *`,
/// `tools set-targets`, `bridge set-lang`, `settings --update-mode`,
/// AND anti-clobber conflict protection without silently overwriting hand-edited host directories.
#[test]
fn playbook_10_cli_auto_sync_settings_escape_hatch_and_conflict_guard() {
    let h = Harness::new();

    // 1. `settings` defaults to `update_mode = "notify"` (and auto-sync is always enabled unless `--no-sync`)
    let (code, cfg_default, stderr) = h.run_json(&["settings"]);
    assert_eq!(code, 0, "settings failed: {stderr}");
    assert_eq!(cfg_default["ok"], true);
    assert_eq!(cfg_default["data"]["update_mode"], "notify");
    assert!(cfg_default["data"].get("auto_sync").is_none());

    // Restrict global targets to claude-code + antigravity (Copy on macOS/Linux auto)
    let (code, set_targets, _) = h.run_json(&[
        "tools",
        "set-targets",
        "claude-code",
        "antigravity",
    ]);
    assert_eq!(code, 0);
    assert_eq!(set_targets["data"]["auto_synced"], true);

    // 2. Adding a Tier 2 (unmounted) skill does NOT deploy anything yet
    let upstream = h.sources.join("auto-sync-skill");
    h.write_skill(
        &upstream,
        "auto-sync-skill",
        "Skill for testing immediate CLI auto-sync v1.",
        "",
        "Body version 1.",
        &[],
    );
    let (code, _, _) = h.run_json(&["lib", "add", upstream.to_str().unwrap()]);
    assert_eq!(code, 0);
    assert!(!h.user_home.join(".claude/skills/auto-sync-skill").exists());
    assert!(!h
        .user_home
        .join(".gemini/config/skills/auto-sync-skill")
        .exists());

    // 3. `scene promote --to tier0` immediately deploys to BOTH symlink (Claude) and copy (Antigravity) hosts!
    let (code, promoted, _) = h.run_json(&[
        "scene",
        "promote",
        "auto-sync-skill",
        "--to",
        "tier0",
    ]);
    assert_eq!(code, 0);
    assert_eq!(promoted["data"]["auto_synced"], true);
    let agy_md = h
        .user_home
        .join(".gemini/config/skills/auto-sync-skill/SKILL.md");
    assert!(
        agy_md.is_file(),
        "Expected Antigravity copy to be auto-synced immediately after promote"
    );
    assert!(fs::read_to_string(&agy_md).unwrap().contains("Body version 1."));

    // 4. Upstream change + `lib update` immediately propagates to physical Copy host (Antigravity)
    h.write_skill(
        &upstream,
        "auto-sync-skill",
        "Skill for testing immediate CLI auto-sync v2.",
        "",
        "Body version 2.",
        &[],
    );
    let (code, upd, _) = h.run_json(&["lib", "update", "auto-sync-skill"]);
    assert_eq!(code, 0);
    assert_eq!(upd["data"]["changed"], true);
    assert_eq!(upd["data"]["auto_synced"], true);
    assert!(
        fs::read_to_string(&agy_md).unwrap().contains("Body version 2."),
        "Expected `lib update` to auto-sync updated content to Copy host"
    );

    // 5. `scene create` / `add-skill` / `edit` / `delete` auto-sync immediately
    let (code, sc_create, _) = h.run_json(&[
        "scene",
        "create",
        "live-pack",
        "--description",
        "Live auto-sync scene v1.",
    ]);
    assert_eq!(code, 0);
    assert_eq!(sc_create["data"]["auto_synced"], true);
    let agy_scene_md = h
        .user_home
        .join(".gemini/config/skills/scene-live-pack/SKILL.md");
    assert!(agy_scene_md.is_file());
    assert!(fs::read_to_string(&agy_scene_md)
        .unwrap()
        .contains("Live auto-sync scene v1."));

    // 6. Anti-clobber conflict guard: hand-edit deployed scene file -> CLI auto-sync MUST NOT silently clobber it!
    fs::write(
        &agy_scene_md,
        "---\nname: scene-live-pack\ndescription: user hand edit\n---\nUSER HAND EDIT\n",
    )
    .unwrap();
    let (code, sc_edit_conflict, _) = h.run_json(&[
        "scene",
        "edit",
        "live-pack",
        "--description",
        "Live auto-sync scene v2.",
    ]);
    assert_eq!(code, 0, "Config mutation should still succeed");
    assert_eq!(sc_edit_conflict["data"]["auto_synced"], false);
    assert!(
        sc_edit_conflict["data"]["sync_error"]
            .as_str()
            .unwrap_or("")
            .contains("E_TARGET_CONFLICT"),
        "Expected E_TARGET_CONFLICT in sync_error, got: {sc_edit_conflict}"
    );
    assert!(
        sc_edit_conflict["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap_or("").contains("Auto-sync failed")),
        "Expected visible auto-sync failure warning, got: {sc_edit_conflict}"
    );
    assert!(
        fs::read_to_string(&agy_scene_md)
            .unwrap()
            .contains("USER HAND EDIT"),
        "CLI auto-sync must preserve hand-edited file until user runs --force"
    );

    // Explicit compile --force resolves conflict cleanly
    assert_eq!(h.run_json(&["compile", "--force"]).0, 0);
    assert!(fs::read_to_string(&agy_scene_md)
        .unwrap()
        .contains("Live auto-sync scene v2."));

    // 7. `--no-sync` flag skips auto-sync even while `auto_sync = true`
    let (code, no_sync_edit, _) = h.run_json(&[
        "scene",
        "edit",
        "live-pack",
        "--description",
        "Deferred v3 via --no-sync.",
        "--no-sync",
    ]);
    assert_eq!(code, 0);
    assert!(no_sync_edit["data"].get("auto_synced").is_none());
    assert!(
        fs::read_to_string(&agy_scene_md)
            .unwrap()
            .contains("Live auto-sync scene v2."),
        "--no-sync must defer disk compilation"
    );

    // 8. `SKILLSCENE_NO_SYNC=1` env var also skips auto-sync
    let bin = env!("CARGO_BIN_EXE_skillscene");
    let env_out = Command::new(bin)
        .env("SKILLSCENE_NO_SYNC", "1")
        .args([
            "--home",
            h.ss_home.to_str().unwrap(),
            "--user-home",
            h.user_home.to_str().unwrap(),
            "--json",
            "scene",
            "edit",
            "live-pack",
            "--description",
            "Deferred v4 via env.",
        ])
        .output()
        .unwrap();
    assert!(env_out.status.success());
    assert!(
        fs::read_to_string(&agy_scene_md)
            .unwrap()
            .contains("Live auto-sync scene v2."),
        "SKILLSCENE_NO_SYNC=1 must defer disk compilation"
    );

    // 9. `settings --update-mode` switches unified update strategy cleanly; `scene delete` & `scene demote` auto-sync immediately
    let (code, set_manual, _) = h.run_json(&["settings", "--update-mode", "manual"]);
    assert_eq!(code, 0);
    assert_eq!(set_manual["data"]["update_mode"], "manual");

    let (code, set_auto, _) = h.run_json(&["settings", "--update-mode", "auto"]);
    assert_eq!(code, 0);
    assert_eq!(set_auto["data"]["update_mode"], "auto");

    let (code, set_notify, _) = h.run_json(&["settings", "--update-mode", "notify"]);
    assert_eq!(code, 0);
    assert_eq!(set_notify["data"]["update_mode"], "notify");

    let (code, del_res, _) = h.run_json(&["scene", "delete", "live-pack"]);
    assert_eq!(code, 0);
    assert_eq!(del_res["data"]["auto_synced"], true);
    assert!(!agy_scene_md.exists());

    // `scene demote` immediately syncs and cleans demoted skill
    let (code, demoted, _) = h.run_json(&["scene", "demote", "auto-sync-skill", "--to", "tier2"]);
    assert_eq!(code, 0);
    assert_eq!(demoted["data"]["auto_synced"], true);
    assert!(!agy_md.exists());

    // 10. `bridge set-lang` also honors `auto_sync = true`
    assert_eq!(
        h.run_json(&[
            "bridge",
            "install",
            "--with-meta-skill",
            "--promote-meta-skill",
            "--lang",
            "zh-CN",
        ])
        .0,
        0
    );
    let agy_meta = h.user_home.join(".gemini/config/skills/skillscene/SKILL.md");
    assert!(agy_meta.is_file());
    assert!(fs::read_to_string(&agy_meta).unwrap().contains("简体中文"));

    let (code, lang_res, _) = h.run_json(&["bridge", "set-lang", "en"]);
    assert_eq!(code, 0);
    assert_eq!(lang_res["data"]["synced"], true);
    assert!(
        fs::read_to_string(&agy_meta).unwrap().contains("English"),
        "bridge set-lang should auto-sync updated language to host directories"
    );

    // Customize bundled `skillscene` and verify `bridge reset` backs up edits, restores default, and auto-syncs
    fs::write(
        h.ss_home.join("store/skillscene/SKILL.md"),
        "---\nname: skillscene\ndescription: Custom local edit\n---\n# Custom Override\n",
    )
    .unwrap();
    let (code, reset_res, _) = h.run_json(&["bridge", "reset"]);
    assert_eq!(code, 0);
    assert_eq!(reset_res["data"]["lang"], "en");
    assert_eq!(reset_res["data"]["synced"], true);
    let backup_dir = reset_res["data"]["backup_path"]
        .as_str()
        .expect("backup_path from bridge reset");
    assert!(
        fs::read_to_string(std::path::Path::new(backup_dir).join("SKILL.md"))
            .unwrap()
            .contains("Custom Override"),
        "bridge reset must preserve customized copy in kept-copies backup"
    );
    assert!(
        fs::read_to_string(&agy_meta).unwrap().contains("English"),
        "bridge reset should restore built-in default and auto-sync to host directories"
    );

    // 11. `lib remove --prune-refs` with auto_sync=true immediately cleans deployed artifacts
    assert_eq!(
        h.run_json(&["scene", "promote", "auto-sync-skill", "--to", "tier0"])
            .0,
        0
    );
    assert!(agy_md.is_file());
    let (code, rem_res, _) = h.run_json(&["lib", "remove", "auto-sync-skill", "--prune-refs"]);
    assert_eq!(code, 0);
    assert_eq!(rem_res["data"]["auto_synced"], true);
    assert!(
        !agy_md.exists(),
        "lib remove --prune-refs should auto-clean deployed host artifacts"
    );
}

/// Playbook 11: GitHub mirror + update interval settings, OS schedule enable/status/run-now/disable
/// (with SKILLSCENE_SCHEDULE_NO_OS_REGISTER=1), and cached CLI runtime update notice suppression rules.
#[test]
fn playbook_11_settings_mirror_runtime_notice_and_schedule_lifecycle() {
    let h = Harness::new();
    let bin = env!("CARGO_BIN_EXE_skillscene");

    // 1. Configure github_mirror & update_interval_hours via `settings`
    let (code, set1, stderr) = h.run_json(&[
        "settings",
        "--github-mirror",
        "https://gh-proxy.com",
        "--update-interval-hours",
        "12",
    ]);
    assert_eq!(code, 0, "settings failed: {stderr}");
    assert_eq!(set1["data"]["github_mirror"], "https://gh-proxy.com/");
    assert_eq!(set1["data"]["update_interval_hours"], 12);

    // Invalid mirror or interval is rejected cleanly
    let (code, bad_mirror, _) = h.run_json(&["settings", "--github-mirror", "ftp://invalid.test"]);
    assert_ne!(code, 0);
    assert_eq!(bad_mirror["errors"][0]["code"], "E_INVALID_CONFIG");

    let (code, bad_interval, _) = h.run_json(&["settings", "--update-interval-hours", "0"]);
    assert_ne!(code, 0);
    assert_eq!(bad_interval["errors"][0]["code"], "E_INVALID_CONFIG");

    // Clearing mirror via `off` restores direct GitHub mode
    let (code, cleared, _) = h.run_json(&["settings", "--github-mirror", "off"]);
    assert_eq!(code, 0);
    assert!(cleared["data"].get("github_mirror").is_none());

    // 2. Seed a local git skill, mount it on Antigravity (Copy), and test `schedule enable / status / run-now / disable`
    assert_eq!(h.run_json(&["tools", "set-targets", "antigravity"]).0, 0);
    let upstream = h.sources.join("scheduled-skill");
    h.write_skill(
        &upstream,
        "scheduled-skill",
        "Scheduled auto-update skill v1.",
        "",
        "Scheduled body v1.",
        &[],
    );
    run_git(&upstream, &["init"]);
    run_git(&upstream, &["add", "."]);
    run_git(&upstream, &["commit", "-m", "v1"]);

    let git_url = format!("file://{}", upstream.display());
    assert_eq!(h.run_json(&["lib", "add", &git_url]).0, 0);
    assert_eq!(
        h.run_json(&["scene", "promote", "scheduled-skill", "--to", "tier0"])
            .0,
        0
    );
    let agy_md = h
        .user_home
        .join(".gemini/config/skills/scheduled-skill/SKILL.md");
    assert!(fs::read_to_string(&agy_md).unwrap().contains("Scheduled body v1."));

    // Enable schedule in isolated user_home without touching host launchctl/systemctl
    let enable_out = Command::new(bin)
        .env("SKILLSCENE_SCHEDULE_NO_OS_REGISTER", "1")
        .env("SKILLSCENE_NO_UPDATE_CHECK", "1")
        .args([
            "--home",
            h.ss_home.to_str().unwrap(),
            "--user-home",
            h.user_home.to_str().unwrap(),
            "--json",
            "schedule",
            "enable",
            "--every",
            "6",
            "--allow-removals",
        ])
        .output()
        .unwrap();
    assert!(enable_out.status.success());
    let enable_json: Value = serde_json::from_slice(&enable_out.stdout).unwrap();
    assert_eq!(enable_json["data"]["enabled"], true);
    assert_eq!(enable_json["data"]["interval_hours"], 6);
    assert_eq!(enable_json["data"]["allow_removals"], true);

    // Enabling OS schedule also aligns `update_mode` to `auto`
    let (code, cfg_after_sched, _) = h.run_json(&["settings"]);
    assert_eq!(code, 0);
    assert_eq!(cfg_after_sched["data"]["update_mode"], "auto");

    // Push v2 commit upstream and run `schedule run-now`
    h.write_skill(
        &upstream,
        "scheduled-skill",
        "Scheduled auto-update skill v2.",
        "",
        "Scheduled body v2.",
        &[],
    );
    run_git(&upstream, &["add", "."]);
    run_git(&upstream, &["commit", "-m", "v2"]);

    let run_out = Command::new(bin)
        .env("SKILLSCENE_NO_UPDATE_CHECK", "1")
        .args([
            "--home",
            h.ss_home.to_str().unwrap(),
            "--user-home",
            h.user_home.to_str().unwrap(),
            "--json",
            "schedule",
            "run-now",
        ])
        .output()
        .unwrap();
    assert!(run_out.status.success());
    let run_json: Value = serde_json::from_slice(&run_out.stdout).unwrap();
    assert_eq!(run_json["data"]["skills_updated"], 1);
    assert_eq!(run_json["data"]["auto_synced"], true);
    assert!(
        fs::read_to_string(&agy_md)
            .unwrap()
            .contains("Scheduled body v2."),
        "schedule run-now must update and auto-sync to physical Copy host"
    );
    assert!(h.ss_home.join("logs/autoupdate.log").is_file());

    // Disable schedule cleanly
    let disable_out = Command::new(bin)
        .env("SKILLSCENE_SCHEDULE_NO_OS_REGISTER", "1")
        .env("SKILLSCENE_NO_UPDATE_CHECK", "1")
        .args([
            "--home",
            h.ss_home.to_str().unwrap(),
            "--user-home",
            h.user_home.to_str().unwrap(),
            "--json",
            "schedule",
            "disable",
        ])
        .output()
        .unwrap();
    assert!(disable_out.status.success());
    let disable_json: Value = serde_json::from_slice(&disable_out.stdout).unwrap();
    assert_eq!(disable_json["data"]["enabled"], false);

    // 3. Cached CLI runtime update notice: visible on stderr when interactive, strictly silent in `--json` or opt-out
    {
        let db = skillscene::store::StateDb::open(&h.ss_home.join("state.db")).unwrap();
        db.save_cli_update_cache(
            "9.9.9",
            "https://github.com/yjrhgvbn/skillscene/releases/tag/v9.9.9",
            &chrono::Utc::now().to_rfc3339(),
        )
        .unwrap();
    }

    let interactive_out = Command::new(bin)
        .env_remove("CI")
        .env_remove("SKILLSCENE_NO_UPDATE_CHECK")
        .env("SKILLSCENE_FORCE_UPDATE_NOTICE", "1")
        .args([
            "--home",
            h.ss_home.to_str().unwrap(),
            "--user-home",
            h.user_home.to_str().unwrap(),
            "settings",
        ])
        .output()
        .unwrap();
    assert!(interactive_out.status.success());
    let interactive_err = String::from_utf8_lossy(&interactive_out.stderr);
    assert!(
        interactive_err.contains("v9.9.9") && interactive_err.contains("skillscene upgrade"),
        "Expected runtime update notice on stderr, got: {interactive_err}"
    );

    // Strictly suppressed under CI=true
    let ci_out = Command::new(bin)
        .env("CI", "true")
        .env("SKILLSCENE_FORCE_UPDATE_NOTICE", "1")
        .args([
            "--home",
            h.ss_home.to_str().unwrap(),
            "--user-home",
            h.user_home.to_str().unwrap(),
            "settings",
        ])
        .output()
        .unwrap();
    assert!(ci_out.status.success());
    assert!(
        !String::from_utf8_lossy(&ci_out.stderr).contains("v9.9.9"),
        "CI=true must silence runtime update notice"
    );

    // Strictly suppressed in `--json` mode
    let json_out = Command::new(bin)
        .env_remove("CI")
        .env_remove("SKILLSCENE_NO_UPDATE_CHECK")
        .env("SKILLSCENE_FORCE_UPDATE_NOTICE", "1")
        .args([
            "--home",
            h.ss_home.to_str().unwrap(),
            "--user-home",
            h.user_home.to_str().unwrap(),
            "--json",
            "settings",
        ])
        .output()
        .unwrap();
    assert!(json_out.status.success());
    assert!(
        !String::from_utf8_lossy(&json_out.stderr).contains("v9.9.9"),
        "--json mode must never emit runtime update notice"
    );

    // Strictly suppressed when SKILLSCENE_NO_UPDATE_CHECK=1
    let optout_out = Command::new(bin)
        .env_remove("CI")
        .env("SKILLSCENE_FORCE_UPDATE_NOTICE", "1")
        .env("SKILLSCENE_NO_UPDATE_CHECK", "1")
        .args([
            "--home",
            h.ss_home.to_str().unwrap(),
            "--user-home",
            h.user_home.to_str().unwrap(),
            "settings",
        ])
        .output()
        .unwrap();
    assert!(optout_out.status.success());
    assert!(
        !String::from_utf8_lossy(&optout_out.stderr).contains("v9.9.9"),
        "SKILLSCENE_NO_UPDATE_CHECK=1 must silence runtime update notice"
    );

    // Strictly suppressed when update_mode = manual
    assert_eq!(
        h.run_json(&["settings", "--update-mode", "manual"]).0,
        0
    );
    let manual_out = Command::new(bin)
        .env_remove("CI")
        .env_remove("SKILLSCENE_NO_UPDATE_CHECK")
        .env("SKILLSCENE_FORCE_UPDATE_NOTICE", "1")
        .args([
            "--home",
            h.ss_home.to_str().unwrap(),
            "--user-home",
            h.user_home.to_str().unwrap(),
            "settings",
        ])
        .output()
        .unwrap();
    assert!(manual_out.status.success());
    assert!(
        !String::from_utf8_lossy(&manual_out.stderr).contains("v9.9.9"),
        "update_mode=manual must silence runtime update notice"
    );
}

/// Playbook 12: Compact & aggregated CLI views, global-only scene ergonomics (`scene edit --enabled/--force-subdir`,
/// `scene add-skill` partial merge, `scene edit-skill --placement`, `scene move-skill`, `scene demote --direct-only`),
/// library ergonomics (`lib pin/unpin`, `lib edit`, `lib detach-source`, `lib list --compact --placement --update-status`),
/// `settings --force-scene-subdir`, `lib check-updates --cached --only issues`, `lib scan` broken symlinks, and `doctor`.
#[test]
fn playbook_12_compact_cli_ergonomics_broken_symlinks_and_doctor() {
    let h = Harness::new();

    // 1. Seed 4 skills: pure doc, scripted stub, local git skill (for detach-source), and unassigned
    let rust_core = h.sources.join("rust-core");
    h.write_skill(
        &rust_core,
        "rust-core",
        "Idiomatic Rust patterns and ownership architecture.",
        "",
        "Prefer borrowing over cloning.",
        &[],
    );
    let web_tool = h.sources.join("web-tool");
    h.write_skill(
        &web_tool,
        "web-tool",
        "Scripted web automation helper.",
        "",
        "Run helper script.",
        &[("scripts/check.sh", "#!/bin/sh\necho ok\n")],
    );
    let git_upstream = h.sources.join("git-upstream");
    h.write_skill(
        &git_upstream,
        "git-skill",
        "Original upstream description.",
        "",
        "Original upstream instructions.",
        &[],
    );
    run_git(&git_upstream, &["init"]);
    run_git(&git_upstream, &["add", "."]);
    run_git(&git_upstream, &["commit", "-m", "v1"]);

    let idle_skill = h.sources.join("idle-skill");
    h.write_skill(
        &idle_skill,
        "idle-skill",
        "Unused reference skill in Tier 2.",
        "",
        "Idle instructions.",
        &[],
    );

    for p in [&rust_core, &web_tool, &idle_skill] {
        assert_eq!(
            h.run_json(&["--no-sync", "lib", "add", p.to_str().unwrap()]).0,
            0
        );
    }
    let git_url = format!("file://{}", git_upstream.display());
    assert_eq!(h.run_json(&["--no-sync", "lib", "add", &git_url]).0, 0);

    // 2. Create two global scenes (`web-lab` enabled, `rust-lab` toggled disabled via `scene edit --enabled false`)
    assert_eq!(
        h.run_json(&[
            "--no-sync",
            "scene",
            "create",
            "web-lab",
            "--description",
            "Web tooling and automation."
        ])
        .0,
        0
    );
    assert_eq!(
        h.run_json(&[
            "--no-sync",
            "scene",
            "create",
            "rust-lab",
            "--description",
            "Rust systems engineering."
        ])
        .0,
        0
    );
    assert_eq!(
        h.run_json(&[
            "--no-sync",
            "scene",
            "add-skill",
            "rust-lab",
            "rust-core",
            "--role",
            "core-rust",
            "--use-when",
            "Writing Rust traits and async handlers"
        ])
        .0,
        0
    );
    let (code, disabled_res, _) = h.run_json(&[
        "--no-sync",
        "scene",
        "edit",
        "rust-lab",
        "--enabled",
        "false",
        "--force-subdir",
        "force",
    ]);
    assert_eq!(code, 0);
    assert_eq!(disabled_res["data"]["enabled"], false);
    assert_eq!(disabled_res["data"]["force_subdir"], true);

    // Reset `--force-subdir inherit` clears per-scene override
    let (code, inherit_res, _) = h.run_json(&[
        "--no-sync",
        "scene",
        "edit",
        "rust-lab",
        "--force-subdir",
        "inherit",
    ]);
    assert_eq!(code, 0);
    assert!(inherit_res["data"]["force_subdir"].is_null());

    // 3. Test `scene add-skill` partial merge (no silent clobber!) + `edit-skill --placement` + `move-skill`
    let (code, added, _) = h.run_json(&[
        "--no-sync",
        "scene",
        "add-skill",
        "web-lab",
        "web-tool",
        "--role",
        "initial-role",
        "--use-when",
        "Running automated browser checks",
        "--note",
        "Keep this note",
        "--mount",
        "stub",
    ]);
    assert_eq!(code, 0);
    assert_eq!(added["data"]["action"], "added");

    // Partial update via `add-skill` only passing `--role` MUST preserve `use_when`, `note`, and `mount`
    let (code, patched, _) = h.run_json(&[
        "--no-sync",
        "scene",
        "add-skill",
        "web-lab",
        "web-tool",
        "--role",
        "updated-role",
    ]);
    assert_eq!(code, 0);
    assert_eq!(patched["data"]["action"], "updated");
    assert_eq!(patched["data"]["member"]["role"], "updated-role");
    assert_eq!(
        patched["data"]["member"]["use_when"],
        "Running automated browser checks"
    );
    assert_eq!(patched["data"]["member"]["note"], "Keep this note");
    assert_eq!(patched["data"]["member"]["mount"], "stub");

    // `scene edit-skill` supports `--placement force-subdir` / `--placement auto` and `--clear-note`
    let (code, edited_subdir, _) = h.run_json(&[
        "--no-sync",
        "scene",
        "edit-skill",
        "web-lab",
        "web-tool",
        "--clear-note",
        "--placement",
        "force-subdir",
    ]);
    assert_eq!(code, 0);
    assert!(edited_subdir["data"]["member"].get("note").is_none());
    assert_eq!(edited_subdir["data"]["member"]["mount"], "auto");
    assert_eq!(edited_subdir["data"]["member"]["force_subdir"], true);
    assert_eq!(edited_subdir["data"]["member"]["role"], "updated-role");

    // Switch back to `auto` (scripted `web-tool` resolves to `stub` when force_subdir is off)
    let (code, edited_auto, _) = h.run_json(&[
        "--no-sync",
        "scene",
        "edit-skill",
        "web-lab",
        "web-tool",
        "--placement",
        "auto",
    ]);
    assert_eq!(code, 0);
    assert_eq!(edited_auto["data"]["member"]["mount"], "auto");
    assert!(!edited_auto["data"]["member"]["force_subdir"]
        .as_bool()
        .unwrap_or(false));

    let (code, _, _) = h.run_json(&[
        "--no-sync",
        "scene",
        "edit-skill",
        "web-lab",
        "idle-skill",
        "--role",
        "nope",
    ]);
    assert_ne!(code, 0, "edit-skill must fail when skill is not in scene");

    // Move skill between scenes and remove
    assert_eq!(
        h.run_json(&["--no-sync", "scene", "add-skill", "web-lab", "idle-skill"])
            .0,
        0
    );
    let (code, moved, _) = h.run_json(&[
        "--no-sync",
        "scene",
        "move-skill",
        "web-lab",
        "rust-lab",
        "idle-skill",
        "--role",
        "moved-role",
    ]);
    assert_eq!(code, 0);
    assert_eq!(moved["data"]["from_scene"], "web-lab");
    assert_eq!(moved["data"]["to_scene"], "rust-lab");
    assert_eq!(moved["data"]["member"]["role"], "moved-role");
    assert_eq!(
        h.run_json(&["--no-sync", "scene", "remove-skill", "rust-lab", "idle-skill"])
            .0,
        0
    );

    // 4. Test `lib pin` / `lib unpin` / `scene demote --direct-only` — none of them touch scene memberships!
    let (code, pinned, _) = h.run_json(&[
        "--no-sync",
        "lib",
        "pin",
        "web-tool",
        "--reason",
        "Daily browser audit",
    ]);
    assert_eq!(code, 0);
    assert_eq!(pinned["data"]["direct"], true);
    assert_eq!(pinned["data"]["scenes"], serde_json::json!(["web-lab"]));

    // `scene demote --direct-only` removes direct pin while preserving scene membership
    let (code, demoted_direct, _) = h.run_json(&[
        "--no-sync",
        "scene",
        "demote",
        "web-tool",
        "--direct-only",
    ]);
    assert_eq!(code, 0);
    assert_eq!(demoted_direct["data"]["removed_from_direct"], true);
    assert_eq!(
        demoted_direct["data"]["removed_from_scenes"],
        serde_json::json!([])
    );

    // Re-pin then `lib unpin` also preserves scene membership
    assert_eq!(h.run_json(&["--no-sync", "lib", "pin", "web-tool"]).0, 0);
    let (code, unpinned, _) = h.run_json(&["--no-sync", "lib", "unpin", "web-tool"]);
    assert_eq!(code, 0);
    assert_eq!(unpinned["data"]["direct"], false);
    assert_eq!(
        unpinned["data"]["remaining_scenes"],
        serde_json::json!(["web-lab"])
    );

    // Pin `git-skill` directly so we have a `direct` skill for placement filtering
    assert_eq!(h.run_json(&["--no-sync", "lib", "pin", "git-skill"]).0, 0);

    // 5. Test `lib edit` preserves source metadata & local note while updating SKILL.md
    assert_eq!(
        h.run_json(&["lib", "note", "git-skill", "Keep local note intact"]).0,
        0
    );
    let (code, edited_lib, _) = h.run_json(&[
        "--no-sync",
        "lib",
        "edit",
        "git-skill",
        "--description",
        "Edited description for git-skill.",
        "--body",
        "# Edited Body\n\nUpdated instructions.",
    ]);
    assert_eq!(code, 0);
    assert_eq!(edited_lib["data"]["record"]["id"], "git-skill");
    assert_eq!(
        edited_lib["data"]["record"]["description"],
        "Edited description for git-skill."
    );
    let (code, note_after_edit, _) = h.run_json(&["lib", "note", "git-skill"]);
    assert_eq!(code, 0);
    assert_eq!(note_after_edit["data"]["note"], "Keep local note intact");

    // Compile global scope (only `web-lab` enabled + `git-skill` direct; `rust-lab` disabled)
    assert_eq!(h.run_json(&["compile", "--shared"]).0, 0);
    assert!(
        !h.user_home.join(".claude/skills/scene-rust-lab").exists(),
        "Disabled rust-lab must not deploy"
    );
    assert!(h.user_home.join(".claude/skills/scene-web-lab/SKILL.md").is_file());
    assert!(h.user_home.join(".claude/skills/web-tool/SKILL.md").is_file());

    // 6. Test `settings --force-scene-subdir true` bundles scripted `web-tool` inside `scene-web-lab/references/`
    let (code, fs_on, _) = h.run_json(&["settings", "--force-scene-subdir", "true"]);
    assert_eq!(code, 0);
    assert_eq!(fs_on["data"]["force_scene_subdir"], true);
    assert_eq!(h.run_json(&["compile", "--shared"]).0, 0);
    assert!(
        !h.user_home.join(".claude/skills/web-tool").exists(),
        "force_scene_subdir=true should remove outer stub for scripted web-tool"
    );
    assert!(h
        .user_home
        .join(".claude/skills/scene-web-lab/references/web-tool/guide.md")
        .is_file());
    assert!(h
        .user_home
        .join(".claude/skills/scene-web-lab/references/web-tool/scripts/check.sh")
        .is_file());

    // Turn back off for stub assertions below
    assert_eq!(
        h.run_json(&["settings", "--force-scene-subdir", "false"]).0,
        0
    );
    assert_eq!(h.run_json(&["compile", "--shared"]).0, 0);

    // 7. Verify `lib list --compact` + `--placement` filters
    let (code, compact_all, _) = h.run_json(&["lib", "list", "--compact"]);
    assert_eq!(code, 0);
    let arr = compact_all["data"].as_array().unwrap();
    assert_eq!(arr.len(), 4);
    assert!(
        arr[0].get("body_preview").is_none(),
        "--compact must omit body_preview"
    );
    assert!(
        arr[0].get("resource_files").is_none(),
        "--compact must omit full resource_files"
    );
    assert!(arr[0].get("resource_count").is_some());

    let (code, direct_list, _) =
        h.run_json(&["lib", "list", "--compact", "--placement", "direct"]);
    assert_eq!(code, 0);
    let d_arr = direct_list["data"].as_array().unwrap();
    assert_eq!(d_arr.len(), 1);
    assert_eq!(d_arr[0]["id"], "git-skill");

    let (code, unassigned_list, _) =
        h.run_json(&["lib", "list", "--compact", "--placement", "unassigned"]);
    assert_eq!(code, 0);
    let ua_arr = unassigned_list["data"].as_array().unwrap();
    assert_eq!(ua_arr.len(), 1);
    assert_eq!(ua_arr[0]["id"], "idle-skill");

    // 8. Verify `status --compact` omits `deployed` while preserving `deployed_count` and Stub capabilities
    let (code, st_compact, _) = h.run_json(&["status", "--compact"]);
    assert_eq!(code, 0);
    assert!(st_compact["data"]["global"].get("deployed").is_none());
    assert!(
        st_compact["data"]["global"]["deployed_count"]
            .as_u64()
            .unwrap()
            >= 3
    );
    let stubs = st_compact["data"]["global"]["declared_stubs"]
        .as_array()
        .unwrap();
    assert_eq!(stubs.len(), 1);
    assert_eq!(stubs[0]["skill_id"], "web-tool");
    assert_eq!(stubs[0]["capabilities"], serde_json::json!(["has_scripts"]));

    // 9. Verify `scene list --with-skills` and `scene show --no-render`
    let (code, sc_list, _) = h.run_json(&["scene", "list", "--with-skills"]);
    assert_eq!(code, 0);
    let web_sc = sc_list["data"]["scenes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "web-lab")
        .unwrap();
    assert_eq!(web_sc["skills"][0]["id"], "web-tool");
    assert_eq!(web_sc["skills"][0]["resolved_mount"], "stub");
    assert_eq!(web_sc["skills"][0]["has_role"], true);
    assert_eq!(web_sc["missing_metadata_count"], 0);

    let (code, sc_show, _) = h.run_json(&["scene", "show", "web-lab", "--no-render"]);
    assert_eq!(code, 0);
    assert!(
        sc_show["data"]["preview"].get("rendered_skill_md").is_none(),
        "--no-render must omit rendered_skill_md"
    );
    assert!(sc_show["data"]["preview"]["members"].is_array());

    // 10. Verify `lib list --update-status issues`, `lib check-updates --cached --only issues`,
    //     `lib detach-source`, `lib scan` broken symlinks, and `doctor` findings
    {
        let db = skillscene::store::StateDb::open(&h.ss_home.join("state.db")).unwrap();
        db.upsert_skill_update_status(&skillscene::store::SkillUpdateStatusRecord {
            skill_id: "git-skill".to_string(),
            remote_commit: Some("deadbeef".to_string()),
            update_available: false,
            status: "source_missing".to_string(),
            message: Some("Missing SKILL.md upstream".to_string()),
            checked_at: "2026-12-30T00:00:00Z".to_string(),
        })
        .unwrap();
    }
    let (code, issues_list, _) =
        h.run_json(&["lib", "list", "--compact", "--update-status", "issues"]);
    assert_eq!(code, 0);
    assert_eq!(issues_list["data"].as_array().unwrap().len(), 1);
    assert_eq!(issues_list["data"][0]["id"], "git-skill");

    let (code, cached_issues, _) =
        h.run_json(&["lib", "check-updates", "--cached", "--only", "issues"]);
    assert_eq!(code, 0);
    assert_eq!(cached_issues["data"]["cached"], true);
    assert_eq!(cached_issues["data"]["source_missing_count"], 1);
    assert_eq!(cached_issues["data"]["skills"][0]["skill_id"], "git-skill");

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            h.sources.join("nonexistent-target"),
            h.user_home.join(".claude/skills/stale-link"),
        )
        .unwrap();
        let (code, scan_res, _) = h.run_json(&["lib", "scan"]);
        assert_eq!(code, 0);
        let broken = scan_res["data"]["broken_symlinks"].as_array().unwrap();
        assert!(
            broken.iter().any(|b| b["name"] == "stale-link"),
            "Expected broken_symlinks to include stale-link, got: {scan_res}"
        );
    }

    let (code, doc, _) = h.run_json(&["doctor"]);
    assert_eq!(code, 0);
    let findings = doc["data"]["findings"].as_array().unwrap();
    assert!(
        findings
            .iter()
            .any(|f| f["category"] == "upstream_missing" && f["subject"] == "git-skill"),
        "doctor must surface cached upstream_missing"
    );
    #[cfg(unix)]
    assert!(
        findings.iter().any(|f| {
            f["category"] == "broken_symlink"
                && f["subject"].as_str().unwrap().contains("stale-link")
        }),
        "doctor must surface broken_symlink in active target dirs"
    );

    // `lib detach-source` converts `git-skill` to local_only and clears its upstream_missing warning!
    let (code, detached, _) = h.run_json(&["lib", "detach-source", "git-skill"]);
    assert_eq!(code, 0);
    assert_eq!(detached["data"]["id"], "git-skill");
    assert_eq!(detached["data"]["source_type"], "local");

    let (code, issues_after_detach, _) =
        h.run_json(&["lib", "list", "--compact", "--update-status", "issues"]);
    assert_eq!(code, 0);
    assert!(issues_after_detach["data"].as_array().unwrap().is_empty());
}
