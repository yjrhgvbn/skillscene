---
name: skillscene
description: >-
  通过 skillscene CLI 管理 AI 技能、工作台常驻技能、场景分组、skills.sh 搜索安装、自动/手动更新与子目录同步。
  仅在安装、创建、编辑、更新、整理、同步或排查技能与场景时使用。
---

# SkillScene 技能管理协议（简体中文）

始终调用固定路径 `~/.skillscene/bin/skillscene`（回退：PATH 中的 `skillscene`）。需要解析结构化结果时加上 `--json`。

## 核心规则
1. 严禁手动直接修改 `scenes.yaml`、`.skillscene.yaml`、`.skillscene.local.yaml`、`skillscene.lock` 或任意 AI 工具的 `skills/` 目录，所有变更必须通过 `skillscene` 执行。
2. 不确定参数时先运行 `skillscene <命令> --help`，禁止猜测参数。
3. 保持顺畅低摩擦：日常安装、更新、创建、编辑、分配场景与一键同步直接流畅执行；每次修改前都会自动生成快照，随时可用 `skillscene undo` 回滚。
4. 保持对话精简：优先使用 `status`、`find --limit 5` 和 `load --resource <路径>`，避免把整库 dump 到上下文。
5. 支持多对多与工作台并存：同一个技能可以同时属于多个场景，也可以同时独立常驻开启，互不冲突。

## 常用命令速查
- **初始化、可视化面板与自升级**：
  - `init [--lang zh-CN|en] [--no-skill] [--no-sync]`（安装 CLI、自动探测 AI 工具并直接部署同步本技能）
  - `ui [--port <端口>]` | `upgrade [--check] [--version <ver>] [--force]`（别名 `self-update`）
- **发现与安装（`skills.sh` / 本地 / Git）**：
  - `lib discover "<关键词>" [--limit 15]`（搜索 `skills.sh` 技能市场）
  - `lib install-remote <owner/repo> <skill-id> [--overwrite]`（从 `skills.sh` 一键安装）
  - `lib scan` | `lib adopt <路径|id>` | `lib inspect <目录|git>` | `lib add <本地|git> [--batch]`
- **手动创建、编辑与更新**：
  - `lib create <id> --description "<说明>" [--body "<正文>" | --body-file <文件>]`
  - `lib check-updates`（并发快速检测全部技能更新）| `lib update [id] [--allow-removals]`（更新单个或全部）
  - `lib list` | `lib note <id> [备注] [--clear]` | `lib remove <id> [--prune-refs]`
- **工作台与场景（多对多）**：
  - `scene list` | `scene show <id>` | `scene create <id> --description "<说明>"` | `scene edit <id>`
  - `scene delete <id> [--with-skills]`（加 `--with-skills` 可一并删除仅属于该场景的技能，非常适合技能测试后清理）
  - `scene add-skill <场景> <技能> [--mount auto|inline|stub]` | `scene remove-skill <场景> <技能>`
  - `scene promote <id> --to tier0 [--keep-scenes]`（单独常驻开启，加 `--keep-scenes` 保留原场景归属）| `scene demote <id> --to tier1|tier2`
- **项目与子目录部署**：
  - `project init` | `project sync` | `project diff` | `project set-strategy <local-exclude|repo-committed>`
  - `project subdir list` | `project subdir set-mode <auto|force>`
  - `project subdir add <相对子目录> [--mode auto|force] [--skills a,b] [--scenes s1]` | `project subdir remove <相对子目录>`
  - **子目录规则**：当模式为 `auto`（AI 自动判断）时，根据子目录技术栈（如 `package.json`、`Cargo.toml`）自动建议并归置对应技能；当模式为 `force`（强制子目录）时，强制将指定技能/场景同步到 `<项目>/<子目录>/<工具技能目录>/`。
- **AI 工具、同步与检索**：
  - `settings [--auto-sync true|false] [--auto-check-updates true|false] [--auto-update true|false] [--update-interval-hours <N>] [--github-mirror <URL|off>]`（查看/切换持久化偏好与 GitHub 镜像加速；`auto_sync` 开启时，变更命令自动同步，批量连续执行可加全局 `--no-sync` 或 `SKILLSCENE_NO_SYNC=1`）
  - `schedule status | enable [--every <小时>] [--allow-removals] | disable | run-now`（配置系统级后台定时自动更新：launchd / systemd / cron / schtasks）
  - `tools list [--detected]` | `tools detect` | `tools set-targets <工具列表>` | `tools add-custom` | `tools remove-custom`
  - `compile [--scope global|project|all] [--force] [--shared] [--dry-run] [--check]` | `clean`
  - `find "<查询>" [--limit 5]` | `load <id> [--resource <相对路径>]` | `status` | `doctor` | `snapshots` | `undo [snap_id]`
  - `bridge set-lang <zh-CN|en>`（切换本管理技能语言）

## 确认边界
仅在执行不可逆删除（`lib remove`、`scene delete --with-skills`、`compile --takeover`）前简要确认；常规安装、更新、创建编辑、场景分配和同步均可直接执行，自动留存快照随时可撤销。
