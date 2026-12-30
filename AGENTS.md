# AGENTS.md — SkillScene Development & Design Guide

This document captures SkillScene's architecture, product/engineering principles, and development workflows for contributors and AI coding agents.

---

## 1. Architecture Overview

SkillScene is a single-binary, local-first Rust CLI + embedded React Web UI (`tiny_http` on `127.0.0.1`) that manages global AI agent skills (`SKILL.md`) and topic-based scenes across 57+ AI tools.

```text
src/
  schema/      # YAML & frontmatter models (scenes.yaml, SKILL.md)
  store/       # Central library (~/.skillscene/store/), SQLite state.db (v6 migrations),
               # scanner, git/local updater, skills.sh discover, mirror, snapshots
  compiler/    # Compile planner (planner.rs), Tier 1 scene renderer (tier1.rs),
               # end-to-end compile/sync/clean (mod.rs)
  adapters/    # 57+ built-in AI tool registry (registry.rs) & symlink/copy sync engine (sync_engine.rs)
  cli/         # Clap CLI definitions (mod.rs), command handlers (commands.rs),
               # read-only inspect/status/doctor (inspect.rs), OS schedule (schedule.rs), self-upgrade (upgrade.rs)
  web/         # Local HTTP API + static asset serving of embedded ui/dist/ (mod.rs)
web-ui/        # React 19 + TypeScript + Base UI + Tailwind CSS v4 frontend source
ui/dist/       # Committed production frontend bundle embedded into the Rust binary
meta-skill/    # Bundled bilingual `skillscene` management skill (SKILL.zh-CN.md / SKILL.en.md)
skills/        # Public `skills.sh` package (`npx skills add yjrhgvbn/skillscene`) + run.sh/run.ps1 bootstrapper
tests/         # End-to-end CLI integration playbooks (integration_tests.rs)
```

---

## 2. Core Product & Engineering Principles

### 2.1 Single Source of Truth & Mutation Safety
- `~/.skillscene/` (central library `store/` + `scenes.yaml` + `state.db`) is the single source of truth. **Never** hand-edit `scenes.yaml`, `state.db`, or target AI tool `skills/` directories — always mutate through the `skillscene` CLI or Web API.
- **Global-only simplicity**: SkillScene intentionally manages global tool installations only (no per-repository config files, lockfiles, or `.git/info/exclude` hooks). Users needing project-specific conventions can commit skills directly in their repo or toggle a global scene on/off.
- **Strictly read-only checks**: `--dry-run`, `--check`, `status`, `doctor`, `lib scan`, and preview endpoints must never write to disk or `state.db`.
- **Automatic rollback & non-destructive partial updates**: Mutating operations take automatic snapshots (`undo`) and preserve unspecified user metadata (`scene add-skill` merges existing members without clobbering; `lib edit` preserves source metadata & local notes; `lib pin`/`lib unpin` toggle standalone mount without touching scene memberships).
- **Local-only security**: The embedded HTTP server binds exclusively to `127.0.0.1` and enforces `Host` / `Origin` / CSRF token validation on all mutating endpoints.

### 2.2 Three-Concept Global Placement & Scripted-Skill Subdirectory Policy
1. **Central Library (`store/`)**: All installed skills live in `~/.skillscene/store/<id>/`. Unmounted skills consume zero prompt context.
2. **Workbench Standalone (`direct`)**: Skills pinned directly onto all enabled AI tools via `lib pin` / `lib unpin` (or `scene promote --to tier0 --keep-scenes` / `scene demote --direct-only`).
3. **Topic Scenes (`scenes`)**: Related skills bundled into `scene-<id>/SKILL.md` routing to `references/<skill>/guide.md`. Skills support many-to-many membership across multiple scenes and standalone pins simultaneously.
4. **3-Level `force_subdir` Policy**: Controls whether scripted skills inside a scene are bundled into `scene-<id>/references/<skill>/` (zero outer stubs) instead of deploying an outer native Tier 0 stub:
   - Global default: `settings --force-scene-subdir <true|false>`
   - Per scene override: `scene edit <id> --force-subdir <inherit|auto|force>`
   - Per member override: `scene edit-skill <scene> <skill> --placement <auto|force-subdir|stub>`

### 2.3 Agent-First CLI Ergonomics
- **Structured JSON everywhere**: Every command supports `--json` with deterministic envelopes (`ok`, `data`, `warnings`, `errors`, `next_actions`).
- **Context-budget-friendly compact views**:
  - `status --compact` (omits `deployed` paths while preserving `deployed_count` and Stub `capabilities`)
  - `lib list --compact [--placement direct|scene|unassigned] [--update-status ...|issues]`
  - `scene list --with-skills`, `scene show <id> --no-render`
  - `lib check-updates --cached --only <outdated|missing|error|issues>`
- **Non-destructive editing & maintenance primitives**:
  - `lib pin` / `lib unpin` & `scene demote --direct-only` (toggle standalone mount without disturbing scenes)
  - `lib edit` (update frontmatter/body while keeping source tracking and SQLite notes intact)
  - `lib detach-source` (convert deleted/moved upstream skills to `local_only` to clear `source_missing` warnings)
  - `scene edit --enabled <bool> --force-subdir <inherit|auto|force>`, `scene edit-skill --placement ...`, `scene move-skill`
- **Actionable diagnostics**:
  - `lib scan` detects broken symlinks via `fs::symlink_metadata` (not `Path::exists`) and reports them under `broken_symlinks`.
  - `doctor` surfaces missing upstream sources, broken symlinks, budget pressure, overlap, and missing routing metadata.

### 2.4 Web UI Design Principles
- **Workbench Clarity**: Scenes and standalone direct skills appear as peer sections in the Workbench. Disabled items use `opacity-75`; enabled items remain crisp and full-contrast. Skills belonging to an active scene are hidden from dimmed standalone desktop clutter.
- **Single-Line Compact Skill Cards (`SkillsView`)**:
  - Skill card footers stay strictly on a **single horizontal line** with zero wrapping and zero horizontal overflow across desktop grid widths (`1280px`–`1440px+`):
    - 0 scenes: `[+ 场景]`
    - 1 scene: truncated `[scene-name…]` + `[+]`
    - ≥2 scenes: truncated `[first-scene…]` + `[×N]`
  - Keep full scene names in DOM / `title` for accessibility and searchability; clicking `[×N]` or `[+]` opens `ScenePickerPopover` for instant multi-scene assignment.
- **Bilingual Parity**: Every new UI string must be added to both `zh-CN` and `en` in `web-ui/src/i18n/translations.ts`.

---

## 3. Development & Build Guide

### Prerequisites
- **Rust stable** (with `clippy`) for CLI, compiler, store, and Web API.
- **Node.js + `pnpm`** only when modifying the React frontend under `web-ui/`.

### Build from Source

```bash
git clone https://github.com/yjrhgvbn/skillscene.git
cd skillscene

# Required whenever web-ui/ changes (rebuilds ui/dist/ embedded into the Rust binary):
(cd web-ui && pnpm install && pnpm build)

# Build debug or release binary:
cargo build --release

# Optional: install locally and sync bundled skillscene management skill
./target/release/skillscene init
```

> **Important**: `src/web/mod.rs` embeds `ui/dist/` at compile time, and `src/cli/commands.rs` embeds `meta-skill/skillscene/SKILL.*.md` via `include_str!`. Always run `pnpm build` inside `web-ui/` before `cargo build` / `cargo test` whenever frontend files change, and commit updated `ui/dist/` artifacts so `cargo build` and CI work without Node build steps. If `tsc -b` reports stale incremental errors, remove `web-ui/tsconfig.tsbuildinfo` and re-run `pnpm build`.

### Frontend Hot-Reload Dev Mode

```bash
# Terminal 1: run local API server on default port 17320 (matches web-ui/vite.config.ts /api proxy)
cargo run -- ui --no-open

# Terminal 2: run Vite dev server (http://127.0.0.1:5173)
cd web-ui && pnpm dev
```

When verifying the **embedded** production bundle without Vite (`cargo run -- ui`), use an ephemeral port (e.g., `--port 17329 --no-open`) so you do not restart an existing `17320` UI instance.

### Verification & CI Parity

Run the full CI check suite before committing or opening a PR (matches `.github/workflows/ci.yml`):

```bash
# 1. Frontend typecheck & bundle (when web-ui/ changed)
(cd web-ui && pnpm build)

# 2. Rust unit + integration tests
cargo test --locked

# 3. Clippy with warnings denied
cargo clippy --all-targets --locked -- -D warnings

# 4. Static checks on embedded JS and POSIX scripts
node --check ui/dist/assets/app.js
sh -n install.sh && sh -n skills/skillscene/scripts/run.sh
```

### Local Testing Hygiene
- **Isolate all automated tests**: Unit and integration tests must use temporary homes (`Harness::new()` / `SkillScenePaths::from_home(...)`) and never read or write the developer's real `~/.skillscene`.
- **Avoid port `17320` collisions**: `skillscene ui` gracefully restarts an existing listener on the same port. During dev/browser verification, start test binaries on an ephemeral port (e.g., `--port 17329 --no-open`) and avoid triggering mutating actions if pointed at your real `~/.skillscene`.

---

## 4. Maintenance & Release Checklist

1. **Keep AI skill docs in sync with CLI changes**: Whenever subcommands or flags change, update all three locations together:
   - `meta-skill/skillscene/SKILL.zh-CN.md` & `meta-skill/skillscene/SKILL.en.md` (embedded in binary via `bridge`)
   - `skills/skillscene/SKILL.md` (published to `skills.sh`)
   - `README.md` & `README.en.md` (user-facing overview & common commands)
2. **Database migrations**: Bump `DB_SCHEMA_VERSION` in `src/store/db.rs` (currently `6`) and write idempotent, backward-compatible migrations with a test covering upgrade from previous schemas.
3. **Version bumps & releases**: Keep `version` synchronized in `Cargo.toml` and `web-ui/package.json` before tagging `vX.Y.Z` (which triggers `.github/workflows/release.yml`).
