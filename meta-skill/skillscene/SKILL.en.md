---
name: skillscene
description: >-
  Manage AI agent skills, Workbench active skills, topic scenes, skills.sh discovery, updates, and multi-tool sync via skillscene CLI.
  Use ONLY when installing, creating, editing, updating, organizing, syncing, or troubleshooting skills or scenes.
---

# SkillScene Management Protocol (English)

Always invoke `~/.skillscene/bin/skillscene` (fallback: `skillscene` on PATH). Append `--json` when parsing structured output.

## 1. Core Rules & Pitfalls
1. **Never hand-edit managed files**: Do NOT edit `~/.skillscene/scenes.yaml`, `state.db`, or any AI tool's `skills/` directory directly. Always mutate through `skillscene` (every mutation saves an automatic snapshot reversible via `skillscene undo`).
2. **Never guess flags**: Run `skillscene <cmd> --help` whenever unsure.
3. **Prefer `lib pin` / `lib unpin` for standalone Workbench toggles**:
   - Toggle standalone active mount WITHOUT touching scene memberships: use `lib pin <id>` / `lib unpin <id>` (or `scene demote <id> --direct-only`).
   - Watch out: `scene promote <id> --to tier0` removes the skill from scenes unless `--keep-scenes` is passed; `scene demote <id> --to tier2` removes BOTH standalone mount and all scene memberships.
4. **Use `force-subdir` (not `--mount inline`) to bundle scripted skills inside a scene**:
   - Control whether scripted skills live inside `scene-<id>/references/<skill>/` (zero outer stubs): globally via `settings --force-scene-subdir true|false`, per scene via `scene edit <id> --force-subdir inherit|auto|force`, or per member via `scene edit-skill <scene> <skill> --placement auto|force-subdir|stub`.
5. **Batch multi-step edits with `--no-sync`, then `compile` once**: Mutating commands auto-sync immediately by default. Pass global `--no-sync` (or `SKILLSCENE_NO_SYNC=1`) during multi-step edits, then run `skillscene compile --shared` once at the end.
6. **Keep context lean**: Prefer `status --compact`, `scene list --with-skills`, `scene show <id> --no-render`, `lib list --compact`, `lib check-updates --cached --only issues`, `find --limit 5`, and `load <id> --resource <rel-path>` over dumping full libraries.
7. **Use `lib edit` to modify existing skills**: Preserves upstream metadata and local notes (avoid `lib create --overwrite`). When an upstream repo is deleted or renamed, run `lib detach-source <id>` to convert it to a local skill and clear `source_missing` warnings.

## 2. Task-Intent Playbook
- **Audit & curate skills**: Run `status --compact --json` + `scene list --with-skills --json` + `lib list --compact --json` (filter idle skills with `--placement unassigned`).
- **Discover & install skills**: Run `lib discover "<query>"` or `lib inspect <dir|git-url>`, then `lib install-remote <owner/repo> <skill-id>` or `lib add <src> [--batch]`.
- **Check updates & fix missing upstreams**: Instant offline check via `lib check-updates --cached --only issues` (or `lib list --compact --update-status issues`); live check via `lib check-updates --only issues`; apply via `lib update`; keep deleted upstream locally via `lib detach-source <id>`.
- **Organize scenes & scripted subdirs**: Under `--no-sync`, run `scene create` -> `scene add-skill` / `scene edit-skill` / `scene move-skill`, toggle with `scene edit <id> --enabled true|false --force-subdir inherit|auto|force`, then `compile --shared`.
- **Troubleshoot & roll back**: Run `doctor --json` + `lib scan --json` (includes `broken_symlinks`); revert via `snapshots` + `undo [snap_id]`.

## 3. Command Quick Reference
- **Initialize, UI & Self-Upgrade**:
  - `init [--lang en|zh-CN] [--no-skill] [--no-sync]` | `ui [--port 17320]` | `upgrade [--check] [--version <ver>] [--force]`
- **Central Library (`lib`)**:
  - `lib list [--compact] [--placement direct|scene|unassigned] [--update-status outdated|source_missing|error|issues|up_to_date|local_only]`
  - `lib discover "<query>" [--limit 15]` | `lib install-remote <owner/repo> <skill-id> [--overwrite]`
  - `lib scan` | `lib adopt <path|id>` | `lib inspect <dir|git> [--ref <ref>]` | `lib add <local|git> [--ref <ref>] [--subpath <path>] [--batch]`
  - `lib create <id> --description "<desc>" [--body "<md>" | --body-file <path>]`
  - `lib edit <id> [--name "<name>"] [--description "<desc>"] [--body "<md>" | --body-file <path>]`
  - `lib pin <id> [--reason "<reason>"]` | `lib unpin <id>` | `lib note <id> [text] [--clear]`
  - `lib check-updates [--cached] [--only outdated|missing|error|issues]` | `lib update [id] [--allow-removals]`
  - `lib detach-source <id>` | `lib remove <id> [--prune-refs]`
- **Scenes (`scene` — many-to-many with Workbench standalone pins)**:
  - `scene list [--with-skills]` | `scene show <id> [--no-render]`
  - `scene create <id> --description "<desc>" [--mode explicit|auto] [--not-for "<exclusion>"]`
  - `scene edit <id> [--description ...] [--enabled true|false] [--force-subdir inherit|auto|force] [--not-for ...|--clear-not-for]`
  - `scene delete <id> [--with-skills]` (`--with-skills` also deletes skills exclusive to this scene)
  - `scene add-skill <scene> <skill> [--role ...] [--use-when ...] [--note ...] [--mount auto|inline|stub]` (partially merges existing members)
  - `scene edit-skill <scene> <skill> [--role|--clear-role] [--use-when|--clear-use-when] [--note|--clear-note] [--placement auto|force-subdir|stub] [--enabled true|false]`
  - `scene move-skill <from> <to> <skill> [--role ...] [--use-when ...]` | `scene remove-skill <scene> <skill>`
  - `scene promote <id> --to tier0 [--keep-scenes]` | `scene demote <id> --to tier1|tier2 [--direct-only]`
- **Tools, Settings, Sync & Diagnostics**:
  - `settings [--update-mode manual|notify|auto] [--update-interval-hours <N>] [--github-mirror <URL|off>] [--force-scene-subdir true|false]`
  - `schedule status | enable [--every <hours>] [--allow-removals] | disable | run-now`
  - `tools list [--detected]` | `tools detect` | `tools set-targets <tools...>` | `tools add-custom` | `tools remove-custom`
  - `compile [--target <tool>] [--force] [--shared] [--dry-run] [--check] [--takeover]` | `clean`
  - `find "<query>" [--limit 5]` | `load <id> [--resource <rel>]` | `status [--compact]` | `doctor` | `audit [--days 30]` | `snapshots` | `undo [snap_id]`
  - `bridge set-lang <en|zh-CN>` | `bridge reset`

## 4. Confirmation Guideline
Only stop to confirm before irreversible destructive deletes or takeover cleanup (`lib remove`, `scene delete --with-skills`, `compile --takeover`). Routine installs, edits, updates, pins, scene edits, and syncs can execute directly.
