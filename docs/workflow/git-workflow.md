# Git 分支与发布工作流

> 适用范围：任何在本仓库执行 Git 操作的人或 AI Agent。
> 相关文档：项目门禁命令、版本文件清单、构建部署与回滚口径见 [release-and-deploy.md](./release-and-deploy.md)。

## 1. 分支模型

日常以 **3 分支（`main` / `dev` / `hotfix/*`）** 为主，按需预留可选 **`feature/*`** 临时分支：

| 分支 | 角色 | 规则 |
| :--- | :--- | :--- |
| `main` | 线上稳定版 / 生产基准（受保护） | 永远与线上状态一致；只接收通过全量门禁的合并；每次正式发版打附注 Tag |
| `dev` | 日常开发 | 新功能、优化、非紧急修复默认都在这里；日常工作结束后停留在 `dev` |
| `feature/<name>` | 可选功能 / 实验分支（按需） | 默认从 `dev` 切出，合回 `dev` 后即删；**禁止直接合入 `main`** |
| `hotfix/vX.Y.Z` | 临时热修 / 回滚 | 从当前线上 Tag 切出（无 Tag 时从 `origin/main` 切出），用完即删；**不要复用长期 `hotfix` 分支** |

> **免改版本豁免**：纯文档或无需改版本的独立静态页更新（口径见 [release-and-deploy.md](./release-and-deploy.md) 第 1.2 节）走下述流程时，**跳过改版本号与打/推 Tag**，合并信息改用常规前缀（如 `docs:` / `fix:`）；独立静态页热修可从 `origin/main` 切出 `hotfix/<desc>`。

**动文件前先确认分支：**

```powershell
git branch --show-current
```

- 常规需求：默认在 `dev`。
- 大型重构 / 并行或实验性需求（可选）：从 `dev` 切出 `feature/<name>`，完成后合回 `dev` 并删除。
- 紧急热修 / 回滚：必须在 `hotfix/vX.Y.Z`。
- 当前在 `main`：先切走再改，禁止直接在 `main` 提交。

## 2. 合并策略

- **合入 `main` 的合并统一使用 `--no-ff`**，保留合并节点，便于追溯与整次回滚。
- 可选 `feature/*` → `dev`：推荐使用 `--no-ff` 保留特性边界（或按需普通合并），完成后立即删除临时分支；**严禁跳过 `dev` 直接将 `feature/*` 合入 `main`**。
- `main` → `dev` 同步：两边分叉时 merge 天然产生合并节点；`dev` 只是落后时允许快进，不必强制 `--no-ff`。
- **不要对共享分支 `dev` 做 rebase**：会重写提交哈希，需要 force-push，破坏协作历史。
- 合并前先 `git fetch origin` / `git pull`，不要基于过期的远端状态合并。
- **Shell 兼容性**：本地命令统一逐行书写，不要在 PowerShell 5.1 中用 `&&` 拼接命令。
- **远端 `main` 开启禁止直推保护（PR/MR 模式）的等效流程**：若 GitHub / GitLab 对 `main` 开启了强制 PR/MR 保护、不允许直接 `git push origin main`，将下文各场景第 5 步的本地 `git merge --no-ff` + `git push origin main` 替换为：推送源分支（`dev` 或 `hotfix/*`）→ 创建指向 `main` 的 PR/MR → 在平台选择 **Create a merge commit**（严禁 Squash 或 Rebase，确保保留 `--no-ff` 合并节点）→ 合入后本地执行 `git checkout main`、`git pull origin main`，再在合并节点上打并推送附注 Tag（或直接通过平台 Release 创建 Tag）。

## 3. 场景 1：日常开发与上线（dev → main）

适用：新功能、常规优化、非紧急修复。

```powershell
# 1. 同步 dev
git checkout dev
git pull origin dev

# 2. 开发、验证、提交、备份
# 运行项目日常检查命令（类型检查 / Lint，见 release-and-deploy.md）
# 暂存前先执行 git status，确认没有无关临时文件或敏感文件混入工作区
git status
git add -A
git commit -m "feat(scope): 功能描述"
git push origin dev

# 3. 预合 main（当 origin/main 领先 dev 时执行；因发版使用 --no-ff，首次发版后通常每次都会同步上次合并节点）
git fetch origin
git merge origin/main
# 若有冲突：解决后分别执行 git add -A、git commit，再继续下一步

# 4. 统一版本号并执行发版前全量门禁（必做，无论 main 是否有新提交）
# 按 release-and-deploy.md 将项目所有版本声明文件同步改为 X.Y.Z
# 运行项目全量门禁命令（类型检查 + 单元测试 + 生产构建验证，见 release-and-deploy.md）
# （免改版本更新跳过改版本号与下方提交；若第 3 步有合并提交仍须 push dev）
git status
git add -A
git commit -m "chore: 发布版本号升级至 X.Y.Z"
git push origin dev

# 5. 合并到 main、执行发布验证、再推送与打 Tag（需用户明确确认发版后执行）
git checkout main
git pull origin main
git merge --no-ff dev -m "chore(release): vX.Y.Z"
# - 手工 / 本地触发部署：先在当前 main 上执行构建、部署与线上验证（见 release-and-deploy.md），
#   确认正常后再推送 main 与 Tag；若推送前构建/部署失败，须先按 release-and-deploy.md 第 3.1 节撤销本地未推送合并，再回 dev 修复重来。
# - CI/CD 推送触发部署（监听 main 或 Tag 自动发布）：先推送 main 与 Tag 触发流水线，
#   完成后立即执行线上核验；若发布异常走新补丁号/回滚，严禁删改已推送 Tag。
git push origin main
git tag -a vX.Y.Z -m "release: vX.Y.Z 发版说明"
git push origin vX.Y.Z

# 6. 回到 dev 待命
git checkout dev
```

### 3.1 可选：用 `feature/*` 隔离大重构或并行功能

日常小改动直接按上文在 `dev` 开发即可；当需要隔离长周期重构、并行开发不同发版节奏的功能或高风险实验时，可按需切临时分支：

```powershell
# 从 dev 切出并开发
git checkout dev
git pull origin dev
git checkout -b feature/feat-name
# ... 开发、运行日常检查、提交 ...

# 完成后合回 dev 并立即删除临时分支（严禁直接合入 main）
git checkout dev
git pull origin dev
git merge --no-ff feature/feat-name -m "feat(scope): 合并 feature/feat-name"
git push origin dev
git branch -d feature/feat-name
```

要点：

- Tag 打在 `main` 的合并节点上，不要手动指向 `dev` 的某个提交。
- 合并前必须通过全量门禁（无论 `main` 是否有新提交）。
- 所有版本声明文件必须同步修改，不能只改一处。
- 涉及手工 / 本地构建与部署时，先在本地合并后的 `main` 上完成发布与核验，再推送 `main` 和 Tag；若由 CI/CD 监听 `main` 或 Tag 自动发布，则推送触发后完成线上核验（详见 [release-and-deploy.md](./release-and-deploy.md) 第 3 节）。

## 4. 场景 2：线上紧急修 Bug（hotfix/* → main & dev）

适用：线上出现必须立刻修复、而 `dev` 还有未完成功能不能一起上线的情况。

> 以下示例假设当前线上为 `v1.0.3`，下一补丁号为 `v1.0.4`；执行时替换为实际版本号（分支名不要使用 `(Z+1)` 之类的占位字符）。

```powershell
# 1. 对齐最新 main 与远端 Tag
git checkout main
git pull origin main
git fetch origin --tags

# 2. 从当前线上 Tag 切出临时分支（无历史 Tag 时改为 origin/main；不要复用旧 hotfix 分支）
git checkout -b hotfix/v1.0.4 v1.0.3

# 3. 修复、验证并提交
# ... 修改代码并运行项目日常检查（见 release-and-deploy.md）...
git status
git add -A
git commit -m "fix(scope): 修复线上 xxx 问题"
git push origin hotfix/v1.0.4

# 4. 统一版本号并运行全量门禁（将项目所有版本声明文件改为 1.0.4，再跑全量门禁以覆盖版本校验）
git status
git add -A
git commit -m "chore: 发布版本号升级至 1.0.4"
git push origin hotfix/v1.0.4

# 5. 合并 main、执行发布验证、再推送与打 Tag（需用户明确确认发版后执行）
git checkout main
git pull origin main
git merge --no-ff hotfix/v1.0.4 -m "fix: 热修 v1.0.4"
# 手工/本地部署：先在当前 main 上执行构建部署并验证通过再推送（推送前失败按 release-and-deploy.md 第 3.1 节撤销本地合并并回 hotfix 分支修复）；CI 触发部署：推送后核验
git push origin main
git tag -a v1.0.4 -m "hotfix: 修复 xxx 问题"
git push origin v1.0.4

# 6. 先同步 dev，再删除临时分支
git checkout dev
git pull origin dev
git merge main -m "chore: 同步 hotfix 至 dev"
# 若有冲突：解决后分别执行 git add -A、git commit
git push origin dev

git branch -d hotfix/v1.0.4
git push origin --delete hotfix/v1.0.4
```

要点：

- **严禁基于 `dev` 修线上 Bug**：会把未测试功能带进生产。
- 必须先同步 `dev`，确认无误后再删除 `hotfix` 分支。
- 热修发布后不同步 `dev`，下一次发版会把 Bug 带回来。

## 5. 场景 3：线上故障紧急回滚（revert → 安全回退）

适用：新版本刚上线即出现严重故障。

> 以下示例假设故障版本为 `v1.0.3`，回滚后的新补丁号为 `v1.0.4`；执行时替换为实际版本号。

### 5.1 第一阶段：先止血，再改代码

不要等代码回滚重新构建。先把线上切回上一个已冻结的可用构建/镜像，具体操作见 [release-and-deploy.md](./release-and-deploy.md) 的「回滚口径」。

### 5.2 第二阶段：代码层非破坏性回退

```powershell
# 1. 对齐最新 main 与远端 Tag
git checkout main
git pull origin main
git fetch origin --tags

# 2. 从故障版本切出临时分支
git checkout -b hotfix/v1.0.4 v1.0.3

# 3. 非破坏性撤销（git revert 会自动生成一条普通反向提交，记为 R）
# 回滚整次发版（Tag 指向合并提交时）
git revert -m 1 v1.0.3
# 如果 Tag 不在合并提交上，换成对应的 merge commit：
# git revert -m 1 <merge-commit>
# 只回滚单个普通提交：
# git revert <commit>
# 若有冲突：解决后分别执行 git add -A、git revert --continue

# 4. 统一版本号并验证
# 将项目所有版本声明文件改为 1.0.4，并运行全量门禁（见 release-and-deploy.md）
git status
git add -A
git commit -m "chore: 发布版本号升级至 1.0.4"
git push origin hotfix/v1.0.4

# 5. 合并 main、执行发布验证、再推送与打 Tag（需用户明确确认发版后执行）
git checkout main
git pull origin main
git merge --no-ff hotfix/v1.0.4 -m "revert: 回滚 v1.0.3"
# 按 release-and-deploy.md 第 3 节发布 v1.0.4 覆盖故障版，以对齐 main 与线上状态
# （仅手工部署模式允许暂用旧镜像止血而不重发，须记录线上临时版本直至下次发版）
git push origin main
git tag -a v1.0.4 -m "revert: 回滚 v1.0.3 故障改动"
git push origin v1.0.4
```

> **⚠ 停下来先确认功能取舍，再决定第 6 步！**
>
> 把回滚后的 `main` 同步到 `dev`，会直接删除 `dev` 工作区里 `v1.0.3` 对应的功能代码。**不确定功能是保留还是放弃时，必须先问用户，不要直接把 `main` 合回 `dev`。**

**路径 A：功能还要保留，修完 Bug 后重新上线（常见，默认推荐）**

- **不要**把 `main` 同步回 `dev`，避免把正在修的功能代码抹掉。
- `main` 与 `v1.0.4` Tag 推送完成后，仍在 `main` 上清理临时回滚分支，再切回 `dev` 修复 Bug：

```powershell
# 仍在 main 分支上删除临时分支（hotfix 已合入 main 而未合入 dev，先删再切 dev 才能用 -d 安全删除）
git branch -d hotfix/v1.0.4
git push origin --delete hotfix/v1.0.4
git checkout dev
```

- **下次重新上线前**：须先对上次生成的普通反向提交 `R` 做一次 revert-of-revert，否则 Git 会认为旧功能已合入过而静默丢失。从 `origin/main` 切临时分支执行 `git revert <R>` 并合回 `dev` 后，再按场景 1 发 `v1.0.5`：

```powershell
# 1. 从最新 main 切临时分支，定位并 revert 单提交 R（revert-of-revert）
git fetch origin
# 定位上次 revert 生成的普通提交 R（不要指向 v1.0.4 合并提交）
git log --no-merges --oneline v1.0.3..v1.0.4
# 从 origin/main 切临时分支执行反向撤销，避免直推 main
git checkout -b feature/reapply-v1.0.3 origin/main
git revert <R>
# 注意：<R> 是单次普通 revert 提交，不要加 -m 1
# 若版本声明文件报冲突（R 曾将版本号撤回旧值），解决冲突保留 1.0.4 后执行 git add -A、git revert --continue

# 2. 合回 dev 并删除临时分支，再按场景 1 统一版本号为 1.0.5、跑全量门禁并合入 main
git checkout dev
git pull origin dev
git merge --no-ff feature/reapply-v1.0.3 -m "chore: 撤销 v1.0.4 回滚以重新上线功能"
git branch -d feature/reapply-v1.0.3
```

**路径 B：确定彻底放弃该功能**

```powershell
# 先同步 dev，确认无误后再删除临时分支
git checkout dev
git pull origin dev
git merge main -m "chore: 同步回滚至 dev"
# 若有冲突：解决后分别执行 git add -A、git commit
git push origin dev

git branch -d hotfix/v1.0.4
git push origin --delete hotfix/v1.0.4
```

`-m 1` 的含义：合并提交有两个父提交，`-m 1` 选择第一个父提交（即合并进入的分支，通常是 `main`）。不带 `-m` 时 Git 会拒绝 revert 合并提交。

## 6. 提交信息规范

- 遵循 Conventional Commits：`feat(scope): ...`、`fix(scope): ...`、`docs: ...`、`chore: ...`、`refactor: ...`、`test: ...`、`revert: ...`。
- 发版合并：`chore(release): vX.Y.Z`。
- 热修合并：`fix: 热修 vX.Y.Z`。
- 回滚合并：`revert: 回滚 vX.Y.Z`。
- 一次提交只做一件事，不要混入无关格式化。

## 7. Tag 规范

- 使用附注 Tag：`git tag -a vX.Y.Z -m "release: ..."`。
- Tag 打在 `main` 的合并提交上。
- 推送 Tag：`git push origin vX.Y.Z`。
- **禁止删除、移动或复用已发布 Tag**；回滚必须发新的补丁号。

## 8. 常见错误（出现即停）

| 错误 | 后果 | 正确做法 |
| :--- | :--- | :--- |
| 复用 `git checkout -b hotfix` | 第二次报 branch already exists，分支停在旧位置 | 用 `hotfix/vX.Y.Z`，用完删除 |
| `git merge dev` 合入 main | 快进，历史变直线，看不出合并点 | `git merge --no-ff dev` |
| 对合并提交执行 `git revert <merge>` | 报 `is a merge but no -m option` | `git revert -m 1 <merge>` |
| 回滚后直接同步 dev | dev 的功能代码被删除 | 先确认功能取舍：保留走场景 3 路径 A（不同步 dev，重发前 revert-of-revert 再合回 dev）；确认放弃才同步 |
| `feature/*` 直接合入 main | 绕过 dev 集成与门禁 | 先合回 `dev` 并删除临时分支，再从 `dev` 合入 `main` |
| 在 PowerShell 5.1 中使用 `&&` | 语法报错无法执行 | 拆成多行命令执行，不要用 `&&` 拼接 |
| 对 dev 执行 rebase | 重写共享历史，需要 force-push | 用 merge |
| 在 main 上直接提交 | 生产基准被污染 | 切到 `dev` / `feature/*` / `hotfix/*` |
| 热修先删 hotfix 再同步 dev | 同步失败时修复分支已丢 | 先同步 `dev`，再删除 `hotfix` |
| 盲目使用 `git add .` 或跳过 `git status` 直接 `git add -A` | `git add .` 在子目录会漏掉外部变更；未检视的 `git add -A` 可能误暂存临时文件或敏感文件 | 先运行 `git status` 确认无无关/敏感未跟踪文件，再在仓库根目录执行 `git add -A`（或按路径精确暂存） |
| 发版 Tag 打在 dev 的提交上 | 无法表示发版合并点 | 打在 `main` 的合并提交上 |
| `git merge --no-ff` 提示 `Already up to date` | 没有新提交，Tag 会打在旧节点上 | 停下确认分支与版本号，不要继续打 Tag |

## 9. 发版前检查清单

> 纯文档 / 免改版本的独立静态页更新按第 1 节豁免条款跳过改版本号、无构建脚本时的代码门禁与打 Tag。

- [ ] 当前在 `dev`，已 `git pull origin dev`
- [ ] 如 `main` 有新提交，已预合 `origin/main` 并解决冲突
- [ ] 项目全量门禁（类型检查 + 测试 + 生产构建验证，如适用）全部通过
- [ ] 所有版本声明文件版本号一致
- [ ] 已获得用户明确的发版确认
- [ ] 本地合并 `main` 使用 `--no-ff`
- [ ] 涉及手工/本地部署时，已在本地合并后的 `main` 上完成构建部署与线上验证；若为 CI 推送触发部署，推送后已确认流水线与线上核验通过
- [ ] 推送 `main`，并将附注 Tag 打在 `main` 的合并提交上并推送
- [ ] 发版后切回 `dev`
