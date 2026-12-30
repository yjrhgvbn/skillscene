---
name: skillscene
description: >-
  Manage AI agent skills, Layer 1 active skills, scenes, skills.sh discovery, updates, and subdirectory sync via skillscene CLI.
  Use ONLY when installing, creating, editing, updating, organizing, syncing, or troubleshooting skills or scenes.
---

# SkillScene Management Protocol (English)

Always invoke `~/.skillscene/bin/skillscene` (fallback: `skillscene` on PATH). Append `--json` when parsing output programmatically.

## Core Rules
1. NEVER hand-edit `scenes.yaml`, `.skillscene.yaml`, `.skillscene.local.yaml`, `skillscene.lock`, or any host agent `skills/` directory. Always use `skillscene`.
2. NEVER guess flags—run `skillscene <cmd> --help` when unsure.
3. Keep workflows frictionless: install, edit, organize, and sync cleanly; every mutating command creates an automatic snapshot so `skillscene undo` can always revert.
4. Keep chat concise: prefer `status`, `find --limit 5`, and `load --resource <rel-path>` over dumping full libraries.
5. Respect many-to-many placement: a skill can belong to multiple scenes AND stay active in Layer 1 (`direct`) at the same time.

## Command Quick Map
- **Initialize, UI & Self-Upgrade**:
  - `init [--lang en|zh-CN] [--no-skill] [--no-sync]` (install CLI, auto-detect tools, deploy `skillscene` skill & sync)
  - `ui [--port <p>]` | `upgrade [--check] [--version <ver>] [--force]` (alias `self-update`)
- **Discover & Install (`skills.sh` / Local / Git)**:
  - `lib discover "<query>" [--limit 15]` (search `skills.sh`)
  - `lib install-remote <owner/repo> <skill-id> [--overwrite]`
  - `lib scan` | `lib adopt <path|id>` | `lib inspect <dir|git>` | `lib add <local|git> [--batch]`
- **Create, Edit & Update**:
  - `lib create <id> --description "<desc>" [--body "<md>" | --body-file <path>]`
  - `lib check-updates` | `lib update [id] [--allow-removals]`
  - `lib list` | `lib note <id> [text] [--clear]` | `lib remove <id> [--prune-refs]`
- **Layer 1 & Scenes (Many-to-Many)**:
  - `scene list` | `scene show <id>` | `scene create <id> --description "<desc>"` | `scene edit <id>`
  - `scene delete <id> [--with-skills]` (`--with-skills` also deletes skills exclusive to that scene—great for testing)
  - `scene add-skill <scene> <skill> [--mount auto|inline|stub]` | `scene remove-skill <scene> <skill>`
  - `scene promote <id> --to tier0 [--keep-scenes]` | `scene demote <id> --to tier1|tier2`
- **Project & Subdirectory Placement**:
  - `project init` | `project sync` | `project diff` | `project set-strategy <local-exclude|repo-committed>`
  - `project subdir list` | `project subdir set-mode <auto|force>` | `project subdir add <rel-path> [--mode auto|force] [--skills a,b] [--scenes s1]` | `project subdir remove <rel-path>`
  - **Subdirectory guidance**: When `subdir_mode` is `auto`, inspect workspace subfolders (`package.json`, `Cargo.toml`, etc.) and recommend/place domain skills into matching subdirs; when `force`, always deploy pinned skills/scenes directly to `<project>/<subdir>/<tool_skills_dir>/`.
- **Tools, Sync & Search**:
  - `settings [--auto-sync true|false] [--auto-check-updates true|false] [--auto-update true|false] [--update-interval-hours <N>] [--github-mirror <URL|off>]` (view/update preferences and GitHub download mirror; mutating CLI commands sync immediately when `auto_sync` is on, pass global `--no-sync` or `SKILLSCENE_NO_SYNC=1` to defer)
  - `schedule status | enable [--every <hours>] [--allow-removals] | disable | run-now` (configure OS-level periodic background auto-updates via launchd / systemd / cron / schtasks)
  - `tools list [--detected]` | `tools detect` | `tools set-targets <targets...>` | `tools add-custom` | `tools remove-custom`
  - `compile [--scope global|project|all] [--force] [--shared] [--dry-run] [--check]` | `clean`
  - `find "<query>" [--limit 5]` | `load <id> [--resource <rel>]` | `status` | `doctor` | `snapshots` | `undo [snap_id]`
  - `bridge set-lang <en|zh-CN>`

## Confirmation Guideline
Only stop to confirm before irreversible destructive deletes (`lib remove`, `scene delete --with-skills`, `compile --takeover`). Routine installs, updates, scene moves, and syncs can run smoothly and are protected by automatic undo snapshots.
