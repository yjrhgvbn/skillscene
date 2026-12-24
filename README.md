# SkillScene

把你电脑里分散在各个 AI 工具里的技能（`SKILL.md`）收进同一个本地库，按场景整理后一键同步到所有 AI 工具。

- **57+ AI 工具统一同步**：内置 Claude Code、Codex、Antigravity、Cursor、Gemini CLI、Windsurf、Kiro 等 57 款常用工具，也支持自定义目录。
- **按场景打包，不爆上下文**：常用技能常驻开启，同主题技能按场景分组，不常用的暂存备查，避免技能装多后被 AI 工具截断。
- **可视化面板 + AI 对话双入口**：运行 `skillscene ui` 打开本地网页操作，也可以直接用自然语言让 AI 帮你整理和同步。

---

## 安装（免编译、无需 Rust）

**macOS / Linux：**

```sh
curl -fsSL https://raw.githubusercontent.com/yjrhgvbn/skillscene/main/install.sh | sh
```

**Windows（PowerShell）：**

```powershell
irm https://raw.githubusercontent.com/yjrhgvbn/skillscene/main/install.ps1 | iex
```

也可以前往 [GitHub Releases](https://github.com/yjrhgvbn/skillscene/releases/latest) 手动下载对应系统的单文件压缩包，解压后执行 `./skillscene bridge install --with-meta-skill --promote-meta-skill`。

> 安装完成后，按终端提示将 `~/.skillscene/bin` 加入 `PATH` 即可直接使用 `skillscene`（或直接运行 `~/.skillscene/bin/skillscene ui`）。

<details>
<summary>开发者：从源码编译（需要 Rust）</summary>

```bash
git clone https://github.com/yjrhgvbn/skillscene.git
cd skillscene
cargo build --release
./target/release/skillscene bridge install --with-meta-skill --promote-meta-skill
```

</details>

---

## 怎么用（3 步走）

在终端运行：

```sh
skillscene ui
```

浏览器打开本地面板后，按顺序操作即可：

1. **导入技能**：点「扫描本机技能」收编电脑里已有的技能，或点「添加技能」选择本地文件夹 / 粘贴 Git 仓库地址一键批量导入（已入库的会自动隐藏，不刷屏）。
2. **整理分类**：给技能安排位置——**常驻开启**（随时直接用）、**放进场景**（按工作主题打包）或**暂存未常驻**（需要时再查）；也可以随手写本机备注。
3. **选工具一键同步**：勾选你要同步的 AI 工具，先预览变更清单，确认后一键同步；不满意随时点「撤销回滚」。

**也可以直接跟 AI 说**（安装时已自动配好管理技能）：

> - “帮我扫描电脑上现有的 skills，按常驻和场景做个精简方案，先给我看别直接覆盖。”
> - “把 `~/Downloads/my-skills` 里的新技能批量导入，并把前端相关的放进同一个场景。”
> - “帮我体检一下现在的技能有没有超限、冲突或者没审阅过的脚本。”

---

## 常用命令

```bash
skillscene ui                                 # 打开本地可视化管理面板
skillscene lib scan                           # 扫描本机 AI 工具里已有的技能
skillscene lib add ~/my-skills-folder --batch # 批量导入本地文件夹或 Git 仓库里的技能
skillscene tools detect                       # 查看本机已安装了哪些 AI 工具
skillscene compile --scope all --dry-run      # 预览将同步到各 AI 工具的文件变更
skillscene compile --scope all                # 执行同步
skillscene doctor                             # 一键体检超长描述、冲突与未审阅脚本
skillscene undo                               # 一键撤销回滚到上一次快照
```

---

## 安全与更多

- **纯本地运行**：面板仅监听本机 `127.0.0.1` 并带访问校验，不上传任何技能或隐私数据，关掉即退出、无后台常驻。
- **不误删原有文件**：遇到未托管或你手改过的目录会先停步提示，覆盖前自动备份到 `~/.skillscene/kept-copies/`，永不触碰 `.system` 等系统目录。
- **脚本防篡改**：含可执行脚本的技能需你确认信任；文件一旦发生变动，信任会自动失效并重新提醒。

想了解底层架构、跨工具适配细节与完整设计，见 [docs/architecture.md](./docs/architecture.md)。

开源协议：[MIT License](./LICENSE)
