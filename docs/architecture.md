# SkillScene 工程架构文档

**SkillScene（`skillscene`）** 是一个 **AI-Native 声明式技能与场景编译器**。它以中央技能库和声明式配置文件为单一真源，内置 **57 个 AI 工具（50 编程工具 + 7 个人助手）+ 自定义路径**注册表与本机精准自动探测，按技能的使用频率、能力边界与宿主运行时约束，将技能确定性编译为四层交付产物（**Tier 0 原生直挂 + Tier 0-Stub 静默原生挂载 + Tier 1 物化自包含场景包 + Tier 2 本地按需检索**），并内嵌轻量零依赖本地 Web UI（`skillscene ui`：纯人话 3+1 导航、顶栏一键同步、已检测优先 + 57+ 搜索选择器），彻底解决多工具技能管理中的上下文预算爆炸、脚本技能难进场景、跨目录沙箱拦截、多窗口并发踩踏以及静态路由表静默腐烂问题。

---

## 一、总体架构

```mermaid
flowchart LR
    User["用户自然语言 / CLI / 本地 Web UI (skillscene ui)"] --> Meta["manage-skillscene Meta-Skill (<= 80 行)"]
    Meta --> CLI["skillscene 确定性 CLI (--json / --dry-run)"]
    User -.->|"直连 127.0.0.1 + CSRF"| Web["内嵌本地 Web UI (纯人话 3+1 导航 / 顶栏一键同步 / 57+ 工具选择器)"]
    Web --> Store
    CLI --> Store["中央单一真源 ~/.skillscene/ (store + scenes.yaml + state.db)"]
    Project["项目声明 .skillscene.yaml + .skillscene.local.yaml"] --> Compiler
    Store --> Compiler["四层确定性编译器 + ReplacePolicy 安全引擎"]

    Compiler --> T0["Tier 0 原生直挂 (高频 / slash / 完整描述)"]
    Compiler --> T0S["Tier 0-Stub 静默原生挂载 (物理副本 + Via scene-... + 保留 scripts/fork/权限)"]
    Compiler --> T1["Tier 1 物化自包含场景包 (纯知识物理拷贝 + guide.md + 路径重写)"]
    Store --> T2["Tier 2 本地 FTS5/BM25 检索 (skillscene find / load)"]

    Compiler --> Targets["57+ 宿主目录 (.agents/skills 去重 + 专属路径 + 自定义目录)"]
```

### 设计哲学：确定性编译基建 × AI 语义治理 × 可视化观测

- **为什么不做“全量平铺同步”？** 当本机或项目积累 30~60+ 技能时，1-hop 隐式路由会迅速撞上宿主系统提示词硬预算（如 Claude Code 默认仅占上下文窗口 **1%**、Codex 默认 8,000 字符且分组条目压缩至约 256 字节），引发静默截断与路由塌缩；同时批量切换全局 Preset 还会导致多窗口并发踩踏。
- **为什么不做“纯外部索引型场景 Skill”？** 实测主流宿主对跨工作区读取与软链存在硬拦截（Gemini CLI 强制 `realpath` 校验直接报错 `PATH_NOT_IN_WORKSPACE`、OpenCode/Roo/Cline 高频弹窗、Antigravity 项目级与 Windows 拒读外指 symlink、Cloud Agents 100% 断链），且 Codex 深度 6 不剪枝递归扫描会把嵌套子 `SKILL.md` 全量平铺注册，击穿单场景意图。
- **为什么需要「Tier 0-Stub 静默原生挂载」？** 真实场景（如前端 E2E、部署运维）常常包含带 `scripts/`、`allowed-tools`、`context: fork`、`hooks` 或 `paths` 的技能：若硬拷进 Tier 1 场景 `references/`，会彻底丧失宿主原生权限边界、子代理隔离与脚本 CWD；若一律踢到全局 Tier 0，又会破坏“按场景组织”的心智并把详细描述泄漏进无关对话。**Tier 0-Stub** 给出最优解：在目标目录生成独立物理副本（保留原 `scripts/`、`+x` 权限与全部高阶 frontmatter），仅将副本的 `description` 替换为极简占位符 **`Via scene-<id>`**（约 20B，绝不修改中央库原文件），同时在场景路由表中标为 `[Native Stub]` 指向它。
- **为什么控制面用「薄 Meta-Skill + 确定性 CLI + 可选按需本地 Web UI」而非“常驻管理 MCP”？** 管理技能是低频操作；挂载 10+ 管理类 MCP 工具会向每次无关编程对话常驻征收 2k~4k tokens 上下文税。1 个 ≤ 80 行的 `manage-skillscene` Meta-Skill + Rust 单二进制 CLI（冷启动 ~5–15 ms），平时近乎零上下文税；需要全局总览、可视化编排或切换多工具同步目标时，按需启动 `skillscene ui`（纯人话 3+1 导航、顶栏待同步条一键同步、已检测优先 + 57+ 可搜索工具选择器，仅绑 `127.0.0.1` + CSPRNG CSRF token，关闭即退、零后台驻留）。

---

## 二、Tier 0 / Tier 0-Stub / Tier 1 / Tier 2 四层分级设计

| 层级 | 定位与适用技能 | 建议容量 | 编译产物形态 | 核心价值与边界 |
| :--- | :--- | :--- | :--- | :--- |
| **Tier 0：原生直挂** | 高频必用、`/slash` 动作型、跨场景基座，需要完整顶层描述支持 1-hop 自动触发 | 全局 ≤ 8 个；项目级默认优先 5~15 个 | `<target_skills_dir>/<skill-id>/SKILL.md`（原貌直挂；按适配器最严策略决定 symlink 或 copy） | 保留 100% 宿主原生能力、最小权限隔离与 1-hop 极速召回；**≤ 5 个技能绝不折叠**。 |
| **Tier 0-Stub：静默原生挂载** | 编排在场景内、含 `scripts/`、`allowed-tools`、`context: fork`、`hooks`、`paths`、`agents/openai.yaml` 等原生能力的技能（`mount: auto\|stub` 且策略为 `stub`） | 同作用域 `direct + stubs ≤ max_stub_entries_warn`（默认 15） | `<target_skills_dir>/<skill-id>/` **强制物理 Copy**（保留脚本 `+x` 与全部高阶 frontmatter；仅副本 `description` 改写为 `Via scene-<id>`，写入 `.skillscene-managed.json` 且 `tier: "tier0_stub"`） | **不破坏场景归属、不损失脚本/权限/fork、不篡改中央库、极低描述字节开销**；跨场景共享自动去重拼为 `Via scene-a, scene-b`；同作用域已有完整 Tier 0 时标 `DirectReference` 绝不覆盖。 |
| **Tier 1：物化自包含场景包** | 场景内的**纯知识 / 规范 / 评审清单型**成员（`mount: auto\|inline`） | `implicit` ≤ 5~8 个；`explicit` / `agents_md` ≤ 10~20 个 | `<target_skills_dir>/scene-<id>/` 物理自包含目录（仅顶层 `SKILL.md` ≤ 24 KB，Inline 成员物理复制至 `references/<sub-id>/guide.md`） | 压缩常驻元数据预算、支持多会话并发不踩踏；**绝不把 Stub 成员拷进 `references/`**；显式 `mount: inline`（或 `block` 策略）对高权限/脚本成员硬拦 `E_CAPABILITY_VIOLATION`。 |
| **Tier 2：本地按需检索** | 所有已入库但未挂载进 Tier 0 / Tier 0-Stub / Tier 1 的长尾与沉睡技能 | 无上限（30~300+） | 零宿主目录文件；存于 `~/.skillscene/store/` 并建 SQLite FTS5/BM25 索引 | 零常驻系统提示词税；通过 `skillscene find` 返回 Top-5 精简摘要，`load` 输出正文并注入绝对 `SKILL_ROOT`，`load --resource <rel>` 经白名单安全读附带文件。 |

### 场景编译产物结构与 7 条编译期硬约束

```text
<target_skills_dir>/
├── <scripted-skill>/                  # [Tier 0-Stub] 物理副本（仅副本 description -> "Via scene-<id>"）
│   ├── SKILL.md                       # 完整保留 allowed-tools / context: fork / hooks / 正文
│   ├── .skillscene-managed.json       # tier: "tier0_stub"
│   └── scripts/run.sh                 # 保留 +x 可执行权限，原生 CWD 与最小权限隔离完整保留
└── scene-<scene-id>/                  # [Tier 1] 物化自包含场景包
    ├── SKILL.md                       # 唯一顶层 SKILL.md（<= 24 KB），路由表区分 Inline / [Native Stub] / [Native Direct]
    ├── .skillscene-managed.json       # 受管指纹与成员 SHA-256（隐藏文件，自动被 Codex/OpenCode 忽略）
    └── references/                    # 仅包含 Inline 纯知识成员，严禁复制 Stub 成员或外指 symlink
        └── <pure-skill>/
            ├── guide.md               # 原 SKILL.md 剥离不兼容字段并改名为 guide.md
            └── references/            # 原附带参考文档
```

1. **四层能力与挂载门禁**：`mount: auto` 下按 `effective_tier1_policy()` 路由——默认 `stub` 将含脚本/权限/fork 的成员静默挂载为 Tier 0-Stub（未信任脚本发 `warning` 推荐 `skillscene lib trust <id>`）；显式 `mount: inline` 或 `block` 策略下硬拦截报 `E_CAPABILITY_VIOLATION`；同作用域已有完整 Tier 0 时按 `DirectReference` 保留完整直挂，绝不用 Stub 覆盖。
2. **哈希绑定脚本信任（`trusted_scripts`）**：`skillscene lib trust <id>` 先对中央库目录实时重算 SHA-256，校验无外部篡改后才写入 `trusted_scripts` 并将 `ScriptsUnreviewed` 升级为 `ScriptsReviewed`；一旦上游 `lib update` 或磁盘文件哈希发生任何变化，信任立即自动失效回退 `ScriptsUnreviewed`。
3. **强制改名防递归误扫**：Tier 1 `references/` 下所有子技能原 `SKILL.md` / `skill.md` 一律改名为 `guide.md`，彻底规避 Codex CLI 深度 6 不剪枝递归扫描把嵌套子技能全量平铺注册。
4. **白名单静态路径重写**：编译期先扫描子技能目录建立真实相对文件白名单，仅改写命中白名单的链接（绝不误伤指向用户业务仓库的路径）；Claude Code 目标重写为 `${CLAUDE_SKILL_DIR}/references/<sub-id>/<rel>`，其他宿主项目级注入相对于项目根的完整路径（如 `.agents/skills/scene-<id>/references/<sub-id>/<rel>`）。
5. **三级预算 + Stub 底噪 + 反懒惰短路协议**：硬拦截 `description` > 1,024 字符、Claude 组合 > 1,536 字符、场景正文 > 24 KB（`E_BUDGET_EXCEEDED`）；对 > 256B 发 Codex 警戒；当 `direct + tier0_stubs > max_stub_entries_warn`（默认 15）发 Codex `ENTRY_TOKENS = 100` 底噪告警；`<scene-id>` 限 ≤ 58 字符；入口 `SKILL.md` 顶部强制写入防懒惰短路协议。
6. **项目级 `.agents/skills/` 去重与最严同步策略**：同一项目同时启用多个支持共享标准目录的宿主（涵盖 13 个 `.agents/skills/` 消费工具：`codex`、`antigravity`、`grok-build`、`gemini-cli`、`opencode`、`github-copilot`、`cline`、`warp`、`pi`、`deepseek-harness`、`gitlab-duo`、`minimax-code`、`mimo-code`，明确不含 `claude-code`）或同项目路径工具（如 `trae` + `trae-cn`）时，统一去重只落盘 1 份至公共目录，并对全部 `owner_tools` 取最严同步模式（只要任一 owner 如 Antigravity / MiMo Code / `--no-symlink` 自定义工具要求 Copy，整目录强制物理 Copy）。
7. **Git Worktree 与 `AGENTS.md` 安全边界**：写排除规则一律通过 `git rev-parse --git-common-dir` 解析公共目录；`AGENTS.md` 采用两阶段校验后写入，检出 `.ruler/` 时拒绝改写防止冲突。

---

## 三、57 内置工具注册表 + 自定义路径与核心宿主避坑矩阵

### 3.1 全量注册表（对齐 `skills-manager` 56 工具 + MiMo Code + `custom_tools`）

`src/adapters/registry.rs` 将宿主适配抽离为声明式注册表，完整对齐 `xingkongliang/skills-manager` 的 56 个工具并增补 `mimo-code`，总计 **57 个内置 AI 工具**，同时允许用户在 `scenes.yaml` 的 `custom_tools` 中扩展任意自定义工具路径：

- **50 个编程工具（`coding`）**：覆盖 Claude Code、Codex CLI、Antigravity、Grok Build（原 Cursor）、Gemini CLI、OpenCode、GitHub Copilot、Devin Local（原 Windsurf）、Cline、Roo Code、Kilo Code、Trae / Trae CN、Warp、Pi、DeepSeek Harness、GitLab Duo、MiniMax Code、MiMo Code 等主流 IDE、CLI 与 Agent 运行时。
- **7 个个人助手 / 龙虾类（`assistant`）**：`openclaw`（OpenClaw）、`hermes`（Hermes Agent，开启 `recursive_scan` 递归扫描嵌套分类目录）、`qclaw`（QClaw）、`easyclaw`（EasyClaw）、`autoclaw`（AutoClaw）、`workbuddy`（WorkBuddy）、`workbuddy-overseas`（WorkBuddy AI）。
- **自定义工具（`custom_tools`）**：经由 `skillscene tools add-custom` 或 Web UI 弹窗写入 `scenes.yaml`，支持绝对路径、`~/...`、可选项目相对目录与 `--no-symlink` 强制物理复制。
- **历史别名归一**：下划线自动转连字符，并向后兼容常见别名（`claude_code -> claude-code`、`cursor -> grok-build`、`grok -> grok-cli`、`windsurf -> devin-local`、`gemini_cli -> gemini-cli`、`github_copilot -> github-copilot`、`mimo_code -> mimo-code`）。

### 3.2 本机精准自动探测、13 工具共享目录感知与 `tools` CLI

- **零误报本机探测（`detect_installed_tools`）**：按每个工具专属 `detect_rel_dirs` 探针校验本机安装痕迹，**严禁将 `.agents` 写入 `detect_rel_dirs`**（防止空 `~/.agents` 导致 13 个工具批量误报）；`gemini-cli` 单独检查 `.gemini/skills`、`settings.json`、`GEMINI.md`、`oauth_creds.json` 等独占痕迹，避免仅安装 Antigravity 时被误判为 Gemini CLI。
- **13 工具全局 `~/.agents/skills/` 共享感知**：统一识别 13 个消费 `~/.agents/skills/` 的宿主（前述 `codex` 至 `mimo-code`，不含 `claude-code`）；任何涉及该共享目录的全局写入或清理都会在 `SharedDirImpact` 中精确列出受影响宿主，未传 `--shared` 即触发 `E_SHARED_DIR_IMPACT`。
- **统一控制面（CLI + Web UI）**：`skillscene tools list [--detected] [--category coding|assistant|custom]`、`tools detect`、`tools add-custom`、`tools remove-custom`、`tools set-targets <targets...> [--scope global|project]` 与本地 Web UI 的「已检测优先 + 57+ 搜索选择器」（`/api/tools`、`/api/tools/targets`、`/api/tools/custom`）共享同一套 Rust 实现。

### 3.3 核心与特殊规则宿主避坑矩阵

其余标准目录型内置工具默认采用单层技能目录 + `1,024` 字符描述上限 + `ReplacePolicy` 原子同步；下表列出存在特殊运行时约束或硬性避坑规则的代表宿主：

| 工具 | 分类 | 全局路径 | 项目路径（多工具去重） | Tier 0 落盘策略 | Tier 0-Stub / Tier 1 落盘策略 | 强制避坑与特殊规则 |
| :--- | :---: | :--- | :--- | :--- | :--- | :--- |
| **Claude Code** | Coding | `~/.claude/skills/` | `.claude/skills/` *(独立，不共用 `.agents`)* | 本地允许顶层 Symlink；`strict_sandbox` 或入库走 Copy | 全量物理 Copy；Tier 1 重写 `${CLAUDE_SKILL_DIR}` | `description + when_to_use` 硬上限 **1,536 字符**、总列表预算 **1%**；避开保留名 `synced`/`anthropic-skills*`；`local-exclude` 本地锚点仅允许追加型 `CLAUDE.local.md`。 |
| **Codex CLI** | Coding | `~/.codex/skills/` *(另扫 `~/.agents/skills/`)* | `.agents/skills/` | 本地允许顶层 Symlink（同目录任一 owner 要求 Copy 时自动升级 Copy） | 全量物理 Copy + **Tier 1 子文件强制改名 `guide.md`** | `discovery.rs` 深度 6 不剪枝递归；分组目录描述预算仅 **~256 字节**；关注 `max_stub_entries_warn` 控制 `ENTRY_TOKENS=100` 底噪；**严禁生成 `AGENTS.override.md`**。 |
| **Antigravity** | Coding | `~/.gemini/config/skills/` *(与项目不对称)* | `.agents/skills/` | **项目级 & Windows 全局强制 Copy**；macOS/Linux 全局建议 Copy | 全平台物理 Copy + Tier 1 正文 **≤ 24 KB** | 与 subagent/workflow/MCP 共享 20k tokens 预算，超限优先驱逐最大条目；预加载超 24 KB 截断；项目级不读工作区外 symlink。 |
| **Grok Build**<br>*(原 Cursor)* | Coding | `~/.cursor/skills/` *(另扫 `~/.agents/skills/` 与 `~/.grok/skills/`)* | `.agents/skills/` *(单工具可 `.cursor/skills/`)* | 本地允许 Symlink；Workspace 沙箱/入库走 Copy | 全量物理 Copy（零外指 symlink） | `sandbox.json` 按真实路径校验越界；含 `paths` / Custom Mode 的技能留 Tier 0 或 Tier 0-Stub。 |
| **Gemini CLI** | Coding | `~/.gemini/skills/` *(另扫 `~/.agents/skills/` 且后者优先)* | `.agents/skills/` *(单工具可 `.gemini/skills/`)* | **全平台强制物理 Copy**（`supports_symlink: false`） | **全平台强制物理 Copy** | `workspaceContext.ts` 强校 `realpath`，外部路径与任何内部外指 symlink 均直接硬报 `PATH_NOT_IN_WORKSPACE`；自动探测使用 `.gemini/skills` / `settings.json` / `GEMINI.md` / `oauth_creds.json` 独占痕迹防与 Antigravity 混淆。 |
| **MiMo Code** | Coding | `~/.config/mimocode/skills/` *(另扫 `~/.agents/skills/`)* | `.agents/skills/` *(单工具可 `.mimocode/skills/`)* | **全平台强制物理 Copy**（`supports_symlink: false`） | 全平台物理 Copy | 同项目共用 `.agents/skills/` 时按最严策略触发整目录物理 Copy，确保无外指软链。 |
| **Hermes Agent** | Assistant | `~/.hermes/skills/` | `.hermes/skills/` | 本地允许顶层 Symlink；入库走 Copy | 全量物理 Copy | 开启 `recursive_scan: true`，`lib scan` 支持递归发现 `~/.hermes/skills/<category>/<skill>/` 嵌套分类目录。 |
| **自定义工具**<br>*(`custom_tools`)* | Custom | 用户指定绝对路径或 `~/...` | 可选项目相对路径 | 按 `--no-symlink` 开关决定 Symlink 或强制 Copy | 全量物理 Copy | 持久化于 `scenes.yaml`；通过 `tools add-custom` / Web UI 弹窗维护，复用完整 `ReplacePolicy` 与快照回滚保护。 |

---

## 四、`ReplacePolicy` 与安全红线

### 1. 三态 `ReplacePolicy` 防覆写状态机
所有写盘动作统一经由原子临时目录（同分区 `.skillscene-tmp-<pid>/`）构建校验后原子替换，并执行三态防误删校验：
- **`NoClobber`（默认新建）**：仅当目标路径不存在（`Absent`）或已是指向本中央库的链接（`LinkToSource`）时允许写入；遇到外部手工目录或异源链接立即停止并报 `E_TARGET_CONFLICT`。
- **`Recorded { mode, content_hash }`（受管更新）**：核验磁盘对象的真实类型（`symlink_metadata`）与数据库记录一致（symlink 记录绝不能删除真实目录）；Copy 模式下额外校验当前目录内容 SHA-256 与上次部署哈希一致，一旦检测到用户本地手改即中止并报 `E_TARGET_CONFLICT`。
- **`UserConfirmed`（`--force` 显式接管）**：仅在人工二次确认后执行；覆盖前强制将原目录备份至 `~/.skillscene/kept-copies/<tool>/<timestamp>/`（对未改动同哈希副本则直接走 `unchanged` 避免冗余备份），并在同事务校验 `ensure_dst_not_inside_src`。

### 2. 六条不可逾越的安全与行为红线

| 红线 | 触发错误码 / 护栏 | 工程保障 |
| :--- | :--- | :--- |
| **严禁静默覆盖未托管/手改目录** | `E_TARGET_CONFLICT` | 默认拦截，强制 `--dry-run` 呈现 diff，确认 `--force` 后先备份至 `kept-copies/`。 |
| **严禁误伤多工具共享目录** | `E_SHARED_DIR_IMPACT` | 数据库按 `(canonical_target_path, owner_tool)` 维护引用计数；操作共享 `~/.agents/skills`（13 工具感知）或项目 `.agents/skills` 时必须列出全部受影响宿主并经 `--shared` 确认。 |
| **严禁 `local-exclude` 污染已追踪文件** | `E_TRACKED_FILE_MUTATION` | `local-exclude` 下禁止修改任何已入 Git 的 `AGENTS.md` / `CLAUDE.md`，也严禁生成 Codex `AGENTS.override.md`（两阶段校验杜绝失败前泄露 `CLAUDE.local.md`）。 |
| **严禁高权限/脚本技能破坏隔离或静默提权** | `E_CAPABILITY_VIOLATION` + `trusted_scripts` | 禁止高权限/脚本技能内联进 Tier 1；默认静默原生挂载为 Tier 0-Stub 保权限隔离，脚本信任绑定内容 SHA-256，变更即失效。 |
| **严禁上游更新静默删除本地文件** | `E_HELD_BACK_REMOVALS` | 更新时比对文件清单，上游删除而本地仍存在的文件自动挂起等待人工确认（`--allow-removals`）。 |
| **严禁伪造观测数据与越界读取** | 诚实 `audit` + `canonicalize` 白名单 | `audit` 如实区分 Tier 2 精确 `load` 计数与 Tier 0 / Tier 0-Stub / Tier 1 静态体检；`load --resource` 严格校验 `canonicalize` 防 `..` 与逃逸软链。 |

---

## 五、单 Crate Rust 模块布局

采用清晰的**单 Rust crate 模块结构**（单二进制 ~5 MB、冷启动 5–15 ms、`rusqlite` bundled 静态编入 SQLite WAL + FTS5、`tiny_http` + 静态资源内嵌本地 Web UI）：

```text
skillscene/
├── Cargo.toml
├── src/
│   ├── main.rs / lib.rs       # 入口与库导出
│   ├── error.rs               # 统一 ErrorCode (E_*)、AppError 与 JsonEnvelope<T>
│   ├── schema/                # scenes.yaml / .skillscene.yaml / lockfile / SceneMountMode / frontmatter 扫描
│   ├── store/                 # 中央库、跨进程锁、SQLite WAL (含 trusted_scripts)、SHA-256、CSRF、快照
│   ├── search/                # SQLite FTS5/BM25 检索与 find / load --resource 协议引擎
│   ├── compiler/              # 四层编译管线：Tier 0 / Tier 0-Stub / Tier 1 物化与改名、preview_scene、AGENTS.md
│   ├── adapters/              # 57 内置工具注册表 (registry.rs) + custom_tools + 本机自动探测 + 共享目录所有权表 + ReplacePolicy / SyncEngine
│   ├── cli/                   # 确定性子命令实现（含 tools list/detect/add-custom/remove-custom/set-targets）、pub 业务函数与 status/doctor/audit 引擎
│   └── web/                   # 嵌入式本地 Web UI 服务（127.0.0.1 + CSRF token，复用 cli/compiler/store 与 /api/tools* 端点）
├── ui/                        # 零外部依赖离线前端资源（纯人话 3+1 导航、顶栏一键同步、已检测优先 + 57+ 搜索工具选择器）
├── meta-skill/
│   └── manage-skillscene/
│       └── SKILL.md           # 随二进制分发的 <= 80 行管理用 Meta-Skill
└── docs/
    ├── architecture.md        # 本文档
    └── examples/              # 全局与项目声明配置范例
```
