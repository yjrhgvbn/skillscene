# SkillScene

**简体中文** | [English](./README.en.md)

把电脑里分散在各个 AI 工具里的技能（`SKILL.md`）统一收进本地库，内置 `skills.sh` 热门技能发现、自动/手动检查更新、场景编排与一键自动同步到所有 AI 工具。

![SkillScene 概览](./docs/overview-zh.jpg)

- **57+ AI 工具自动检测与一键自动同步**：内置 Claude Code、Codex、Antigravity、Cursor、Gemini CLI、Windsurf、Kiro 等 57 款常用工具并支持自定义目录；开关即生效，默认自动同步。
- **工作台同级管理 + 独立场景详情页**：技能与场景在工作台平级展示、自由启停；支持多选批量创建场景/更新/启停/删除、AI 提示词一键辅助建场景，以及删除场景时一键清理该场景独占的测试技能。
- **内置 `skills.sh` 发现、自动更新与 IDE 双栏文件浏览**：直接搜索浏览 `skills.sh` 热门技能并实时预览文档、一键安装；支持自动/手动检查与批量更新；支持手动新建与编辑 `SKILL.md` 及附属文件（Markdown、代码、图片与字体实时预览）。
- **带脚本技能三层子目录控制 + 项目子目录放置 + 中英双语**：支持全局 / 单场景 / 单技能三层控制是否将带脚本技能强制收进场景子目录（`scene-xxx/references/<技能>/`）；支持 Monorepo 项目子目录自动或强制同步；支持简体中文 / English 界面与内置 AI 管理技能（`skillscene`）独立切换。

---

## 安装（免编译、无需 Rust）

### 方式一：通过 `skills.sh` 直接安装技能（零提前装 CLI）

```sh
npx skills add yjrhgvbn/skillscene
```

装完即可直接在 AI 对话里使用 `skillscene`；首次调用时内置脚本会自动下载官方单文件 Release 二进制（SHA-256 校验）并立即执行，也可以直接让 AI 启动可视化面板。

### 方式二：一键安装 CLI 并自动部署同步（推荐）

**macOS / Linux：**

```sh
curl -fsSL https://raw.githubusercontent.com/yjrhgvbn/skillscene/main/install.sh | sh
```

**Windows（PowerShell）：**

```powershell
irm https://raw.githubusercontent.com/yjrhgvbn/skillscene/main/install.ps1 | iex
```

脚本会自动安装 CLI、检测本机已安装的 AI 工具，并将 `skillscene` 管理技能直接部署同步到对应目录。

也可以前往 [GitHub Releases](https://github.com/yjrhgvbn/skillscene/releases/latest) 手动下载对应系统的单文件压缩包，解压后只需执行一行：

```sh
./skillscene init
```

<details>
<summary>开发者：从源码编译（需要 Rust；修改前端时需 Node / pnpm）</summary>

```bash
git clone https://github.com/yjrhgvbn/skillscene.git
cd skillscene
# 如修改了 web-ui/ React 前端，先重新打包嵌入静态产物：
# (cd web-ui && pnpm install && pnpm build)
cargo build --release
./target/release/skillscene init
```

</details>

---

## 快速开始

在终端运行：

```sh
skillscene ui
```

浏览器打开内置 React + Base UI 本地管理面板（单文件打包，零外部运行时依赖）：

1. **工作台**：同级展示全部场景与独立技能，随时开关启停、多选批量操作，点击场景卡片进入独立详情页管理成员与脚本存放方式。
2. **全部技能**：完整本地技能目录（卡片网格 / 紧凑列表），支持检查与一键更新、新建/导入技能、多场景分配与 IDE 双栏文件编辑预览。
3. **发现技能**：直接搜索浏览 `skills.sh` 社区热门技能，实时预览 `SKILL.md` 后一键安装并自动同步。
4. **设置与工具**：开关同步目标 AI 工具、配置自动同步/自动更新、设置场景内带脚本技能存放策略与项目工作区子目录规则，以及切换界面与管理技能语言（简体中文 / English）。

---

## 常用命令

```bash
skillscene init                                              # 一键初始化：安装 CLI、探测 AI 工具并直接部署 skillscene 技能
skillscene ui                                                # 打开本地可视化管理面板
skillscene upgrade                                           # 检查并升级 SkillScene CLI 到最新版本（--check 仅检查，别名 self-update）
skillscene lib discover react                                # 搜索 skills.sh 社区技能
skillscene lib install-remote vercel-labs/skills find-skills # 一键安装 skills.sh 技能
skillscene lib create my-rule --description "..."            # 手动创建技能
skillscene lib check-updates                                 # 检查全部技能是否有远端更新
skillscene lib update                                        # 一键更新全部技能（指定 <id> 可更新单个）
skillscene scene delete my-scene --with-skills               # 删除场景并一并清理独占技能
skillscene project subdir set-mode force                     # 切换项目工作区子目录强制模式
skillscene bridge set-lang en                                # 切换管理技能语言（zh-CN / en）
skillscene compile --scope all                               # 同步到所有启用的 AI 工具
skillscene undo                                              # 一键撤销回滚到上一次快照
```

---

## 本地优先与安全

- **单文件极速运行**：React 19 + Base UI + Tailwind CSS v4 前端打包内嵌在单个 Rust 二进制中，多线程 HTTP 服务与内存缓存实现毫秒级启动；仅监听本机 `127.0.0.1` 并带 Host / Origin / CSRF 保护。
- **自动快照可随时回滚**：每次变更前自动生成本地快照，随时可一键撤销恢复。

开源协议：[MIT License](./LICENSE)
