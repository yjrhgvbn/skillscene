# PRD: SkillScene — AI-Native 声明式技能与场景编译器

> 版本：v0.2 产品定稿（基于 v0.1.0 已验证底座与第 1 轮决策树对齐）
> 仓库：https://github.com/yjrhgvbn/skillscene

---

## 1. Summary（摘要）

**SkillScene** 是面向同时使用多款 AI 编程工具（Claude Code、Codex CLI、Antigravity 等）的重度开发者的 **AI-Native 技能与场景编译器**。它用单一中央库、声明式场景与四层确定性编译（Tier 0 原生直挂 / Tier 0-Stub 静默原生 / Tier 1 物化场景包 / Tier 2 按需检索），解决技能装多后**上下文预算爆表、同类技能互相打架、跨工具沙箱/软链失效**三大痛点。当前 v0.1.0 已完成核心引擎与嵌入式 Web UI，本 PRD 聚焦 **先实机验证核心运行时假设，再以零门槛安装与丝滑同步打磨 v0.2 开源发布**。

---

## 2. Background（背景与时机）

- **现状变化**：2026 年 `SKILL.md`（Agent Skills 开放标准）已成为主流 AI 编程工具的事实标准，开发者普遍会收藏 15–100+ 技能并同时跨 2–4 个客户端工作。
- **结构性痛点**：
  - 宿主存在严格的元数据硬预算（Claude Code 默认上下文 1% / 单条 1,536 字符、Codex CLI 默认总 8,000B 且分组压至 ~256B、Antigravity 共享 20k tokens 与 24 KB 预加载截断）；
  - 传统管理器（如 `skills-manager`、`cc-switch`）只做 N×M 文件搬运，不解决预算膨胀与相似风格技能互相抢触发；
  - 纯静态手工路由 Skill（如 `skill-router`）在社区实测中存在 34%+ 漏路由、静态表静默腐烂以及丢失脚本/原生高阶能力的问题。
- **为什么是现在**：SkillScene v0.1.0 已用 6.0 MB 单一 Rust 二进制打通四层编译、Takeover 接管、`skill_notes` 与离线 Web UI；下一步必须先验证真实对话触发率，再补齐“找和装”与“改即同步”的最后一公里体验。

---

## 3. Objective & Key Results（目标与可量化指标）

**核心目标**：先通过 1–2 周高频自用证明“四层场景编译 + Tier 0-Stub”在真实开发工作流中**稳定触发且净体验优于平铺安装**，再将上手摩擦压到 3 分钟以内，支撑 v0.2 面向开源社区发布。

**Key Results（SMART）**：
1. **KR1（运行时假设验证）**：在 Claude Code、Codex CLI、Antigravity 三端实测 15 条跨 `product-design` / `ui-polish` / `dev-qa` 的真实任务，Tier 1 子技能完整读取率 ≥ 85%、Tier 0-Stub 原生激活成功率 ≥ 85%，且零脚本路径报错。
2. **KR2（零门槛导入）**：新用户从粘贴任意 GitHub Monorepo URL 或搜索 `skills.sh` 到勾选安装并编译生效，全流程 ≤ 3 分钟、全程无需手工查 `--subpath`。
3. **KR3（消除三态割裂）**：在 Web UI 中执行新增/删除/调整场景后，顶栏未同步提示与一键同步命中率 100%，且自动同步模式在遭遇冲突时 0 次静默覆盖用户未托管文件。
4. **KR4（上下文收益）**：20–30 个技能的典型全栈技能库经编译后，Codex 元数据预算占用 ≤ 25%（对比平铺降低 ≥ 70%）。

---

## 4. Market Segments（目标细分人群）

### Segment A（P0 核心种子用户）：多工具 AI 重度全栈 / 独立开发者
- **问题特征**：同时在 2+ 款 AI 工具间切换，收藏 15–100+ 跨产品/UI/研发/写作技能，已撞上 Codex/Claude 元数据截断或相似风格技能打架。
- **约束**：不愿维护复杂桌面构建链，希望单二进制开箱即用、支持本地 + 远程 SSH 端口转发，且必须绝对保护宿主机原有目录（如 `~/.codex/skills/.system`）。

### Segment B（P1 次级延伸用户）：小微工程团队（2–15 人）
- **问题特征**：需要把团队技术栈技能随仓库同步，但不能弄脏业务仓 `git status`，且要兼顾本地开发与远程 Cloud Agents。
- **约束**：不能要求全员手动配各客户端软链，需确定性 `skillscene.lock` + CI `--check` 校验。

---

## 5. Value Propositions（6 段式 JTBD 价值主张）

### Segment A（多工具 AI 重度开发者）
- **Who**：同时使用 Claude Code、Codex CLI、Antigravity 且收藏 20+ 技能的开发者。
- **Why**：希望按场景精准调用专业技能，不爆上下文预算，也不让多个设计/开发技能互相打架。
- **What before**：用 `skills-manager` 或 `npx skills` 全量平铺——19 个技能即占满 Codex 82.7% 预算、8 个 UI 技能抢触发互相冲突、Antigravity/Gemini CLI 遇软链静默失效或频繁弹窗。
- **How**：以单一中央库 + 声明式场景 + 四层确定性编译器（Tier 0 / Tier 0-Stub / Tier 1 / Tier 2）+ `manage-skillscene` 元技能 + 零依赖本地 Web UI 统一治理。
- **What after**：20–50 个技能收敛为 6–10 个干净入口，预算降幅 75%–85%，同类技能互斥分工不再打架，带脚本技能原生可用零破坏，支持一键 Takeover 接管与 `undo` 回滚。
- **Alternatives**：`skills-manager` / `cc-switch`（只做 N×M 文件搬运，不解预算与冲突）；`vercel-labs/skills`（单次 CLI 安装器，缺场景编排与体检）；手工 `skill-router`（静态表静默腐烂，丢脚本与原生权限）。

> **价值主张陈述**：SkillScene 让重度多工具 AI 开发者用一份声明式场景配置，把几十个易冲突的技能编译为适配各宿主沙箱的轻量四层入口——省掉 75%+ 上下文预算，同时完整保留脚本与原生能力。

### Segment B（小微工程团队）
- **Who**：跨多客户端协作、需要共享项目技能规范的 2–15 人研发团队。
- **Why**：想统一团队 AI 行为基线，同时避免业务 PR 混入大量第三方技能文件或云端 Agent 断链。
- **What before**：手工把技能复制到 `.claude/skills` 与 `.agents/skills`，或靠口头约定各自安装，极易版本漂移与污染 `git status`。
- **How**：仓库仅提交 `.skillscene.yaml` + `skillscene.lock`，个人本地用 `local-exclude` 写 `.git/info/exclude` 保持零脏状态，云端场景可选 `repo-committed` + `compile --check` CI 门禁。
- **What after**：新人 `git pull` 后一条命令对齐全部受管技能，团队规范可控、可审计、可复现。
- **Alternatives**：`microsoft/apm`、`ruler`/`rulesync`（偏静态规则或包清单，缺少场景分层编译与 AI 运维面板）。

---

## 6. Solution（方案规划）

### 6.1 已有基线能力（v0.1.0 已交付）
- 单一 6.0 MB Rust 二进制（内嵌 SQLite WAL/FTS5、`tiny_http`、离线 Web UI、45 行 `manage-skillscene`）。
- 四层编译器（Tier 0 / Tier 0-Stub / Tier 1 改名 `guide.md` + 白名单路径重写 / Tier 2 FTS5 检索）、哈希绑定 `lib trust`、Top 5 工具适配、Takeover 接管、`lib remove --prune-refs`、`skill_notes` 本地备注。

### 6.2 下一阶段必做能力（Phase 1 → v0.2）
1. **Phase 1：运行时真实触发验证与模板精调（先验证核心假设）**
   - 在真实 Claude Code / Codex / Antigravity 中用已装的 3 个场景跑 15 条标准任务，记录 Hop 1 激活率、Hop 2 读取率（是否懒惰短路）与 Tier 0-Stub 原生激活率；
   - 基于实测结果迭代 `scene-*/SKILL.md` 提示词模板（如强化 Stub 调用指令与显式/隐式描述平衡），并固化为可复用回归基线。
2. **v0.2 能力 A：零门槛发现与安装（对标 `skills-manager` 入口体验）**
   - **Monorepo 自动扫描勾选**：粘贴任意 GitHub 仓库 URL，自动浅克隆并列出仓内全部 `SKILL.md`（含名称、描述、能力/脚本标记、相对路径），支持 CLI 与 Web UI 复选批量入库；
   - **`skills.sh` 市场搜索**：内置轻量搜索代理（5 秒超时、离线优雅降级），Web UI 内直接搜榜并一键预览/入库；
   - **本地 `.zip` / `.skill` 安全导入**：复用 Zip Slip 与逃逸软链拦截护栏。
3. **v0.2 能力 B：消除三态割裂感的 Web UI 丝滑同步**
   - 顶栏常驻 **「未同步变更计数 + 一键同步受管应用」** 按钮（实时汇总 `compile --check` 漂移项）；
   - 提供可选 **「UI 修改后自动重编受管目录」** 开关（严守红线：仅同步受管目录，绝不自动开启 `--takeover` 或 `--force`，遇冲突立即停下引导人工确认）；
   - 技能库增加 **「AI 一键智能整理」** 引导卡片（一键复制含当前库摘要的结构化提示词给 AI，或直接触发聚类建议）。

### 6.3 关键技术约束
- 继续保持零外部运行时依赖单二进制（Rust 单 crate 模块化结构）、SQLite WAL + 跨进程锁、100% 本地 `127.0.0.1` + CSRF 安全模型。
- 全量自动化测试必须使用隔离 `TempDir` + 显式 `--home`/`--user-home`，绝不触碰用户真实 `~`。

### 6.4 Assumptions & Open Questions（明确标记的未验证假设）
- **假设 1（最高优先级验证）**：在 Claude Code / Codex / Antigravity 真实会话中，AI 读完 `scene-*/SKILL.md` 后会稳定去激活 `Via scene-<id>` 的 Tier 0-Stub，且脚本能正常跑通。
- **假设 2**：主力场景采用 `explicit` 模式（需用户或规则提及场景）vs 温和 `implicit` 模式，哪一种在 2 周真实日用中摩擦更低。
- **假设 3**：`skills.sh` 公开检索接口的稳定性与限流策略（需在实现时设 5s 超时与清晰降级提示）。

---

## 7. Release & Non-Goals（发布节奏与明确边界）

| 阶段 | 相对周期 | 交付内容 |
| :--- | :---: | :--- |
| **Phase 1（假设验证）** | 1–2 天 | 3 场景实机触发验收（15 条测试任务）+ `scene-*/SKILL.md` 模板调优 + 实测结论归档 |
| **v0.2（开源就绪版）** | 1–2 周 | Monorepo 自动扫描批量安装 + `skills.sh` 搜索 + `.zip`/`.skill` 安全导入 + Web UI 顶栏未同步徽标与一键/可选自动重编 + 公开仓库发布文档 |
| **v0.3+（按需演进）** | 后续 | 跨仓 `extends`、只读宿主会话日志驱动的真实跨 Tier `audit`、SEP-2640 只读运行时 MCP |

### v0.x 明确 Non-Goals（坚决不做）
1. **暂不上 Tauri 桌面壳**（继续坚持 `skillscene ui`，免去跨端打包与 macOS 签名公证消耗）；
2. **暂不卷 50+ 长尾小众工具适配器**（打透 Top 5 + 自定义路径覆写）；
3. **暂不自建云端账号或自有技能市场后端**（完全复用 Git 与 `skills.sh` 生态）。
