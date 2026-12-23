# SkillScene 工程架构文档

**SkillScene（`skillscene`）** 是一个 **AI-Native 声明式技能与场景编译器**。它以中央技能库和声明式配置文件为单一真源，按技能的使用频率、能力边界与宿主运行时约束，将技能确定性编译为三层交付产物（**Tier 0 原生直挂 + Tier 1 物化自包含场景包 + Tier 2 本地按需检索**），彻底解决多工具技能管理中的上下文预算爆炸、跨目录沙箱拦截、多窗口并发踩踏以及静态路由表静默腐烂问题。

---

## 一、总体架构

```mermaid
flowchart LR
    User["用户自然语言 / CLI 终端"] --> Meta["manage-skillscene Meta-Skill (<= 80 行)"]
    Meta --> CLI["skillscene 确定性 CLI (--json / --dry-run)"]
    User -.->|"直接只读体检 status / doctor"| CLI

    CLI --> Store["中央单一真源 ~/.skillscene/ (store + scenes.yaml + state.db)"]
    Project["项目声明 .skillscene.yaml + .skillscene.local.yaml"] --> Compiler
    Store --> Compiler["三层确定性编译器 + ReplacePolicy 安全引擎"]

    Compiler --> T0["Tier 0 原生直挂 (高频 / slash / 权限 / 脚本)"]
    Compiler --> T1["Tier 1 物化自包含场景包 (物理拷贝 + guide.md + 路径重写)"]
    Store --> T2["Tier 2 本地 FTS5/BM25 检索 (skillscene find / load)"]

    Compiler --> Targets["Top 5 宿主目录 (.agents/skills 去重 + .claude/skills)"]
```

### 设计哲学：确定性编译基建 × AI 语义治理

- **为什么不做“全量平铺同步”？** 当本机或项目积累 30~60+ 技能时，1-hop 隐式路由会迅速撞上宿主系统提示词硬预算（如 Claude Code 默认仅占上下文窗口 **1%**、Codex 默认 8,000 字符且分组条目压缩至约 256 字节），引发静默截断与路由塌缩；同时批量切换全局 Preset 会导致多窗口并发踩踏。
- **为什么不做“纯外部索引型场景 Skill”？** 实测主流宿主对跨工作区读取与软链存在硬拦截（Gemini CLI 强制 `realpath` 校验直接报错 `PATH_NOT_IN_WORKSPACE`、OpenCode/Roo/Cline 高频弹窗、Antigravity 项目级与 Windows 拒读外指 symlink、Cloud Agents 100% 断链），且 Codex 深度 6 不剪枝递归扫描会把嵌套子 `SKILL.md` 全量平铺注册，击穿单场景意图。
- **为什么不做“一刀切全折叠 2-hop”？** 2-hop 路由存在 `P(Hop1) × P(Hop2)` 乘法衰减、1,024 字符描述压缩漏斗与 Hop2 懒惰短路；更重要的是，子技能脱离宿主原生注册后会永久丢失 `/slash` 快捷命令、`allowed-tools` 最小权限隔离、`context: fork`、`hooks`、`paths` 及 Claude Code 压缩重附保护。
- **为什么管理面用「薄 Meta-Skill + 确定性 CLI」而非“常驻管理 MCP”？** 管理技能是低频操作；挂载 10+ 管理类 MCP 工具会向每次无关编程对话常驻征收 2k~4k tokens 上下文税。1 个 ≤ 80 行的 `manage-skillscene` Meta-Skill + 固定路径 Rust 单二进制 CLI（冷启动 ~5–15 ms），平时近乎零上下文税，且把所有高危状态机（Schema 校验、文件锁、防误删、快照回滚）锁在确定性代码里，绝不让 LLM 手编配置文件。

---

## 二、Tier 0 / Tier 1 / Tier 2 三层分级设计

| 层级 | 定位与适用技能 | 建议容量 | 编译产物形态 | 核心价值与边界 |
| :--- | :--- | :--- | :--- | :--- |
| **Tier 0：原生直挂** | 高频必用、`/slash` 动作型、跨场景基座，以及**任何含 `scripts/`、`allowed-tools`、`context: fork`、`hooks`、`paths`、`disable-model-invocation: true`、`agents/openai.yaml` 的技能** | 全局 ≤ 8 个；项目级默认优先 5~15 个 | `<target_skills_dir>/<skill-id>/SKILL.md`（原貌直挂；按适配器决定顶层 symlink 或 copy） | 保留 100% 宿主原生能力、最小权限隔离与 1-hop 极速召回；**≤ 5 个技能绝不折叠**。 |
| **Tier 1：物化自包含场景包** | 中低频、**纯知识 / 规范 / 评审清单型**领域技能集合 | `implicit` ≤ 5~8 个；`explicit` / `agents_md` ≤ 10~20 个 | `<target_skills_dir>/scene-<id>/` 物理自包含目录（仅顶层 `SKILL.md` ≤ 24 KB，子文件全量物理复制至 `references/<sub-id>/guide.md`） | 压缩常驻元数据预算、支持多会话并发不踩踏；**严禁混入脚本或高权限技能**（硬拦 `E_CAPABILITY_VIOLATION`）。 |
| **Tier 2：本地按需检索** | 所有已入库但未挂载进 Tier 0/1 的长尾与沉睡技能 | 无上限（30~300+） | 零宿主目录文件；存于 `~/.skillscene/store/` 并建 SQLite FTS5/BM25 索引 | 零常驻系统提示词税；通过 `skillscene find` 返回 Top-5 精简摘要，`load` 输出正文并注入绝对 `SKILL_ROOT`，`load --resource <rel>` 经白名单安全读附带文件。 |

### Tier 1 物化编译产物结构与 6 条编译期硬约束

```text
<target_skills_dir>/scene-<scene-id>/
├── SKILL.md                       # 唯一保留 SKILL.md 文件名的编译入口（<= 24 KB）
├── .skillscene-managed.json       # 受管指纹与成员 SHA-256（隐藏文件，自动被 Codex/OpenCode 忽略）
└── references/                    # 全量物理复制，严禁外指 symlink
    ├── <sub-skill-a>/
    │   ├── guide.md               # 原 SKILL.md 剥离不兼容字段并改名为 guide.md
    │   ├── references/            # 原附带参考文档
    │   └── assets/                # 原静态模板
    └── <sub-skill-b>/
        └── guide.md
```

1. **能力硬门禁（防 Blast Radius 权限混染）**：静态扫描检出可执行脚本或高阶宿主字段即报 `E_CAPABILITY_VIOLATION`，强制留在 Tier 0 或 Tier 2，防止把第三方脚本与纯知识混在同一场景包中放大攻击面。
2. **强制改名防递归误扫**：子技能原 `SKILL.md` / `skill.md` 一律改名为 `guide.md`，彻底规避 Codex CLI 深度 6 不剪枝递归扫描把嵌套子技能全量平铺注册。
3. **白名单静态路径重写**：编译期先扫描子技能目录建立真实相对文件白名单，仅改写命中白名单的链接（绝不误伤指向用户业务仓库的路径）；Claude Code 目标重写为 `${CLAUDE_SKILL_DIR}/references/<sub-id>/<rel>`，其他宿主项目级注入相对于项目根的完整路径（如 `.agents/skills/scene-<id>/references/<sub-id>/<rel>`），根治非 Claude 宿主的 CWD 错位。
4. **三级预算与反懒惰短路协议**：硬拦截 `description` > 1,024 字符、Claude 组合 > 1,536 字符、场景正文 > 24 KB（`E_BUDGET_EXCEEDED`），并对 > 256 字节发 Codex 警戒；`<scene-id>` 限 ≤ 58 字符（确保 `scene-<id>` ≤ 64）；入口 `SKILL.md` 顶部强制写入“命中子项后必须完整读取对应 `guide.md`，严禁凭摘要作答”协议。
5. **项目级 `.agents/skills/` 去重落盘**：同一项目同时启用 Codex / Grok Build / Antigravity / Gemini CLI 中多个宿主时，统一去重只落盘 1 份至公共标准目录 `.agents/skills/`（仅不扫 `.agents/skills/` 的 Claude Code 单独写 `.claude/skills/`），避免双倍扫描与覆盖。
6. **Git Worktree 与 `AGENTS.md` 安全边界**：写排除规则一律通过 `git rev-parse --git-common-dir` 解析公共目录；检出 `.ruler/` 时拒绝改写 `AGENTS.md` 防止冲突。

---

## 三、Top 5 主力工具适配与避坑矩阵

| 工具 | 状态 | 全局路径 | 项目路径（多工具去重） | Tier 0 落盘策略 | Tier 1 落盘策略 | 强制避坑规则 |
| :--- | :---: | :--- | :--- | :--- | :--- | :--- |
| **Claude Code** | ✅ 已落地 | `~/.claude/skills/` | `.claude/skills/` | 本地允许顶层 Symlink；`strict_sandbox` 或入库走 Copy | 物理 Copy + `${CLAUDE_SKILL_DIR}` 重写 | `description + when_to_use` 硬上限 **1,536 字符**、总列表预算 **1%**；避开保留名 `synced`/`anthropic-skills*`；`local-exclude` 本地锚点仅允许追加型 `CLAUDE.local.md`。 |
| **Codex CLI** | ✅ 已落地 | `~/.codex/skills/` *(另扫 `~/.agents/skills/`)* | `.agents/skills/` | 本地允许顶层 Symlink（与 Antigravity 共用 `.agents/skills/` 时按最严约束自动走 Copy）；入库走 Copy | 物理 Copy + **子文件强制改名 `guide.md`** | `discovery.rs` 深度 6 不剪枝递归；分组目录描述预算仅 **~256 字节**（前 220B 放核心词）；**严禁生成 `AGENTS.override.md`**（会整份替换而非追加原 `AGENTS.md`）。 |
| **Antigravity** | ✅ 已落地 | `~/.gemini/config/skills/` *(与项目不对称)* | `.agents/skills/` | **项目级 & Windows 全局强制 Copy**；macOS/Linux 全局建议 Copy | 全平台物理 Copy + 正文 **≤ 24 KB** | 与 subagent/workflow/MCP 共享 20k tokens 预算，超限优先驱逐最大条目；预加载超 24 KB 截断；项目级不读工作区外 symlink。 |
| **Grok Build**<br>*(原 Cursor)* | ✅ 已落地 | `~/.cursor/skills/` *(CLI `~/.grok/skills/`)* | `.agents/skills/` *(单工具可 `.cursor/skills/`)* | 本地允许 Symlink；Workspace 沙箱/入库走 Copy | 物理 Copy（零外指 symlink） | `sandbox.json` 按真实路径校验越界；含 `paths` / Custom Mode 的技能必须留在 Tier 0。 |
| **Gemini CLI** | ✅ 已落地 | `~/.gemini/skills/` *(另扫 `~/.agents/skills/` 且后者优先)* | `.agents/skills/` *(单工具可 `.gemini/skills/`)* | 仅无内嵌外链且非严苛模式允许顶层 Symlink，否则 Copy | **全平台强制物理 Copy** | `workspaceContext.ts` 强校 `realpath`，外部路径与任何内部外指 symlink 均直接硬报 `PATH_NOT_IN_WORKSPACE`。 |

---

## 四、`ReplacePolicy` 与安全红线

### 1. 三态 `ReplacePolicy` 防覆写状态机
所有写盘动作统一经由原子临时目录（同分区 `.skillscene-tmp-<pid>/`）构建校验后原子替换，并执行三态防误删校验：
- **`NoClobber`（默认新建）**：仅当目标路径不存在（`Absent`）或已是指向本中央库的链接（`LinkToSource`）时允许写入；遇到外部手工目录或异源链接立即停止并报 `E_TARGET_CONFLICT`。
- **`Recorded { mode, content_hash }`（受管更新）**：核验磁盘对象的真实类型（`symlink_metadata`）与数据库记录一致（symlink 记录绝不能删除真实目录）；Copy 模式下额外校验当前目录内容 SHA-256 与上次部署哈希一致，一旦检测到用户本地手改即中止并报 `E_TARGET_CONFLICT`。
- **`UserConfirmed`（`--force` 显式接管）**：仅在人工二次确认后执行；覆盖前强制将原目录备份至 `~/.skillscene/kept-copies/<tool>/<timestamp>/`，并在同事务校验 `ensure_dst_not_inside_src`（同时校验 lexical 与 canonical 路径，防止 symlink↔copy 切换误删中央库源）。

### 2. 六条不可逾越的安全与行为红线

| 红线 | 触发错误码 / 护栏 | 工程保障 |
| :--- | :--- | :--- |
| **严禁静默覆盖未托管/手改目录** | `E_TARGET_CONFLICT` | 默认拦截，强制 `--dry-run` 呈现 diff，确认 `--force` 后先备份至 `kept-copies/`。 |
| **严禁误伤多工具共享目录** | `E_SHARED_DIR_IMPACT` | 数据库按 `(canonical_target_path, owner_tool)` 维护引用计数；操作 `~/.agents/skills` 等共享路径必须列出全部受影响宿主并经 `--shared` 确认。 |
| **严禁 `local-exclude` 污染已追踪文件** | `E_TRACKED_FILE_MUTATION` | `local-exclude` 下禁止修改任何已入 Git 的 `AGENTS.md` / `CLAUDE.md`，也严禁生成 Codex `AGENTS.override.md`。 |
| **严禁高权限/脚本技能混入 Tier 1** | `E_CAPABILITY_VIOLATION` | 静态能力扫描硬拦截，杜绝最小权限边界失效与恶意 helper scripts 扩散（缓解 *LeaderboardCoup* 风险）。 |
| **严禁上游更新静默删除本地文件** | `E_HELD_BACK_REMOVALS` | 更新时比对文件清单，上游删除而本地仍存在的文件自动挂起等待人工确认（`--allow-removals`）。 |
| **严禁伪造观测数据与越界读取** | 诚实 `audit` + `canonicalize` 白名单 | `audit` 如实区分 Tier 2 精确 `load` 计数与 Tier 0/1 静态体检；`load --resource` 严格校验 `canonicalize` 防 `..` 与逃逸软链。 |

---

## 五、单 Crate Rust 模块布局与演进路径

MVP 阶段拒绝过度拆分多 crate，采用清晰的**单 Rust crate 模块结构**（单二进制 ~8–15 MB、冷启动 5–15 ms、`rusqlite` bundled 静态编入 SQLite WAL + FTS5）：

```text
skillscene/
├── Cargo.toml
├── src/
│   ├── main.rs / lib.rs       # 入口与库导出
│   ├── error.rs               # 统一 ErrorCode (E_*)、AppError 与 JsonEnvelope<T>
│   ├── schema/                # scenes.yaml / .skillscene.yaml / lockfile / frontmatter 能力扫描器
│   ├── store/                 # 中央库、跨进程文件锁、SQLite WAL、目录 SHA-256、轻量快照
│   ├── search/                # SQLite FTS5/BM25 检索与 find / load --resource 协议引擎
│   ├── compiler/              # Tier 0/1 编译管线：能力门禁、物化改名、白名单路径重写、预算校验
│   ├── adapters/              # Top 5 宿主适配器、共享目录所有权表、ReplacePolicy、Git exclude
│   └── cli/                   # 确定性子命令实现（--json / --dry-run / status / doctor / audit）
├── meta-skill/
│   └── manage-skillscene/
│       └── SKILL.md           # 随二进制分发的 <= 80 行管理用 Meta-Skill
└── docs/
    ├── architecture.md        # 本文档
    └── examples/              # 全局与项目声明配置范例
```
