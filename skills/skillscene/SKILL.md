---
name: skillscene
description: >-
  Manage AI agent skills (SKILL.md) and scenes across 57+ AI tools — discover and install from skills.sh,
  check/apply updates, bundle skills into scenes, force scripted skills into scene subdirectories,
  sync across tools, or open the local Web UI. Use when installing, creating, editing, updating,
  organizing, syncing, or troubleshooting AI skills or scenes.
---

# SkillScene

Manage local AI skills and scenes through the deterministic `skillscene` CLI (works across Claude Code, Codex, Antigravity, Cursor, Gemini CLI, Windsurf, Kiro, and 50+ more tools).

## How to Run (Zero-Install Bootstrap)

Always invoke the bundled wrapper script so users do **not** need to pre-install the CLI:

- **macOS / Linux:** `scripts/run.sh <command> [args...]`
- **Windows (PowerShell):** `powershell -ExecutionPolicy Bypass -File scripts/run.ps1 <command> [args...]`

If `~/.skillscene/bin/skillscene` (or `skillscene` on `PATH`) is already installed, the wrapper executes it directly in milliseconds. On the very first run without a local binary, the wrapper automatically downloads the matching official prebuilt binary from GitHub Releases (`yjrhgvbn/skillscene`), verifies its SHA-256 checksum, installs it into `~/.skillscene/bin/skillscene`, and runs your command immediately.

Append `--json` whenever you need structured output.

## Core Rules

1. NEVER hand-edit `scenes.yaml`, `.skillscene.yaml`, `.skillscene.local.yaml`, `skillscene.lock`, or any host AI tool's `skills/` directory — always use `skillscene`.
2. NEVER guess flags — run `scripts/run.sh <command> --help` when unsure.
3. Keep workflows frictionless: routine installs, updates, scene edits, and syncs run smoothly and automatically create undo snapshots (`undo`). Only ask confirmation before destructive deletes (`lib remove`, `scene delete --with-skills`, `compile --takeover`).
4. Keep chat context lean: prefer `status`, `find --limit 5`, and `load --resource <rel-path>` over dumping full skill libraries.
5. Many-to-many placement is supported: a skill can belong to multiple scenes and also stay active directly in Layer 1 (`direct`).

## Command Quick Map

- **Initialize / Local Web UI / Self-Upgrade:**
  - `init [--lang zh-CN|en] [--no-skill] [--no-sync]` (install CLI, auto-detect AI tools, deploy skill & sync)
  - `ui [--port <port>]` (launch embedded React local dashboard)
  - `upgrade [--check] [--version <ver>]` (upgrade SkillScene CLI to latest GitHub Release)
- **Discover & Install (`skills.sh` / Local / Git):**
  - `lib discover "<query>" [--limit 15]`
  - `lib install-remote <owner/repo> <skill-id> [--overwrite]`
  - `lib scan` | `lib adopt <path|id>` | `lib inspect <dir|git>` | `lib add <local|git> [--batch]`
- **Create, Edit & Update:**
  - `lib create <id> --description "<desc>" [--body "<md>" | --body-file <path>]`
  - `lib check-updates` | `lib update [id] [--allow-removals]`
  - `lib list` | `lib note <id> [text] [--clear]` | `lib remove <id> [--prune-refs]`
- **Scenes & Layer 1:**
  - `scene list` | `scene show <id>` | `scene create <id> --description "<desc>"` | `scene edit <id>`
  - `scene delete <id> [--with-skills]` (`--with-skills` also deletes skills exclusive to that scene)
  - `scene add-skill <scene> <skill> [--mount auto|inline|stub]` | `scene remove-skill <scene> <skill>`
  - `scene promote <id> --to tier0 [--keep-scenes]` | `scene demote <id> --to tier1|tier2`
- **Project & Workspace Subdirectories:**
  - `project init` | `project sync` | `project diff` | `project set-strategy <local-exclude|repo-committed>`
  - `project subdir list` | `project subdir set-mode <auto|force>` | `project subdir add <rel-path> [--mode auto|force] [--skills a,b] [--scenes s1]`
- **Tools, Sync & Diagnostics:**
  - `settings [--auto-sync true|false] [--auto-check-updates true|false] [--auto-update true|false] [--update-interval-hours <N>] [--github-mirror <URL|off>]` (configure auto-sync, update interval, and GitHub mirror acceleration; pass global `--no-sync` or `SKILLSCENE_NO_SYNC=1` to defer sync)
  - `schedule status | enable [--every <hours>] [--allow-removals] | disable | run-now` (OS-level periodic background auto-updates)
  - `tools list [--detected]` | `tools detect` | `tools set-targets <tools...>` | `tools add-custom`
  - `compile [--scope global|project|all] [--force] [--shared] [--dry-run] [--check]` | `clean`
  - `find "<query>" [--limit 5]` | `load <id> [--resource <rel>]` | `status` | `doctor` | `snapshots` | `undo [snap_id]`

## Offline / Restricted Fallback

If the environment has zero network access to GitHub Releases and no local `skillscene` binary exists, inform the user how to install manually from https://github.com/yjrhgvbn/skillscene/releases; for pure-documentation scene grouping only, you may temporarily organize a folder as `scene-<id>/SKILL.md` routing to `references/<sub-skill>/guide.md` (never keep nested `SKILL.md` files under `references/`).
