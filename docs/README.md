# docs/ — 项目规范与流程文档索引

本目录存放面向人与 AI 编程助手的通用规范与流程文档。根目录 [AGENTS.md](../AGENTS.md) 只保留全局硬规则和按场景触发入口，**具体操作以本页链接的文档为准**。

## 目录结构

```text
docs/
├── README.md                        # 本文件：文档总索引、模板冷启动约定与新增规范
├── design-rules/                    # 前端 UI/UX 设计规范（视觉审美、主题 Token、桌面端规则）
│   ├── DESIGN.md                    # [status: locked] LiteKit 视觉主题与 Design Token
│   ├── 01-core-ui-rules.md          # 通用 UI 审美、一致性、优先级与交互底线
│   └── 02-desktop-app-rules.md      # 桌面端原生骨架与效率交互
└── workflow/                        # 工程协作与发布部署规范
    ├── git-workflow.md              # Git 分支模型、合并策略、发版/热修/回滚三大场景
    └── release-and-deploy.md        # [status: locked] 版本号、质量门禁、NSIS 打包与完整性校验
```

## 前端 UI/UX 设计规范（`design-rules/`）

- [design-rules/DESIGN.md](./design-rules/DESIGN.md)
  - 内容：项目专属视觉主题与 Design Token（色板、字体栈、间距圆角、组件形态与动效护栏）；`status: locked` 时生效，`status: template` 视为未锁定空白母版。
  - 何时读：所有前端界面开发、改版、评审与 0→1 视觉初始化之前（纯后端/非 UI 任务严禁加载）。
- [design-rules/01-core-ui-rules.md](./design-rules/01-core-ui-rules.md)
  - 内容：通用视觉审美底线、多页面长周期一致性、排版与交互五态、宣传页弹性边界、冲突裁决优先级与核对纪律。
  - 何时读：所有前端 Web、宣传页与桌面端界面任务必读（纯后端/非 UI 任务严禁加载）。
- [design-rules/02-desktop-app-rules.md](./design-rules/02-desktop-app-rules.md)
  - 内容：Electron / Tauri 及类原生工作台 Web 客户端的去“网页套壳感”骨架、独立滚动、紧凑密度与效率交互（叠加覆盖 `01` 与官网模板的宽松排版）。
  - 何时读：仅桌面端软件及类原生工作台客户端任务加载；常规 Web 与宣传页严禁加载。

## Git 协作与发布部署（`workflow/`）

- [workflow/git-workflow.md](./workflow/git-workflow.md)
  - 内容：3+1 分支模型（默认 3 分支 + 可选 `feature/*`）、合并策略、日常开发与上线、线上热修、故障回滚（路径 A/B 与 `revert-of-revert`）、提交信息与 Tag 规范。
  - 何时读：任何提交、切分支、合并、发版、热修、回滚之前。
- [workflow/release-and-deploy.md](./workflow/release-and-deploy.md)
  - 内容：版本号唯一与解耦红线、门禁与版本文件清单模板、标准端到端发版顺序、按形态可选部署模块（服务端/客户端/Web 前端与静态站/自动化）、回滚口径与分组发版清单。
  - 何时读：改版本号、打 Tag、构建产物/镜像、改更新策略、部署、线上核验或回滚之前。

## 模板冷启动解锁状态（`status: locked`）

本目录中的两份项目专属规范均已按 **LiteKit** 实际技术栈与视觉体系完成初始化并锁定（`status: locked`）：

1. [design-rules/DESIGN.md](./design-rules/DESIGN.md)：已锁定 LiteKit 黑白墨色双模 Design Token、字体栈、圆角/间距阶梯、组件底线与风格护栏。
2. [workflow/release-and-deploy.md](./workflow/release-and-deploy.md)：已锁定 LiteKit 的 4 处版本号声明清单、主版本归零规则、质量门禁命令、NSIS 打包与 Windows 完整性校验流程，并清理了未使用的服务端/Web 部署模块。

## 新增文档约定

1. 按领域归入现有子目录（如 `design-rules/`、`workflow/`）；新领域（如 `architecture/`、`backend/`、`testing/`）新建对应 kebab-case 子目录。
2. 文件名使用 kebab-case（如 `api-conventions.md`）；同类有序子规范可延续数字前缀（如 `03-xxx-rules.md`）。
3. 在本页对应分类下登记：文档链接、内容一句话、何时读；若属于全局高频触发项，再同步在根目录 [AGENTS.md](../AGENTS.md) 路由表中补一行入口。
4. 具体流程细节只写在 `docs/` 内，不要回写膨胀 `AGENTS.md`。
