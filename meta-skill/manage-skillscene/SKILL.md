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
5. Respect honest observability in `audit`: Tier 2 reports exact `load` counts; Tier 0/1 are static health/drift checks only—never fabricate Tier 0/1 invocation counts.

## Command Quick Map (run `--help` for exact flags)
- **Library**: `lib scan` | `lib adopt` | `lib add <local|git>` | `lib list` | `lib update` | `lib remove`
- **Scenes**: `scene list` | `scene show` | `scene create` | `scene edit` | `scene add-skill` | `scene remove-skill` | `scene set-note` | `scene promote <id> --to tier0` | `scene demote <id> --to tier1|tier2`
- **Project**: `project init` | `project sync` | `project diff` | `project set-strategy <local-exclude|repo-committed>`
- **Compile**: `compile [--scope global|project|all] [--target <t>] [--dry-run] [--check] [--force] [--shared] [--allow-downgrade]` | `clean`
- **Tier 2 Runtime**: `find "<query>" [--scene <s>] [--limit 5]` | `load <id> [--resource <rel-path>]`
- **Observe & Undo**: `status` | `doctor` | `audit [--days 30]` | `snapshots` | `undo [snap_id]` | `bridge install|status`

## Mandatory Human Confirmation Gates (STOP and ask first)
Always stop, explain the impact clearly, and get explicit user approval before:
- Deleting a library skill (`lib remove`) or resolving `E_HELD_BACK_REMOVALS` (upstream file deletions).
- Overwriting unmanaged or user-edited directories on `E_TARGET_CONFLICT` (`--force`; explain automatic backup to `~/.skillscene/kept-copies/`).
- Touching multi-tool shared directories such as `~/.agents/skills` on `E_SHARED_DIR_IMPACT` (`--shared`; list every affected host).
- Adopting or promoting untrusted third-party skills flagged with `has_scripts` or `risk_level != clean`, or forcing `--allow-downgrade`.
- Switching project `git_strategy` to `repo-committed`, or modifying tracked files blocked by `E_TRACKED_FILE_MUTATION`.

## Error Code Handling
- `E_CAPABILITY_VIOLATION`: Skill has scripts, `allowed-tools`, `context: fork`, `hooks`, `paths`, or `disable-model-invocation: true` -> keep in Tier 0 (`scene promote --to tier0`) or Tier 2; do not force into Tier 1.
- `E_BUDGET_EXCEEDED`: Exceeds 1,024-char `description`, Claude 1,536-char combined cap, or 24 KB Tier 1 body -> tighten description, split scene, or demote long-tail skills to Tier 2.
- `E_TARGET_CONFLICT` / `E_SHARED_DIR_IMPACT` / `E_TRACKED_FILE_MUTATION` / `E_HELD_BACK_REMOVALS`: Surface the exact error payload and next_actions to the user; never bypass silently.

## Tiering Heuristics (when curating or optimizing)
- **Tier 0 (`direct`)**: Default for project core skills (<=8-15), frequent `/slash` commands, cross-scene base skills, or anything with scripts / permissions / fork / hooks / paths. Never fold <=5 skills into a scene.
- **Tier 1 (`scenes`)**: Pure knowledge/reference domains only. Keep `<scene-id>` <=58 chars (`^[a-z0-9]+(-[a-z0-9]+)*$`), `implicit` <=5-8 skills, `explicit`/`agents_md` <=10-20 skills. Front-load core routing keywords in the first 220 bytes of `description` (Codex ~256B grouped cap) and define mutually exclusive `not_for` boundaries.
- **Tier 2 (library pool)**: Long-tail/dormant skills (>=25+); zero system-prompt cost, loaded on demand via `find` + `load`.
