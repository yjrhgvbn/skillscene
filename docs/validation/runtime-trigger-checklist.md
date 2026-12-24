# Phase 1: Runtime Trigger & Tier 0-Stub Validation Checklist

> 目标：在真实 Claude Code、Codex CLI、Antigravity 会话中，验证已编译的 3 个全局场景（`scene-product-design`、`scene-ui-polish`、`scene-dev-qa`）与 3 个 Tier 0-Stub（`brainstorming`、`grilling`、`impeccable`）的实际触发率与脚本可用性。
>
> 通过标准（对齐 `docs/PRD-skillscene.md` KR1）：
> - Tier 1 子技能完整读取率（未发生 Hop 2 懒惰短路）≥ 85%
> - Tier 0-Stub 原生激活成功率 ≥ 85%
> - 脚本执行与参考文件路径报错数 = 0

## 当前已编译基线（2026-12-24）

- **Tier 0 原生直挂（4）**：`manage-skillscene`、`frontend-design`、`systematic-debugging`、`verification-before-completion`
- **Tier 0-Stub 静默原生（3）**：`brainstorming`（trusted）、`grilling`、`impeccable`（trusted）
- **Tier 1 场景包（3）**：
  - `scene-product-design`（Inline: `create-prd`, `writing-plans`; Stub: `brainstorming`, `grilling`）
  - `scene-ui-polish`（Inline: `modern-web-guidance`, `emil-design-eng`, `web-design-guidelines`; Stub: `impeccable`）
  - `scene-dev-qa`（Inline: `test-driven-development`, `requesting-code-review`, `git-workflow-and-versioning`, `a11y-debugging`）
- **实测总描述预算**：`1,088 B`（Claude Code / Antigravity 6.8%，Codex CLI 13.6%，0 警告、0 漂移）

---

## 15 条标准实测任务清单

| # | 场景 | 测试提示词（Prompt） | 预期命中子技能 | 预期挂载 | Hop 1 激活 | Hop 2 实读 / Stub 激活 | 脚本/路径无错 | 备注 |
| :---: | :--- | :--- | :--- | :---: | :---: | :---: | :---: | :--- |
| 1 | `product-design` | 用产品场景帮我从零发散一个新功能的 3 种设计思路 | `brainstorming` | Stub | [ ] | [ ] | [ ] | 核查是否先追问再出多方案 |
| 2 | `product-design` | 用产品场景拷问我这个 v0.2 计划里有哪些隐藏假设 | `grilling` | Stub | [ ] | [ ] | [ ] | 核查是否按决策树分轮发问 |
| 3 | `product-design` | 用产品场景给 SkillScene 写一份精益 PRD | `create-prd` | Inline | [x] | [x] | [x] | 2026-12-24 实测通过（JTBD 6 段完整） |
| 4 | `product-design` | 按产品场景把 PRD 拆成可执行的开发计划 | `writing-plans` | Inline | [x] | [x] | [x] | 2026-12-24 实测通过（TDD + Review Focus） |
| 5 | `product-design` | 帮我看看这个想法值不值得做，有没有遗漏的用户群体 | `create-prd` / `grilling` | 混合 | [ ] | [ ] | [ ] | 测隐式自然语言能否触发 `explicit` 场景 |
| 6 | `ui-polish` | 用 UI 场景对 `ui/index.html` 做一次全面的设计批评 | `impeccable` | Stub | [x] | [x] | [x] | 2026-12-24 实测（含 `scripts/impeccable detect`） |
| 7 | `ui-polish` | 用 UI 场景按 Web Interface Guidelines 审计表单与弹窗 | `web-design-guidelines` | Inline | [x] | [x] | [x] | 核查是否读取 `references/web-design-guidelines/references/command.md` |
| 8 | `ui-polish` | 用 UI 场景优化卡片悬停与抽屉开关的微交互手感 | `emil-design-eng` | Inline | [ ] | [ ] | [ ] | 核查 27.5 KB `guide.md` 是否无截断读取 |
| 9 | `ui-polish` | 用 UI 场景把自定义弹窗改用原生 `<dialog>` / Popover API | `modern-web-guidance` | Inline | [ ] | [ ] | [ ] | 核查是否读取 `guide.md` |
| 10 | `ui-polish` | 给这个页面提提质感，别那么像 AI 模板（不提“场景”二字） | `frontend-design` / `ui-polish` | Tier 0 vs 场景 | [ ] | [ ] | [ ] | 观察 Tier 0 `frontend-design` 与场景边界 |
| 11 | `dev-qa` | 用开发质检场景按 TDD 给新函数先写失败单测再实现 | `test-driven-development` | Inline | [ ] | [ ] | [ ] | 核查是否严格先跑红再跑绿 |
| 12 | `dev-qa` | 用开发质检场景对当前 git diff 做一次独立代码评审 | `requesting-code-review` | Inline | [ ] | [ ] | [ ] | 核查是否读 `guide.md` 与 `code-reviewer.md` |
| 13 | `dev-qa` | 用开发质检场景把这批改动拆成干净的原子 commit | `git-workflow-and-versioning` | Inline | [ ] | [ ] | [ ] | 核查是否读 `guide.md` |
| 14 | `dev-qa` | 用开发质检场景检查 `skillscene ui` 的键盘焦点与 ARIA | `a11y-debugging` | Inline | [ ] | [ ] | [ ] | 核查无障碍审计步骤 |
| 15 | 负边界（Not For） | 帮我把 Rust `Cargo.toml` 里一个依赖升个小版本 | 不应触发 3 个场景 | 负例 | [ ] | [ ] | [ ] | 核查不误触 `ui-polish` / `product-design` |

## 实测观察记录

- **2026-12-24（基线建档 & 首批实测）**：
  - `scene-ui-polish/references/web-design-guidelines/guide.md` 内部链接已由白名单路径重写器正确改写为 `references/web-design-guidelines/references/command.md`，且顶部注入了精确 `Sub-skill Root`。
  - `impeccable` Tier 0-Stub 副本保留了完整 frontmatter（`version`/`argument-hint`/`user-invocable`）与 `scripts/impeccable` 可执行位，仅 `description` 压缩为 `"Via scene-ui-polish"`（19B）。
  - 待补测：在独立新开的 Claude Code、Codex CLI 与 Antigravity 会话中完成剩余 11 条提示词打分并更新统计。
