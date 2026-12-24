# SkillScene

**AI-Native 声明式技能与场景编译器（Rust 单二进制 CLI + 内嵌本地 Web UI）**

> 不再在切换工作场景时给 AI 工具批量安装/卸载几十个目录，也不再忍受系统提示词超限截断、含脚本技能难进场景、多窗口并发踩踏与跨工具沙箱拦截。**一份中央真源 + 声明式场景配置，由 AI 与本地可视化面板协同编排，由确定性 Rust 编译器生成各宿主最优交付产物。**

---

## 为什么做四层编译器？

现有的 Agent Skills 管理方式普遍陷入两难：

1. **传统全量平铺同步（1-hop 批量铺 N×M 目录）**：装了 40+ 技能后迅速爆掉宿主上下文预算（如 Claude Code 默认仅留 **1%** 上下文给技能列表、Codex 分组目录单条描述压缩至 ~256 字节），触发静默截断与路由塌缩；切换全局 Preset 还会导致多会话窗口互相覆盖。
2. **纯静态“单场景索引 Skill”（一刀切 2-hop）**：纯外部路径索引会被 Gemini CLI 等宿主硬拦截（`PATH_NOT_IN_WORKSPACE`），嵌套 `SKILL.md` 会被 Codex 深度 6 递归误扫平铺，且把带 `scripts/`、`allowed-tools` 或 `context: fork` 的技能硬塞进场景包会导致原生能力丢失与权限混染。

**SkillScene（方案 C）** 用「**四层确定性分级编译 + AI-Native 治理闭环**」彻底化解这一矛盾：

- **Tier 0 — 原生直挂（`direct`）**：高频必用、`/slash` 命令型核心技能（项目级优先 5~15 个，全局 ≤ 8 个），保留 100% 宿主原生能力、完整顶层描述与 1-hop 极速召回。
- **Tier 0-Stub — 静默原生挂载（`mount: auto|stub`）**：编排在场景内、但带可执行脚本或 `allowed-tools`/`context: fork`/`hooks`/`paths` 的技能，默认自动以物理副本挂载在顶层目录（保留 `scripts/`、`+x` 权限与全部高阶 frontmatter，**仅副本 `description` 改写为极简 `Via scene-<id>`，零篡改中央库**），场景路由表标 `[Native Stub]`，既保原生能力又不污染日常路由预算；脚本信任经 `lib trust` 绑定内容 SHA-256，变更即自动失效。
- **Tier 1 — 物化自包含场景包（`scenes` 内联成员）**：场景内的纯知识/规范型成员（`implicit` ≤ 5~8 个，`explicit`/`agents_md` ≤ 10~20 个），编译期全量物理复制至 `references/<id>/guide.md` 防 Codex 递归误扫、白名单重写相对路径、硬校验 1,024 字符与 24 KB 截断线；显式 `--mount inline` 对脚本/高权限技能依然硬阻断 `E_CAPABILITY_VIOLATION`。
- **Tier 2 — 本地按需检索池（`find` / `load`）**：所有未挂载进上层的长尾技能自动进入本地 SQLite FTS5/BM25 索引，零常驻系统提示词开销，运行时按需检索并注入绝对 `SKILL_ROOT` 安全加载。

完整工程设计、**57 个内置 AI 工具（50 编程工具 + 7 个人助手）+ 自定义路径**适配机制、核心宿主避坑表与 `ReplacePolicy` 安全状态机见 [docs/architecture.md](./docs/architecture.md)。

---

## 快速上手

### 1. 构建并一步安装 CLI Bridge + Meta-Skill

需要 Rust 工具链（`cargo` / `rustc`）：

```bash
git clone https://github.com/<your-org>/skillscene.git
cd skillscene
cargo build --release
```

推荐使用 `bridge install` 一步原子安装固定路径 CLI Bridge（`~/.skillscene/bin/skillscene` + `.version` 版本戳，避免手工 `cp` 缺失 `.version` 触发 `doctor` 告警），并自动导入内嵌的 [meta-skill/manage-skillscene/SKILL.md](./meta-skill/manage-skillscene/SKILL.md)（≤ 80 行）且设为全局 Tier 0 直挂：

```bash
./target/release/skillscene bridge install --with-meta-skill --promote-meta-skill

# 可选：加入 PATH 方便终端直接调用
export PATH="$HOME/.skillscene/bin:$PATH"

# 核验 Bridge 与版本状态
skillscene bridge status
```

> 支持通过 `SKILLSCENE_HOME=/path/to/dir` 或 `--home` 覆写默认中央库目录 `~/.skillscene`（便于沙箱隔离与测试）。若仅需刷新二进制而不改动 Meta-Skill，可直接运行 `./target/release/skillscene bridge install`。

### 2. 准备声明式配置文件

参考完整配置示例快速起步：
- 全局声明配置：[docs/examples/scenes.yaml](./docs/examples/scenes.yaml) → 放至 `~/.skillscene/scenes.yaml`
- 项目声明配置：[docs/examples/.skillscene.yaml](./docs/examples/.skillscene.yaml) → 放至 `<repo>/.skillscene.yaml`

### 3. 首次编译生效 & 启动本地 Web UI

```bash
skillscene compile --scope global --dry-run
skillscene compile --scope global

# 按需启动内嵌本地 Web UI（仅绑 127.0.0.1 + CSPRNG CSRF token，零后台常驻）
skillscene ui
```

本地 Web UI 采用**纯人话 3+1 导航**、**顶栏待同步提示条与一键安全同步**，以及**已检测工具优先 + 57+ 可搜索工具选择器**（支持按「编程工具 / 个人助手 / 自定义」筛选、别名搜索与弹窗添加自定义目录）。完成后即可通过自然语言（AI + `manage-skillscene`）、CLI 或本地面板协同管理你的全部技能与场景。

---

## 常用 CLI 命令

所有命令均支持 `--json`（统一返回 `{ok, data, warnings, errors, next_actions}`），所有写盘命令支持 `--dry-run` 预览变更。

```bash
# 1. 收编、管理中央技能库与哈希绑定脚本信任
skillscene lib scan --json
skillscene lib adopt <skill-id>
skillscene lib add https://github.com/owner/repo.git
skillscene lib list
skillscene lib note <skill-id> "备注内容"    # 仅存本机 SQLite，绝不改动原 SKILL.md 或哈希（支持查看与 --clear 清空）
skillscene lib trust playwright-e2e          # 实时校哈希批准脚本（内容变更自动失效）
skillscene lib untrust playwright-e2e        # 撤销脚本信任
skillscene lib remove old-skill --prune-refs # 删库并自动清理全局/项目 direct 与 scenes 引用（建快照）

# 2. 57 个内置 AI 工具（50 编程 + 7 个人助手）自动探测、同步目标与自定义路径
skillscene tools detect                                  # 精准探测本机已安装工具（忽略空 ~/.agents，隔离检测 Gemini CLI）
skillscene tools list --detected                         # 仅展示本机已安装工具 + 自定义工具
skillscene tools list --category assistant               # 按分类浏览全部工具（coding / assistant / custom）
skillscene tools set-targets claude-code codex openclaw --scope global  # 持久化目标列表（支持 cursor/windsurf/claude_code 等别名）
skillscene tools add-custom my-agent --name "My Agent" --global-dir "~/.my-agent/skills" --project-dir ".my-agent/skills"  # 支持 --no-symlink 强制复制
skillscene tools remove-custom my-agent                  # 删除自定义工具（自动建快照）

# 3. 声明式编排场景、挂载策略与四层升降级（只校验并改声明，不脏写宿主目录）
skillscene scene create frontend-craft --mode explicit --description "Frontend UI, CSS, React & a11y guidelines."
skillscene scene add-skill frontend-craft react-best-practices --mount auto
skillscene scene add-skill frontend-craft playwright-e2e --mount stub
skillscene scene show frontend-craft         # 展示成员解析挂载（Inline / Stub / DirectReference）与实时预览
skillscene scene delete old-scene            # 安全删除场景（自动建快照可撤销）
skillscene scene promote playwright-e2e --to tier0 --scope project
skillscene scene demote legacy-sass --to tier2 --scope global

# 4. 项目接入、原子编译与完全接管模式（唯一写宿主目录入口）
skillscene project init --git-strategy local-exclude
skillscene compile --scope all --dry-run     # 先看预算、冲突、Stub 底噪与文件 diff
skillscene compile --scope all               # 原子编译落盘（项目级 .agents/skills 自动去重，全局共享目录 13 工具感知）
skillscene compile --scope global --takeover --dry-run  # 预览全面接管：清理旧软链/未托管目录（自动跳过 .system 等隐藏目录）
skillscene compile --scope global --takeover --shared   # 确认后接管（真实目录先备份至 kept-copies/takeover-*）
skillscene compile --scope project --check   # CI 漂移校验

# 5. Tier 2 运行时按需检索与安全加载
skillscene find "tailwind accessibility modal" --limit 5 --json
skillscene load web-accessibility-audit
skillscene load web-accessibility-audit --resource references/aria-checklist.md

# 6. 只读可观测、体检、原子回滚与本地 Web UI
skillscene status                            # 一眼看清各宿主 Tier 0 / Stub / Tier 1 清单与预算占比
skillscene doctor                            # 体检 1024B/256B/24KB/Stub 底噪/未审脚本/重叠与漂移
skillscene audit --days 30                   # Tier 2 精确加载统计 + Tier 0/Stub/1 静态健康体检
skillscene undo                              # 恢复配置并确定性重编回滚
skillscene ui                                # 启动本地纯人话 3+1 可视化面板（顶栏一键同步 + 57+ 工具搜索选择器）
```

---

## AI-Native 对话管理示例

装好 `manage-skillscene` 后，AI 会严格遵循 **Inspect → Plan (`--dry-run`) → 人工确认门禁 → Execute** 流程，绝不私自手改配置文件：

- **冷启动收编聚类**
  > “我电脑里装了 40 多个 skill，Claude Code 已经截断报错了，帮我扫描收编并按场景做个分层方案。”
  > → AI 调 `lib scan --json` 读取轻量元数据与能力标签，提出 Tier 0 / Tier 0-Stub / Tier 1 / Tier 2 草案与预算前后对比，确认后执行 `adopt` + `compile --dry-run`（遇 `.agents/skills` 共享目录会停下来请示 `--shared`）。
- **场景内无缝混编脚本技能**
  > “把 `playwright-e2e` 加到 `frontend-craft` 场景里，但别让它平时污染无关对话。”
  > → AI 调 `scene add-skill frontend-craft playwright-e2e --mount auto`，默认编译为 Tier 0-Stub（副本描述仅 `Via scene-frontend-craft`，保留脚本 `+x` 与权限边界），并引导你审阅脚本后执行 `lib trust playwright-e2e`。
- **新仓库无侵入接入**
  > “分析这个 Next.js 仓库，配一套不污染 `git status` 的项目级 skill。”
  > → AI 识别技术栈并 `find` 匹配中央库，推荐项目级 Tier 0 核心直挂 + `git_strategy: local-exclude`（产物写公共 `.git/info/exclude`，兼容 Worktree），预览 diff 后编译落地。
- **可观测与健康自愈**
  > “帮我体检一下现在的 skills，看看有没有超 Codex 256B 预算、Stub 底噪过高或未审阅的脚本。”
  > → AI 调 `status` + `doctor --json` + `audit`，诚实区分静态体检与 Tier 2 加载频次，给出互斥描述优化、脚本审阅与升降级修复包。

---

## 路线图

| 阶段 | 状态 | 核心交付范围 |
| :--- | :---: | :--- |
| **MVP-0（最小闭环）** | ✅ 已完成 | 单 crate Rust 二进制 `skillscene`；`lib scan/adopt/add(local\|git)`；`scenes.yaml` & `.skillscene.yaml`；Tier 0/1 确定性编译管线（物理物化、`guide.md` 改名、白名单路径重写、能力/预算/24KB 门禁、`ReplacePolicy`、`.agents/skills` 去重）；首批 3 工具（**Claude Code、Codex CLI、Antigravity**）；SQLite FTS5 `find`/`load --resource`；只读 `status`/`doctor`/`audit`；≤ 80 行 `manage-skillscene` Meta-Skill 与 `bridge install`。 |
| **MVP-1（生产可用与可视化）** | 🚧 主体已落地 | ✅ 已落地：对齐 `xingkongliang/skills-manager` 的 **57 个内置 AI 工具（50 编程工具 + 7 个人助手 / 龙虾）+ 自定义工具路径**、本机精准自动探测（`skillscene tools`）、13 工具 `~/.agents/skills/` 共享感知与项目 `.agents/skills/` 去重、**Tier 0-Stub 静默原生挂载**与哈希绑定 `lib trust/untrust`、`lib note` 本机备注、`compile --takeover` 安全接管、Git Worktree 安全 `.git/info/exclude`、`skillscene.lock`（commit + SHA-256 锁定）、`compile --check`、`repo-committed` 与安全 `AGENTS.md` 托管块、`undo` 原子回滚、`E_HELD_BACK_REMOVALS` 上游更新防删保护、**嵌入式零依赖本地 Web UI（`skillscene ui`：纯人话 3+1 导航、顶栏一键同步、批量收编、已检测优先 + 57+ 搜索选择器）**。<br>📋 待补齐：`skills.sh` 市场 API 与 `.zip` 安装源。 |
| **V2（按需演进）** | 🔭 远景 | 跨仓 `extends` 团队预设继承；只读解析宿主本地会话日志驱动跨 Tier 真实频次 `audit`；对齐 **MCP SEP-2640** 的 3 工具只读运行时检索 Server。 |
