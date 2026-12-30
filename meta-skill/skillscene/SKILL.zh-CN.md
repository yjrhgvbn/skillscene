---
name: skillscene
description: >-
  通过 skillscene CLI 管理 AI 技能库、工作台常驻技能、主题场景分组、skills.sh 发现安装、自动/手动更新与多工具同步。
  仅在安装、创建、编辑、更新、整理、同步或排查技能与场景时使用。
---

# SkillScene 技能管理协议（简体中文）

始终调用固定路径 `~/.skillscene/bin/skillscene`（回退：PATH 中的 `skillscene`）。需要解析结构化结果时加上 `--json`。

## 1. 核心铁律与防坑指南
1. **严禁手改底层文件**：禁止直接编辑 `~/.skillscene/scenes.yaml`、`state.db` 或任意 AI 工具的 `skills/` 目录，所有变更必须通过 `skillscene` CLI 执行（每次变更前自动生成快照，随时可用 `skillscene undo` 回滚）。
2. **禁止猜参数**：不确定子命令或参数时，先执行 `skillscene <命令> --help`。
3. **常驻开关优先用 `lib pin` / `lib unpin`**：
   - 单独开关工作台常驻且**不动场景归属**：用 `lib pin <id>` / `lib unpin <id>`（或 `scene demote <id> --direct-only`）。
   - 注意陷阱：`scene promote <id> --to tier0` 默认会移出原场景（加 `--keep-scenes` 才保留）；`scene demote <id> --to tier2` 会同时移除常驻和所有场景成员。
4. **带脚本技能收进场景子目录用 `force-subdir`，别误用 `--mount inline`**：
   - 控制带脚本技能是否收进 `scene-<id>/references/<技能>/`（消除外层 Stub）：全局用 `settings --force-scene-subdir true|false`，单场景用 `scene edit <id> --force-subdir inherit|auto|force`，单成员用 `scene edit-skill <场景> <技能> --placement auto|force-subdir|stub`。
5. **批量变更先加 `--no-sync`，最后一次 `compile`**：所有变更命令默认立即自动同步；连续修改多个技能/场景时在全局加 `--no-sync`（或 `SKILLSCENE_NO_SYNC=1`），最后统一运行一次 `skillscene compile --shared`。
6. **保持对话上下文精简**：盘点/整理优先用 `status --compact`、`scene list --with-skills`、`scene show <id> --no-render`、`lib list --compact`、`lib check-updates --cached --only issues`、`find --limit 5`、`load <id> --resource <路径>`，不要把整库 dump 进对话。
7. **修改技能正文优先用 `lib edit`**：保留原始来源与本地备注，不要用 `lib create --overwrite` 粗暴覆盖。上游仓库已删/失效时，用 `lib detach-source <id>` 转为本地技能即可消除 `source_missing` 告警。

## 2. 高频任务路由表
- **盘点当前状态与整理技能**：先跑 `status --compact --json` + `scene list --with-skills --json` + `lib list --compact --json`；查闲置技能加 `--placement unassigned`。
- **查找/安装新技能**：先 `lib discover "<关键词>"` 或 `lib inspect <本地目录|git URL>`，再用 `lib install-remote <owner/repo> <skill-id>` 或 `lib add <源> [--batch]`。
- **检查更新与修复失效上游**：零网络快查用 `lib check-updates --cached --only issues`（或 `lib list --compact --update-status issues`）；联网检测用 `lib check-updates --only issues`；批量更新用 `lib update`；上游已删且想保留本地副本用 `lib detach-source <id>`。
- **建场景、迁移与优化路由**：`--no-sync` 下执行 `scene create` → `scene add-skill` / `scene edit-skill` / `scene move-skill`，用 `scene edit <id> --enabled true|false --force-subdir inherit|auto|force` 控启停与子目录打包，最后统一 `compile --shared`。
- **排查故障与回滚**：先跑 `doctor --json` + `lib scan --json`（含 `broken_symlinks` 检测）；回滚配置用 `snapshots` + `undo [snap_id]`。

## 3. 常用命令速查
- **初始化、面板与升级**：
  - `init [--lang zh-CN|en] [--no-skill] [--no-sync]` | `ui [--port 17320]` | `upgrade [--check] [--version <ver>] [--force]`
- **中央技能库 `lib`**：
  - `lib list [--compact] [--placement direct|scene|unassigned] [--update-status outdated|source_missing|error|issues|up_to_date|local_only]`
  - `lib discover "<关键词>" [--limit 15]` | `lib install-remote <owner/repo> <skill-id> [--overwrite]`
  - `lib scan` | `lib adopt <路径|id>` | `lib inspect <目录|git> [--ref <ref>]` | `lib add <本地|git> [--ref <ref>] [--subpath <子路径>] [--batch]`
  - `lib create <id> --description "<说明>" [--body "<正文>" | --body-file <文件>]`
  - `lib edit <id> [--name "<名>"] [--description "<说明>"] [--body "<正文>" | --body-file <文件>]`
  - `lib pin <id> [--reason "<原因>"]` | `lib unpin <id>` | `lib note <id> [备注] [--clear]`
  - `lib check-updates [--cached] [--only outdated|missing|error|issues]` | `lib update [id] [--allow-removals]`
  - `lib detach-source <id>` | `lib remove <id> [--prune-refs]`
- **场景编排 `scene`（支持多对多与工作台常驻并存）**：
  - `scene list [--with-skills]` | `scene show <id> [--no-render]`
  - `scene create <id> --description "<说明>" [--mode explicit|auto] [--not-for "<排除项>"]`
  - `scene edit <id> [--description ...] [--enabled true|false] [--force-subdir inherit|auto|force] [--not-for ...|--clear-not-for]`
  - `scene delete <id> [--with-skills]`（`--with-skills` 连带清理仅属该场景的独占技能）
  - `scene add-skill <场景> <技能> [--role ...] [--use-when ...] [--note ...] [--mount auto|inline|stub]`（已有成员时局部合并）
  - `scene edit-skill <场景> <技能> [--role|--clear-role] [--use-when|--clear-use-when] [--note|--clear-note] [--placement auto|force-subdir|stub] [--enabled true|false]`
  - `scene move-skill <源场景> <目标场景> <技能> [--role ...] [--use-when ...]` | `scene remove-skill <场景> <技能>`
  - `scene promote <id> --to tier0 [--keep-scenes]` | `scene demote <id> --to tier1|tier2 [--direct-only]`
- **工具、设置、同步与诊断**：
  - `settings [--update-mode manual|notify|auto] [--update-interval-hours <N>] [--github-mirror <URL|off>] [--force-scene-subdir true|false]`
  - `schedule status | enable [--every <小时>] [--allow-removals] | disable | run-now`
  - `tools list [--detected]` | `tools detect` | `tools set-targets <工具列表>` | `tools add-custom` | `tools remove-custom`
  - `compile [--target <工具>] [--force] [--shared] [--dry-run] [--check] [--takeover]` | `clean`
  - `find "<查询>" [--limit 5]` | `load <id> [--resource <相对路径>]` | `status [--compact]` | `doctor` | `audit [--days 30]` | `snapshots` | `undo [snap_id]`
  - `bridge set-lang <zh-CN|en>` | `bridge reset`

## 4. 确认边界
仅在不可逆删除或接管清理前（`lib remove`、`scene delete --with-skills`、`compile --takeover`）简要确认；常规安装、编辑、更新、常驻开关、场景编排与同步均可直接流畅执行。
