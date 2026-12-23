---
status: locked
project: "LiteKit"
---

# 版本号、发布与部署

> 适用范围：LiteKit 版本管理、质量门禁、Windows NSIS 安装包构建、完整性校验、分发核验与回滚。
> 相关文档：分支与合并命令见 [git-workflow.md](./git-workflow.md)。

---

## 1. 通用红线

### 1.1 版本号唯一与 SemVer 约定
- 本仓库只维护一套 SemVer 发版号 `X.Y.Z`，前端、Tauri 配置、Rust Crate、README 徽章共用同一版本号，**不维护多套漂移版本号**。
- **主版本升级归零规则**：升级主版本时，次版本号和补丁版本号必须同时归零（例如 `2.1.0 → 3.0.0`）。
- 每次正式发版必须将第 2.2 节列出的**全部版本声明文件同步更新**，禁止只改一处。

### 1.2 版本号与发布动作解耦

| 发版类型 | 版本号 | Git 流程 | 安装包构建与发布 |
| :--- | :--- | :--- | :--- |
| 功能发布 / 缺陷修复 / 打包配置变更 | 前进 | `dev → main` + 附注 Tag `vX.Y.Z` | 本地构建 NSIS 安装包并通过完整性校验后分发 |
| 仅改文档（`README.md` 非版本号内容、`docs/`、`AGENTS.md`） | **不变** | `dev → main`（不打 `vX.Y.Z` Tag） | 不重新构建安装包 |

### 1.3 产物与 Tag 不可变
- 每次正式发布生成的安装程序（`LiteKit_X.Y.Z_x64-setup.exe`）与 Git 附注 Tag `vX.Y.Z` **一经发布即冻结**，严禁删除、移动或复用旧 Tag 覆盖重建；发现缺陷一律递增补丁号（`X.Y.(Z+1)`）或走回滚流程。

---

## 2. 项目门禁与版本文件清单

### 2.1 质量门禁命令

> 本地 PowerShell 5.1 请逐行执行，勿使用 `&&` 拼接命令。

| 阶段 | 命令 | 说明 |
| :--- | :--- | :--- |
| 日常提交前（最低要求） | `pnpm check` | TypeScript 类型检查（`tsc --noEmit`）；若修改 Rust 代码，额外执行 `cargo check --manifest-path src-tauri/Cargo.toml`；若修改文档，执行 `node scripts/check-docs.mjs` |
| 合并 `main` 前（必做全量） | `pnpm check`<br>`pnpm build`<br>`cargo test --manifest-path src-tauri/Cargo.toml`<br>`node scripts/check-docs.mjs` | 前端类型检查 + Vite 多窗口生产构建 + Rust 单元测试与编译验证 + 文档链接校验 |
| 正式发版打包 | `pnpm tauri build --bundles nsis` | 必须通过 `pnpm tauri`（底层调用 `scripts/tauri.cjs`），严禁直接调用 `cargo tauri` 或 `pnpm exec tauri` 绕过 Windows 完整性检查 |

### 2.2 版本声明文件清单

| 位置 | 字段 / 取值 | 作用 |
| :--- | :--- | :--- |
| `package.json` | `"version": "X.Y.Z"` | 前端包与仓库元数据版本号 |
| `src-tauri/tauri.conf.json` | `"version": "X.Y.Z"` | Tauri 应用与 NSIS 安装包输出版本号 |
| `src-tauri/Cargo.toml` | `version = "X.Y.Z"` | Rust 原生二进制元数据版本号 |
| `README.md` | Shields 徽章 `version-X.Y.Z` | 仓库首页展示版本号 |
| Git 附注 Tag | `vX.Y.Z` | 发版标记（打在 `main` 合并节点上） |

---

## 3. 标准端到端发版顺序（手工 / 本地打包发布）

LiteKit 当前采用本地 Windows 环境构建 NSIS 安装包并手动分发，遵循「先验证产物，再推 `main` 与 Tag」原则：

1. 在 `dev` 将第 2.2 节所有版本声明文件统一更新为 `X.Y.Z`，逐行运行第 2.1 节全量门禁，提交并推送 `dev`；
2. 获用户明确发版确认后，切到 `main` 执行本地 `git merge --no-ff dev -m "chore(release): vX.Y.Z"`（暂不推送、暂不打 Tag）；
3. 在 `main` 上执行 `pnpm tauri build --bundles nsis` 生成安装包，并完成第 4 节产物完整性与运行冒烟核验；
4. 确认产物校验与运行冒烟全部正常后，执行 `git push origin main`，打附注 Tag `vX.Y.Z` 并 `git push origin vX.Y.Z`。若第 3 步构建或校验失败：
   - **尚未推送且未对外分发**：因 `main` 尚未推送远端，先确认 `git log origin/main..main` 仅含本次合并，再在本地执行 `git reset --hard origin/main` 撤销未推送合并，回到来源分支（日常发版回 `dev`，热修/回滚回对应 `hotfix/*`）修复后可沿用原版本号重来；
   - **安装包已对外分发但核验失败**：先按第 6 节停止分发/撤回下载入口，再按新补丁号或回滚流程发布新版本，严禁复用已发布版本号与 Tag。
5. 切回 `dev` 待命。

---

## 4. 发版后产物与运行核验

- **验证原则**：以实际交付的 NSIS 安装包副本完整性级别和安装后程序实测为准，不以编译日志作为唯一依据。
- **交付前完整性复查**：将 `src-tauri/target/release/bundle/nsis/LiteKit_X.Y.Z_x64-setup.exe` 复制到工作区之外的发布目录，并对**副本**执行完整性校验（必须 ≥ `8192` 中等完整性；低完整性严禁分发）：

```powershell
powershell.exe -NoProfile -File .\scripts\check-integrity.ps1 "D:\Release\LiteKit_X.Y.Z_x64-setup.exe"
```

- **核心链路冒烟核验**：
  1. 运行安装包完成覆盖安装/全新安装，确认系统托盘与主界面正常拉起；
  2. 核对主界面三大视图（工具箱 / 模型管理 / 设置）主题切换正常；
  3. 冒烟验证高频快捷键与代表性浮窗（如 `Alt+1` 截图、`Alt+2` 便签、`Alt+3` 词典、`Alt+4` 实时字幕）。

---

## 5. 客户端构建与脚本规范

### 5.1 Windows 桌面端安装包构建

- **唯一允许的打包命令（仓库根目录）**：
  ```powershell
  pnpm tauri build --bundles nsis
  ```
- **完整性检查护栏**：`scripts/tauri.cjs` 会在打包前检查项目根目录、`src-tauri` 与 `target` 的 Windows 强制完整性级别，打包后复查项目根目录、`litekit.exe` 与 NSIS 安装包。任一路径低于中等完整性（`< 8192`）即非零退出，**严禁分发该次构建**。
- 若检测到低完整性，须先排查工作区及上级目录权限继承来源，修复后再重新打包。

### 5.2 项目工程脚本清单

| 脚本 | 触发方式 | 作用 |
| :--- | :--- | :--- |
| `scripts/tauri.cjs` | `pnpm tauri <subcommand>` | 包装 `@tauri-apps/cli`，在 `build` / `bundle` 前后自动执行 Windows 完整性检查 |
| `scripts/check-integrity.ps1` | `powershell.exe -NoProfile -File .\scripts\check-integrity.ps1 <paths...>` | 查询文件/目录强制完整性 SID，拦截低完整性构建产物 |
| `scripts/check-docs.mjs` | `node scripts/check-docs.mjs` | 校验仓库内全部 Markdown 文档的本地链接与大小写是否有效 |

---

## 6. 回滚口径

- **分发层止血**：立即下架或标记故障版本的 NSIS 安装包，恢复指向前一稳定版本的下载链接。
- **版本修复**：桌面端安装程序版本号单调递增，不依赖强制降级覆盖；发布新的 `X.Y.(Z+1)` 补丁版本覆盖故障版。
- **代码层**：严格执行 [git-workflow.md](./git-workflow.md) 场景 3 的 `git revert`（确认功能取舍后再决定是否同步 `dev`）；严禁对已推送的 `main` 执行 `git reset --hard` 或 force push。
- **回滚后核验**：重新构建并按第 4 节完成完整性校验与核心链路冒烟。

---

## 7. 发版检查清单

> 纯文档更新按第 1.2 节免改版本号、不打 Tag、不重打包。

### 通用项
- [ ] `package.json`、`src-tauri/tauri.conf.json`、`src-tauri/Cargo.toml`、`README.md` 四处版本号完全一致（升级主版本时次/补丁号已归零）
- [ ] 全量门禁（`pnpm check`、`pnpm build`、`cargo test`、`node scripts/check-docs.mjs`）全部通过
- [ ] 已获得用户明确的发版确认

### Windows 客户端发版项
- [ ] 已在本地 `--no-ff` 合并后的 `main` 上通过 `pnpm tauri build --bundles nsis` 完成打包（未绕过 `scripts/tauri.cjs`）
- [ ] 已将安装包复制到工作区外，且 `scripts/check-integrity.ps1` 对副本校验通过（完整性级别 ≥ 8192）
- [ ] 已完成安装与核心模块冒烟验证，确认无误后再推送 `main` 并打/推附注 Tag `vX.Y.Z`
- [ ] 发版后已切回 `dev` 待命
