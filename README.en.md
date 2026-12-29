# SkillScene

[简体中文](./README.md) | **English**

Manage all your AI agent skills (`SKILL.md`) across coding tools and assistants from a single local library — with built-in `skills.sh` discovery, automatic/manual updates, topic-based scene bundling, and one-click auto-sync.

![SkillScene Overview](./docs/overview-en.jpg)

- **57+ AI Tools Auto-Detected & One-Click Sync**: Built-in support for Claude Code, Codex, Antigravity, Cursor, Gemini CLI, Windsurf, Kiro, and 50+ more tools plus custom directories. Toggle any tool to sync automatically.
- **Workbench Peer Management + Dedicated Scene Detail**: Manage standalone skills and scenes side-by-side with per-item switches, multi-select batch actions (create scene, update, toggle, delete), AI-assisted scene creation prompts, and one-click cleanup of exclusive test skills when deleting a scene.
- **Built-in `skills.sh` Discovery, Auto-Updates & IDE File Explorer**: Search and preview popular `skills.sh` community skills and install in one click; check/apply updates individually or in batch; create and edit `SKILL.md` and bundled assets (Markdown preview/edit, code, images, and live font specimens).
- **3-Level Force-Into-Scene-Subdirectory, Workspace Subdirs & Bilingual UI**: Control whether scripted skills inside scenes bundle into `scene-<id>/references/<skill>/` (globally, per scene, or per skill); pin skills/scenes to monorepo subdirectories automatically or forcefully; switch between Simplified Chinese and English for both the UI and the bundled `skillscene` AI skill.

---

## Install (Zero-Compile, No Rust Required)

### Option 1: Install Directly via `skills.sh` (Zero CLI Pre-Install)

```sh
npx skills add yjrhgvbn/skillscene
```

Start using `skillscene` in your AI assistant right away — on first run, the bundled bootstrapper automatically downloads the SHA-256-verified official release binary and executes commands (including launching the local Web UI).

### Option 2: One-Line CLI Installer (Auto-Detects Tools & Deploys Skill)

**macOS / Linux:**

```sh
curl -fsSL https://raw.githubusercontent.com/yjrhgvbn/skillscene/main/install.sh | sh
```

**Windows (PowerShell):**

```powershell
irm https://raw.githubusercontent.com/yjrhgvbn/skillscene/main/install.ps1 | iex
```

Or download a prebuilt single-binary archive directly from [GitHub Releases](https://github.com/yjrhgvbn/skillscene/releases/latest), extract it, and run one command:

```sh
./skillscene init
```

<details>
<summary>Developers: Build from source (requires Rust; Node / pnpm only if editing frontend)</summary>

```bash
git clone https://github.com/yjrhgvbn/skillscene.git
cd skillscene
# If you modified web-ui/, rebuild the embedded static bundle first:
# (cd web-ui && pnpm install && pnpm build)
cargo build --release
./target/release/skillscene init
```

</details>

---

## Quick Start

Run in your terminal:

```sh
skillscene ui
```

Your browser opens the embedded React + Base UI dashboard (single binary, zero runtime dependencies):

1. **Workbench**: View and toggle all scenes and standalone skills side-by-side, run multi-select batch operations, or click any scene card to open its dedicated detail page.
2. **All Skills**: High-density local skill catalog (card grid / compact list) for update checks, creating/importing skills, multi-scene assignment, and two-pane file browsing & editing.
3. **Discover**: Search and browse popular `skills.sh` skills with live `SKILL.md` preview and one-click install + auto-sync.
4. **Settings & Tools**: Toggle synced AI tools, configure auto-sync & auto-update, set scripted-skill scene subdirectory defaults & workspace subdirectory rules, and switch UI / management skill languages (Simplified Chinese / English).

---

## Common CLI Commands

```bash
skillscene init                                              # One-step setup: install CLI, detect AI tools, deploy `skillscene` skill & sync
skillscene ui                                                # Open the local Web UI dashboard
skillscene upgrade                                           # Check & upgrade SkillScene CLI (--check for check-only; alias: self-update)
skillscene lib discover react                                # Search community skills on skills.sh
skillscene lib install-remote vercel-labs/skills find-skills # Install a skill from skills.sh
skillscene lib create my-rule --description "..."            # Create a local skill manually
skillscene lib check-updates                                 # Check all installed skills for upstream updates
skillscene lib update                                        # Update all skills (or pass <id> for a single skill)
skillscene scene delete my-scene --with-skills               # Delete a scene and remove its exclusive skills
skillscene project subdir set-mode force                     # Force workspace subdirectory placement mode
skillscene bridge set-lang en                                # Switch management skill language (zh-CN / en)
skillscene compile --scope all                               # Sync to all enabled AI tools
skillscene undo                                              # Restore the previous automatic snapshot
```

---

## Local-First & Security

- **Fast Single-Binary Runtime**: React 19 + Base UI + Tailwind CSS v4 frontend embedded directly into a single Rust binary, backed by a multi-threaded local HTTP server (`127.0.0.1` only) with Host / Origin / CSRF protection.
- **Automatic Undo Snapshots**: Every mutating operation automatically saves a snapshot so you can roll back anytime.

License: [MIT License](./LICENSE)
