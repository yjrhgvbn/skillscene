---
name: manage-skillscene
description: >-
  Manage AI agent skills, scenes, project configs, and context budgets via skillscene CLI.
  Use ONLY when organizing, installing, auditing, promoting/demoting, syncing, or troubleshooting skills or scenes.
---

# SkillScene Management Protocol

Always invoke the fixed CLI bridge `~/.skillscene/bin/skillscene` (fallback: `skillscene` on PATH). Append `--json` whenever parsing output programmatically.

## Hard Rules
1. NEVER hand-edit `scenes.yaml`, `.skillscene.yaml`, `.skillscene.local.yaml`, `skillscene.lock`, or any host agent `skills/` directory. All mutations MUST go through `skillscene`.
2. NEVER guess flags or schemas—run `skillscene <cmd> --help` first when unsure.
3. Follow **Inspect -> Plan (`--dry-run`) -> Confirm -> Execute** for every mutating or compile action.
4. Keep chat concise: use `status`, `doctor`, `find --limit 5`, and `load --resource <rel-path>` instead of dumping raw libraries into context.
5. Respect honest observability in `audit`: Tier 2 reports exact `load` counts; Tier 0 / Tier 0-Stub / Tier 1 are static health/drift checks only—never fabricate invocation counts.

## Command Quick Map (run `--help` for exact flags)
- **Library**: `lib scan` | `lib adopt` | `lib add <local|git>` | `lib list` | `lib note <id> [text] [--clear]` *(local SQLite only; never edits `SKILL.md`)* | `lib trust <id>` | `lib untrust <id>` | `lib update` | `lib remove <id> [--prune-refs]`
- **Scenes**: `scene list` | `scene show` | `scene create` | `scene edit` | `scene delete` | `scene add-skill --mount auto|inline|stub` | `scene remove-skill` | `scene set-note` | `scene promote <id> --to tier0` | `scene demote <id> --to tier1|tier2`
- **Project**: `project init` | `project sync` | `project diff` | `project set-strategy <local-exclude|repo-committed>`
- **Tools (57 built-in: 50 coding + 7 assistant, plus custom paths)**: `tools list [--detected] [--category coding|assistant|custom]` | `tools detect` | `tools add-custom <key> --name <display> --global-dir <dir> [--project-dir <dir>] [--no-symlink]` | `tools remove-custom <key>` | `tools set-targets <targets...> [--scope global|project]`
- **Compile**: `compile [--scope global|project|all] [--target <t>] [--dry-run] [--check] [--force] [--shared] [--takeover] [--allow-downgrade]` | `clean`
- **Tier 2 Runtime**: `find "<query>" [--scene <s>] [--limit 5]` | `load <id> [--resource <rel-path>]`
- **Observe & UI**: `status` | `doctor` | `audit [--days 30]` | `snapshots` | `undo [snap_id]` | `bridge install|status` | `ui [--port <p>]`

## Mandatory Human Confirmation Gates (STOP and ask first)
Always stop, explain the impact clearly, and get explicit user approval before:
- Deleting a library skill (`lib remove [--prune-refs]`), deleting a scene (`scene delete`), or resolving `E_HELD_BACK_REMOVALS`.
- Running full takeover (`compile --takeover`): MUST preview with `--dry-run` first, list every legacy symlink/unmanaged directory to be cleaned across target dirs and `~/.agents/skills/` (noting backups in `kept-copies/takeover-*` and `.system` preservation), and request `--shared` confirmation.
- Approving script trust (`lib trust <id>`) or adopting/promoting untrusted skills flagged with `has_scripts` / `risk_level != clean` (trust is hash-bound and auto-revokes on change).
- Overwriting unmanaged or user-edited directories on `E_TARGET_CONFLICT` (`--force`; explain backup in `~/.skillscene/kept-copies/`).
- Touching multi-tool shared directories such as `~/.agents/skills` (13 shared hosts) on `E_SHARED_DIR_IMPACT` (`--shared`; list every affected host).
- Forcing `--allow-downgrade`, switching `git_strategy` to `repo-committed`, or modifying tracked files blocked by `E_TRACKED_FILE_MUTATION`.

## Error Code Handling
- `E_CAPABILITY_VIOLATION`: Skill with scripts/`allowed-tools`/`context: fork`/`hooks`/`paths` cannot be mounted `--mount inline` (or under `block` policy) -> use `--mount stub` (silent native copy), `scene promote --to tier0`, or keep in Tier 2.
- `E_BUDGET_EXCEEDED`: Exceeds 1,024-char `description`, Claude 1,536-char combined cap, or 24 KB Tier 1 body -> tighten description, split scene, or demote to Tier 2.
- `E_TARGET_CONFLICT` / `E_SHARED_DIR_IMPACT` / `E_TRACKED_FILE_MUTATION` / `E_HELD_BACK_REMOVALS`: Surface error details and `next_actions` to the user; never bypass silently.

## Four-Tier Model (when curating or optimizing)
- **Tier 0 (`direct`)**: High-frequency core skills (project <=8-15, global <=8) and `/slash` commands needing full top-level descriptions. Never fold <=5 skills into a scene.
- **Tier 0-Stub (`mount: auto|stub`)**: Scripted or elevated-capability skills inside a scene auto-compile as silent native top-level copies (`description: "Via scene-<id>"`) keeping scripts/+x/fork/permissions intact without polluting the central store or global trigger budget; watch `max_stub_entries_warn` (15) for Codex catalog noise.
- **Tier 1 (`scenes` inline)**: Pure knowledge/reference skills copied to `references/<id>/guide.md` (`implicit` <=5-8, `explicit`/`agents_md` <=10-20; key words in first 220 bytes; `<scene-id>` <=58 chars).
- **Tier 2 (library pool)**: Long-tail/dormant skills (>=25+); zero prompt cost, loaded on demand via `find` + `load`.
