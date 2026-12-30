# SkillScene

**简体中文** | [English](./README.en.md)

把分散在各个 AI 工具里的技能（`SKILL.md`）收进统一本地库，按主题打包为低上下文占用的**场景（Scene）**，并一键同步到主流 AI 工具。

![SkillScene 概览](./docs/overview-zh.jpg)

## 核心理念

解决技能装多后的三个痛点：**上下文膨胀**、**触发时机不可控**、**多工具难同步**。

- **按场景压缩上下文**：把所有技能收进中央库（未启用零上下文），高频技能独立常驻，同类技能编成轻量主题场景按需加载，带脚本技能也可干净收进场景子目录。
- **自己定义何时触发**：无需改上游源码，可为场景和每个技能单独设置「何时使用」与专属说明，上游更新不丢失。
- **发现、更新与编辑闭环**：内置 `skills.sh` 搜索预览一键装、自动/手动更新（支持镜像加速）与本地编辑备注。
- **AI 对话为主 + 本地面板**：日常直接对 AI 说即可整理，也自带单文件零依赖本地 Web 面板（`skillscene ui`），变更自动留存快照，随时 `undo`。

---

## 安装（免编译、无需 Rust）

### 方式一：一键安装（推荐）

自动安装单文件 CLI、配置 `PATH`、探测本机已装 AI 工具，并将内置 `skillscene` 管理技能同步到位：

**macOS / Linux：**

```sh
curl -fsSL https://raw.githubusercontent.com/yjrhgvbn/skillscene/main/install.sh | sh
```

**Windows（PowerShell）：**

```powershell
irm https://raw.githubusercontent.com/yjrhgvbn/skillscene/main/install.ps1 | iex
```

<details>
<summary>国内网络加速安装（如直连 GitHub 超时，可使用镜像前缀）</summary>

安装脚本默认「直连 GitHub 优先 + 超时自动重试与镜像回退 + SHA-256 校验」，可加 `--no-modify-path` / `--no-mirror` 调整行为。若无法访问 `raw.githubusercontent.com`，可直接走镜像拉取并持久化镜像配置：

**macOS / Linux：**

```sh
curl -fsSL https://gh-proxy.com/https://raw.githubusercontent.com/yjrhgvbn/skillscene/main/install.sh | sh -s -- --mirror https://gh-proxy.com/
```

**Windows（PowerShell）：**

```powershell
$env:SKILLSCENE_GITHUB_MIRROR='https://gh-proxy.com/'; irm https://gh-proxy.com/https://raw.githubusercontent.com/yjrhgvbn/skillscene/main/install.ps1 | iex
```

</details>

也可从 [GitHub Releases](https://github.com/yjrhgvbn/skillscene/releases/latest) 手动下载压缩包，解压后执行 `./skillscene init`。

### 方式二：通过 `skills.sh` 直接添加技能

```sh
npx skills add yjrhgvbn/skillscene
```

适合不想提前装 CLI 的用户：首次在 AI 中调用时会自动下载带 SHA-256 校验的官方二进制并执行。

---

## 开始使用

### 1. 直接让 AI 帮你管（推荐）

安装完成后，在任意 AI 工具里直接发下面这段提示词，就能完成首次整理：

> 用 skillscene 帮我扫描本机各个 AI 工具里现有的技能，收进中央技能库，按用途帮我规划几个主题场景，给出方案确认后编排并同步。

日常也可以直接用自然语言指挥 AI：

- “帮我在 `skills.sh` 上找几个 React 性能优化相关的技能，装完放进前端场景”
- “在前端场景里，规定只有做动效优化时才读 `improve-animations`，并加上优先使用 Tailwind 过渡类的说明”
- “检查一下我全部技能有没有更新或上游失效的，能更新的帮我更新”
- “先把 `game-design` 场景关掉省上下文，技能保留在库里”
- “打开 SkillScene 本地管理面板”

### 2. 本地可视化面板与常用命令

随时在终端运行 `skillscene ui` 打开单文件本地面板（`127.0.0.1:17320`），直观管理工作台、全部技能、发现市场与工具设置：

![SkillScene 工作台](./docs/ui-workbench-zh.jpg)

<details>
<summary>查看更多界面：场景详情与自定义触发条件</summary>

![SkillScene 场景详情](./docs/ui-scene-zh.jpg)

</details>

常用终端命令如下（完整列表见 `skillscene --help`）：

```bash
skillscene ui                  # 打开本地可视化管理面板
skillscene status --compact    # 查看当前启用的技能、场景与各工具上下文占用
skillscene lib discover react  # 搜索 skills.sh 社区技能
skillscene lib update          # 一键更新全部技能
skillscene doctor              # 检查漂移、断裂软链、失效上游与预算压力
skillscene undo                # 一键回滚到上一次自动快照
skillscene upgrade             # 升级 SkillScene CLI 到最新版本
```

---

开源协议：[MIT License](./LICENSE) · 架构设计、源码构建与贡献指南见 [AGENTS.md](./AGENTS.md)
