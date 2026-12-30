---
name: skillscene
description: >-
  Manage AI agent skills (SKILL.md) and topic scenes across mainstream AI tools and custom directories — discover and install from skills.sh,
  check/apply updates, bundle skills into scenes, control scripted-skill scene subdirectories,
  sync across tools, or open the local Web UI. Use when installing, creating, editing, updating,
  organizing, syncing, or troubleshooting AI skills or scenes.
---

# SkillScene

Manage local AI skills and topic scenes across mainstream AI tools (and custom directories) through the deterministic `skillscene` CLI.

## How to Run (Zero-Install Bootstrap)

Always invoke the bundled wrapper script so users do **not** need to pre-install the CLI:

- **macOS / Linux:** `scripts/run.sh <command> [args...]`
- **Windows (PowerShell):** `powershell -ExecutionPolicy Bypass -File scripts/run.ps1 <command> [args...]`

If `~/.skillscene/bin/skillscene` (or `skillscene` on `PATH`) is already installed, the wrapper runs it immediately. On first run without a local binary, it downloads the matching SHA-256-verified binary from GitHub Releases (`yjrhgvbn/skillscene`), installs it to `~/.skillscene/bin/skillscene`, and executes your command. Append `--json` whenever you need structured output.

## 1. Core Rules & Pitfalls

1. **Never hand-edit managed files**: Never edit `~/.skillscene/scenes.yaml`, `state.db`, or any host AI tool's `skills/` directory — always use `skillscene` (every mutation records an automatic `undo` snapshot).
2. **Never guess flags**: Run `scripts/run.sh <command> --help` when unsure.
3. **Prefer `lib pin` / `lib unpin` for standalone Workbench toggles**: They toggle standalone active mount WITHOUT touching scene memberships (whereas `scene promote --to tier0` removes scene memberships unless `--keep-scenes` is passed, and `scene demote --to tier2` removes both direct and scene memberships unless `--direct-only` is passed).
4. **Use `force-subdir` (not `--mount inline`) for scripted skills inside scenes**: Globally via `settings --force-scene-subdir true|false`, per scene via `scene edit <id> --force-subdir inherit|auto|force`, or per member via `scene edit-skill <scene> <skill> --placement auto|force-subdir|stub`.
5. **Batch multi-step edits with `--no-sync`**: Mutating commands auto-sync by default; pass global `--no-sync` (or `SKILLSCENE_NO_SYNC=1`) during multi-step edits, then run `compile --shared` once at the end.
6. **Keep context lean**: Prefer `status --compact`, `scene list --with-skills`, `scene show <id> --no-render`, `lib list --compact`, `lib check-updates --cached --only issues`, `find --limit 5`, and `load <id> --resource <rel-path>`.
7. **Use `lib edit` & `lib detach-source`**: Edit existing skills safely with `lib edit` (preserves source & notes); convert deleted/moved upstream skills to local-only via `lib detach-source <id>`.

## 2. Task-Intent Playbook

- **Audit & curate**: `status --compact --json` + `scene list --with-skills --json` + `lib list --compact --json` (filter idle skills with `--placement unassigned`).
- **Discover & install**: `lib discover "<query>"` or `lib inspect <dir|git>` -> `lib install-remote <owner/repo> <skill-id>` or `lib add <src> [--batch]`.
- **Check updates & fix missing upstreams**: `lib check-updates --cached --only issues` (instant) / `lib check-updates --only issues` (live) -> `lib update [id]` or `lib detach-source <id>`.
- **Organize scenes**: Under `--no-sync`, run `scene create` / `scene edit --enabled ... --force-subdir ...` / `scene add-skill` / `scene edit-skill` / `scene move-skill`, then `compile --shared`.
- **Troubleshoot & roll back**: `doctor --json` + `lib scan --json` (includes `broken_symlinks`); roll back with `snapshots` + `undo [snap_id]`.

## 3. Command Quick Reference

- **Init, UI & Upgrade**: `init [--lang zh-CN|en] [--no-skill] [--no-sync]` | `ui [--port 17320]` | `upgrade [--check] [--version <ver>] [--force]`
- **Library (`lib`)**: `lib list [--compact] [--placement direct|scene|unassigned] [--update-status ...]` | `lib discover "<query>"` | `lib install-remote <owner/repo> <skill-id>` | `lib scan` | `lib adopt <path|id>` | `lib inspect <dir|git> [--ref <ref>]` | `lib add <local|git> [--ref <ref>] [--subpath <p>] [--batch]` | `lib create <id> --description "<desc>" [--body ...|--body-file ...]` | `lib edit <id> [--name|--description|--body|--body-file]` | `lib pin <id>` | `lib unpin <id>` | `lib note <id> [text] [--clear]` | `lib check-updates [--cached] [--only outdated|missing|error|issues]` | `lib update [id] [--allow-removals]` | `lib detach-source <id>` | `lib remove <id> [--prune-refs]`
- **Scenes (`scene`)**: `scene list [--with-skills]` | `scene show <id> [--no-render]` | `scene create <id> --description "<desc>"` | `scene edit <id> [--description ...] [--enabled true|false] [--force-subdir inherit|auto|force]` | `scene delete <id> [--with-skills]` | `scene add-skill <scene> <skill> [--role ...] [--use-when ...] [--note ...] [--mount auto|inline|stub]` | `scene edit-skill <scene> <skill> [--role|--clear-role] [--use-when|--clear-use-when] [--note|--clear-note] [--placement auto|force-subdir|stub] [--enabled true|false]` | `scene move-skill <from> <to> <skill>` | `scene remove-skill <scene> <skill>` | `scene promote <id> --to tier0 [--keep-scenes]` | `scene demote <id> --to tier1|tier2 [--direct-only]`
- **Tools, Settings, Sync & Diagnostics**: `settings [--update-mode manual|notify|auto] [--update-interval-hours <N>] [--github-mirror <URL|off>] [--force-scene-subdir true|false]` | `schedule status|enable|disable|run-now` | `tools list [--detected]` | `tools detect` | `tools set-targets <tools...>` | `tools add-custom` | `tools remove-custom` | `compile [--target <t>] [--force] [--shared] [--dry-run] [--check] [--takeover]` | `clean` | `find "<query>" [--limit 5]` | `load <id> [--resource <rel>]` | `status [--compact]` | `doctor` | `audit` | `snapshots` | `undo [snap_id]` | `bridge set-lang <en|zh-CN>` | `bridge reset`

## 4. Confirmation & Offline Fallback

Only ask confirmation before irreversible destructive actions (`lib remove`, `scene delete --with-skills`, `compile --takeover`).

If the environment has zero network access to GitHub Releases and no local `skillscene` binary exists, tell the user to install manually from https://github.com/yjrhgvbn/skillscene/releases; for pure-documentation scene grouping only, you may temporarily organize a folder as `scene-<id>/SKILL.md` routing to `references/<sub-skill>/guide.md` (never keep nested `SKILL.md` files under `references/`).
