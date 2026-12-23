<div align="center">
  <img src="./src-tauri/icons/128x128.png" alt="LiteKit Logo" width="92" height="92" />
  <h1>LiteKit</h1>
  <p>轻量级 Windows 桌面模块化效率工具箱 —— 截图识字 · 桌面便签 · 划词词典 · 实时双语字幕 · 轻量录屏 · 屏幕取色 · 文件互传</p>

  <p>
    <img src="https://img.shields.io/badge/version-3.0.1-141413?style=flat-square" alt="Version 3.0.1" />
    <img src="https://img.shields.io/badge/platform-Windows%2010%2F11-141413?style=flat-square" alt="Windows" />
    <img src="https://img.shields.io/badge/Tauri-2.x-141413?style=flat-square" alt="Tauri 2" />
    <img src="https://img.shields.io/badge/Rust-Native-141413?style=flat-square" alt="Rust" />
    <img src="https://img.shields.io/badge/license-MIT-141413?style=flat-square" alt="MIT License" />
  </p>
</div>

---

## 简介

**LiteKit** 是一款基于 **Tauri 2 + Rust + React 19** 打造的轻量级 Windows 桌面模块化效率工具箱，将日常高频的屏幕处理、文字查询、实时字幕与跨设备传输整合进一个克制、响应迅速的原生客户端中。

所有核心能力均基于原生 Rust 与嵌入式推理/编码引擎实现，**无需 Python 环境、无需外部 FFmpeg**；采用单色纸墨双主题与多窗口按需创建机制，关闭浮窗即回收资源，日常常驻托盘内存占用极低。

---

## 界面预览

<table>
  <tr>
    <td width="50%" align="center">
      <img src="./docs/assets/toolbox-light.png" alt="工具箱主界面（浅色模式）" />
      <br />
      <sub>主界面 · 工具箱（浅色模式）</sub>
    </td>
    <td width="50%" align="center">
      <img src="./docs/assets/toolbox-dark.png" alt="工具箱主界面（深色模式）" />
      <br />
      <sub>主界面 · 工具箱（深色模式）</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="./docs/assets/models-light.png" alt="模型管理界面" />
      <br />
      <sub>模型管理 · 本地离线引擎与翻译源按需切换</sub>
    </td>
    <td width="50%" align="center">
      <img src="./docs/assets/transfer-light.png" alt="局域网文件互传窗口" />
      <br />
      <sub>文件互传 · 手机浏览器扫码局域网原文件双向传输</sub>
    </td>
  </tr>
</table>

---

## 核心功能

| 模块 | 默认快捷键 | 功能说明 |
| :--- | :---: | :--- |
| **截图与识字** | `Alt+1` | 多显示器 DPI 感知框选截图、可二次编辑的矢量标注（选中位移、缩放、撤销/重做）、桌面置顶贴图（Pin）、内置 PP-OCRv4 离线文字识别翻译，以及视频硬字幕区域实时追踪 |
| **桌面便签** | `Alt+2` | 在鼠标旁快速新建置顶便签，支持富文本、待办、链接与图片插图（可拖边缘调整大小），支持 0–100% 背景不透明度调节与本地 SQLite 持久化 |
| **轻量词典** | `Alt+3` | 全局划词查词，内置 77 万词条 ECDICT 离线词库并支持在线词典兜底，提供英/美音标发音、双语例句及可选 AI 语境解析 |
| **实时字幕** | `Alt+4` / `Alt+L` | 采集系统播放音频，实时输出单句双语悬浮字幕条；支持 `Alt+L` 一键切换鼠标穿透，不遮挡视频或会议操作 |
| **轻量录屏** | `Alt+5` | 框选区域导出硬件编码 H.264 MP4（支持同步录制系统声音）或轻量 GIF，悬浮控制条自动排除在录制画面之外 |
| **取色器** | `Alt+6` | 整屏冻结画面放大镜取色，实时预览像素坐标，单击即复制 `#RRGGBB` 或 `RGB(r, g, b)` 色值 |
| **文件互传** | — | 局域网内启动临时 HTTP 服务并生成配对二维码，手机浏览器扫码即可与电脑双向收发原文件，无需安装手机 App |

### 迷你缩小栏（少打扰、随手即用）

点击主界面右上角的**「迷你栏」**，即可将主窗口收起为一条仅 `350 × 46 px` 的悬浮胶囊条，专为「长期常驻桌面、又不愿被工具窗口遮挡视线」的场景设计：

<p align="center">
  <img src="./docs/assets/mini-dock.png" alt="迷你缩小栏：贴边隐藏、浅深悬浮态与左右竖向形态" width="880" />
</p>

- **几乎零屏幕打扰**：拖至屏幕任意四边（上 / 下 / 左 / 右）即可自动吸附隐藏，平时仅在边缘露出一道约 `7 px` 的纤细提示微条，不挡代码、文档或视频画面；多显示器环境下自动忽略双屏拼接缝，跨屏移动光标不会误弹。
- **即触即用、免记快捷键**：完整收纳全部 7 个高频工具与运行中状态指示，鼠标滑到边缘微条即刻丝滑滑出，单击直接触发，移开光标后自动收回；吸附左右边缘时自动切换为竖向形态（`46 × 350 px`），按需随时拖动换边。
- **无缝切回主界面**：主窗口后台轻量化保活，点击迷你栏上的展开按钮即可瞬时淡入回到主界面，不必反复去任务栏或系统托盘寻找。

除迷你栏外，主界面左下角还提供四种预设**全局运行模式**（轻量模式 / 自定义 AI 模式 / 纯离线模式 / 性能模式），一键联动切换语音、翻译与录屏策略。

---

## 这个项目是怎么做的

### 技术栈与架构分层

- **桌面壳与多窗口前端**：`Tauri 2` + `React 19` + `TypeScript` + `Tailwind CSS v4` + `Vite 6`
  - 拆分 12 个独立轻量前端入口（主界面、迷你栏、截图选区、置顶贴图、OCR 结果、便签、词典、悬浮字幕、录屏条、取色器、文件互传、轻提示），按需建窗、按需销毁。
  - 首屏通过 URL 查询参数同步主题与 Win32 DWM 沉浸式边框，消除浅/深色切换与开窗白屏闪烁。
- **原生 Rust 后端引擎**（`src-tauri/`）：
  - **系统音频与实时字幕**：通过 `wasapi` 采集系统回采音频 → `Silero VAD` 端点检测 → `sherpa-onnx`（SenseVoice）或 `Whisper Turbo` 本地语音识别 → 极速在线翻译 / OpenAI 兼容自定义接口 / 本地 `Qwen2.5`（GGUF）离线翻译。
  - **抓屏与屏幕识字**：`xcap` 跨屏原生抓屏 + `ort`（ONNX Runtime）运行内置 `PP-OCRv4` 离线检测识别，支持帧差触发的视频硬字幕追踪。
  - **零 FFmpeg 录屏编码**：直接调用 Windows `Media Foundation` 硬件编码 H.264 MP4，GIF 录制采用 `color_quant` + `weezl` 纯 Rust 编码，并通过 Win32 窗口显示亲和性将录制条自动排除出画面。
  - **本地存储与离线词库**：`rusqlite` 静态嵌入式 SQLite 分别驱动便签持久化与 ECDICT 离线词库，无需外部数据库服务。
  - **局域网文件互传**：内置 `axum` 轻量服务端 + `qrcode` 生成一次性配对码与二维码，分块流式读写并校验文件哈希，支持大文件传输。

### 目录结构

```text
├── src/                      # React 多窗口前端入口与共享组件
│   ├── settings/             # 主界面（工具箱 / 模型管理 / 设置）
│   ├── dock/                 # 悬浮迷你工具栏
│   ├── selector/             # 截图框选与矢量标注画布
│   ├── ocr/ & pin/           # OCR 识字结果窗与桌面置顶贴图
│   ├── notes/ & dict/        # 桌面便签（TipTap）与轻量词典
│   ├── overlay/ & recorder/  # 双语字幕条与录屏控制条
│   ├── picker/ & transfer/   # 屏幕取色器与局域网文件互传
│   └── shared/               # 共享组件、类型与主题工具
├── src-tauri/src/
│   ├── core/                 # 音频重采样、抓屏、本地推理引擎管理、窗口与托盘调度
│   └── modules/              # 7 大业务模块命令与流水线（subtitle/screenshot/ocr/notes/dict/recorder/transfer）
├── scripts/                  # 打包完整性护栏脚本（tauri.cjs / check-integrity.ps1）与文档校验
└── docs/                     # UI 设计规范、Git 协作与发版流程文档
```

---

## 环境要求与快速开始

### 直接使用（Windows 用户）
- **系统要求**：Windows 10 / 11（x64，需系统内置 Microsoft Edge WebView2 Runtime）。
- 前往 Releases 下载安装 `LiteKit_x.x.x_x64-setup.exe` 即可使用。
- **离线资源说明**：安装包仅内嵌轻量基础运行时（Silero VAD、PP-OCRv4 等），其余大型离线语音/翻译/词典模型可在软件「模型管理」中按需一键下载或删除，默认完全本地运行。

### 本地开发与打包

前置依赖：Node.js 20+、`pnpm`、Rust 工具链（MSVC）。

```powershell
# 安装前端依赖
pnpm install

# 启动开发模式（前端热更新 + Rust 后端）
pnpm tauri dev

# 构建 Windows NSIS 安装包（内置 Windows 完整性级别校验）
pnpm tauri build --bundles nsis
```

> 完整的协作分支模型、发版流程与完整性校验说明见 [docs/workflow/release-and-deploy.md](./docs/workflow/release-and-deploy.md)。

---

## 开源协议

本项目基于 [MIT License](./LICENSE) 开源，你可以自由使用、修改和分发。
