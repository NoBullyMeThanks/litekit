# AGENTS.md

**LiteKit** 是基于 **Tauri 2 + Rust + React 19 + TypeScript + Tailwind CSS v4 + Vite 6** 构建的轻量级 Windows 桌面模块化效率工具箱（实时双语字幕、截图识字贴图、桌面便签、轻量词典、轻量录屏、屏幕取色器、局域网文件互传）。主要目录：`src/`（多窗口前端入口与共享组件）、`src-tauri/`（Rust 原生引擎、WASAPI/MF/OCR/SQLite 与窗口管理）、`scripts/`（打包完整性校验与文档校验脚本）、`docs/`（设计规范与协作发布流程）。

本文件只保留**所有任务都必须遵守的硬规则**与**按场景文档路由入口**。具体流程不要凭记忆执行，按索引去 `docs/` 查。

---

## 一、硬规则（任何任务都适用）

1. **先确认分支，再动文件**：修改任何文件前运行 `git branch --show-current`。默认在 `dev` 开发，紧急修复/回滚在 `hotfix/*`，大型重构或并行实验可按需从 `dev` 临时切出 `feature/*`（合回 `dev` 后即删）；**严禁在 `main` 上直接提交**。
2. **禁止未经确认发版**：除非用户明确说「合并上线 / 发版」，不得合并到 `main`、打 Tag 或推送 `origin main`。
3. **质量门禁**：日常提交前至少运行项目类型检查 / Lint；合并到 `main` 前必须通过全量门禁（类型检查 + 测试 + 生产构建验证，如适用，具体命令见 [docs/workflow/release-and-deploy.md](docs/workflow/release-and-deploy.md)；纯文档/无构建脚本仓库除外，新项目接入时须先锁定该文档门禁命令）。
4. **禁止破坏性回滚**：严禁对已推送的 `main` 执行 `git reset --hard` 或 `git push --force`；已上线代码回滚一律使用 `git revert`。
5. **版本号唯一**：正式发版时，必须将项目所有版本声明文件同步更新为同一个 `X.Y.Z`（纯文档或无需改版本的静态页更新除外），详见 [docs/workflow/release-and-deploy.md](docs/workflow/release-and-deploy.md)。
6. **日常工作停留在 `dev`**：完成开发、验证、提交后切回 `dev` 待命。

---

## 二、按场景文档路由：遇到什么情况，先读哪份文档

| 触发条件 | 必读文档 | 重点与跳过约定 |
| :--- | :--- | :--- |
| 前端 Web / 宣传页界面开发、重构、评审或主题初始化（含 `.tsx`/`.jsx`/`.vue`/`.svelte`/`.html`/`.css`/`.scss` 及 `DESIGN.md`） | [docs/design-rules/01-core-ui-rules.md](docs/design-rules/01-core-ui-rules.md) + [docs/design-rules/DESIGN.md](docs/design-rules/DESIGN.md)（`status: locked` 时生效） | 审美克制、一致性与交互底线；**非桌面端不读 `02`，纯后端/脚本/非 UI 任务严禁加载** |
| 桌面端软件 / 类原生工作台界面（Electron / Tauri / Web 客户端） | 上述两份 + 叠加 [docs/design-rules/02-desktop-app-rules.md](docs/design-rules/02-desktop-app-rules.md) | 桌面原生骨架、锁定视口独立滚动、紧凑密度与效率交互 |
| 提交、切分支、合并、发版、热修、回滚 | [docs/workflow/git-workflow.md](docs/workflow/git-workflow.md) | 3+1 分支模型、`--no-ff`、`git revert -m 1`、三大场景命令 |
| 改版本号、打 Tag、构建产物/镜像、改更新策略、部署、线上核验 | [docs/workflow/release-and-deploy.md](docs/workflow/release-and-deploy.md) | **已按 LiteKit 技术栈锁定**；版本号唯一、质量门禁、NSIS 打包与完整性校验、回滚口径、检查清单 |
| 线上故障需要先止血 | [docs/workflow/git-workflow.md](docs/workflow/git-workflow.md) 场景 3 + [docs/workflow/release-and-deploy.md](docs/workflow/release-and-deploy.md) 回滚口径 | 先切回上一个可用版本止血，再 revert 代码 |
| 查看 / 新增文档 | [docs/README.md](docs/README.md) | 文档分类、模板冷启动解锁约定与新增登记规则 |

---

## 三、文档维护约定

- 新增文档统一放在 `docs/` 对应子目录下，并在 [docs/README.md](docs/README.md) 登记「文档 + 内容 + 何时读」。
- 流程、命令、版本规则变化时，更新对应文档；**不要把细节重新写回本文件**。
- 如果本文件与 `docs/` 中的具体流程冲突，先停下来向用户确认，并修正其中一处。
