# SkillScene

[简体中文](./README.md) | **English**

Consolidate AI agent skills (`SKILL.md`) scattered across tools into one local library, bundle them into low-context **Scenes**, and sync cleanly across mainstream AI tools.

![SkillScene Overview](./docs/overview-en.jpg)

## How It Works

Solves three common headaches when your skill library grows: **context bloat**, **unpredictable triggering**, and **multi-tool drift**.

- **Shrink Context with Scenes**: Keep all skills in one local library (unmounted = zero context), pin everyday skills directly, and bundle related skills into toggleable topic scenes—with clean subdirectory bundling for scripted skills.
- **Control When Skills Trigger**: Set scene boundaries and per-skill "when to use" rules & override notes without touching upstream files—preserved across updates.
- **Discover, Update & Edit**: Built-in `skills.sh` search/preview install, `manual`/`notify`/`auto` updates, and local editing with notes.
- **AI-First + Local Web UI**: Manage everything by talking to your AI, or open the zero-dependency local dashboard (`skillscene ui`). Every change saves an automatic snapshot for one-command `undo`.

---

## Install (Zero-Compile, No Rust Required)

### Option 1: One-Line Installer (Recommended)

Installs the single binary, configures `PATH`, detects installed AI tools, and deploys the bundled `skillscene` skill automatically:

**macOS / Linux:**

```sh
curl -fsSL https://raw.githubusercontent.com/yjrhgvbn/skillscene/main/install.sh | sh
```

**Windows (PowerShell):**

```powershell
irm https://raw.githubusercontent.com/yjrhgvbn/skillscene/main/install.ps1 | iex
```

Or download a prebuilt archive from [GitHub Releases](https://github.com/yjrhgvbn/skillscene/releases/latest) and run `./skillscene init`.

### Option 2: Add Directly via `skills.sh`

```sh
npx skills add yjrhgvbn/skillscene
```

No pre-installed CLI required—on first run in your AI assistant, the bundled script automatically fetches the SHA-256-verified official binary.

---

## Getting Started

### 1. Let Your AI Manage It (Recommended)

Right after installing, paste this prompt into your AI assistant for your first setup:

> Use skillscene to scan the existing skills across my AI tools, adopt them into the central library, propose topic-based scenes by purpose, and after I confirm, organize and sync them.

For everyday maintenance, just ask naturally:

- "Search `skills.sh` for React performance skills, install the best one, and add it to my frontend scene."
- "In my frontend scene, only read `improve-animations` when tuning animation performance, and add a note to prefer Tailwind transitions."
- "Check all my skills for updates or broken upstream repos and clean them up."
- "Disable the `game-design` scene to save context, but keep the skills in my library."
- "Open the SkillScene local dashboard."

### 2. Local Web UI & Essential CLI

Run `skillscene ui` anytime to open the embedded local dashboard (`127.0.0.1:17320`) for visual toggling, browsing, discovery, and editing:

![SkillScene Workbench](./docs/ui-workbench-en.jpg)

<details>
<summary>More screenshots: Scene Detail & Custom Trigger Rules</summary>

![SkillScene Scene Detail](./docs/ui-scene-en.jpg)

</details>

Most-used CLI commands (run `skillscene --help` for the full list):

```bash
skillscene ui                  # Open the local Web UI dashboard
skillscene status --compact    # View active skills, scenes, and per-tool context budgets
skillscene lib discover react  # Search community skills on skills.sh
skillscene lib update          # Update all installed skills
skillscene doctor              # Diagnose drift, broken symlinks, missing upstreams & budget pressure
skillscene undo                # Roll back to the previous automatic snapshot
skillscene upgrade             # Upgrade SkillScene CLI to the latest release
```

---

License: [MIT License](./LICENSE) · Architecture, source build & contributor guide: [AGENTS.md](./AGENTS.md)
