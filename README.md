<div align="center">
  <img src="./src-tauri/icons/128x128.png" alt="LiteKit Logo" width="96" height="96" />
  <h1>LiteKit</h1>
  <p>轻量级 Windows 桌面模块化效率工具箱 —— 实时双语字幕 · 截图识字贴图 · 轻量录屏 · 划词词典</p>

  <p>
    <img src="https://img.shields.io/badge/version-1.1.0-38bdf8?style=flat-square" alt="Version 1.1.0" />
    <img src="https://img.shields.io/badge/platform-Windows%2010%2F11-0078d4?style=flat-square" alt="Windows" />
    <img src="https://img.shields.io/badge/Tauri-2.x-24c8db?style=flat-square" alt="Tauri 2" />
    <img src="https://img.shields.io/badge/license-MIT-22c55e?style=flat-square" alt="MIT License" />
  </p>
</div>

---

## 软件简介

**LiteKit** 是一款基于 **Tauri 2 + Rust + React** 构建的轻量级 Windows 桌面效率工具箱。所有核心能力均以原生 Rust 与轻量嵌入式引擎实现，**无需 Python 环境、无需 FFmpeg 外部依赖**；各类浮窗采用按需创建、关闭即销毁策略，日常静默驻留内存极低。

### 核心功能模块

| 模块 | 默认快捷键 | 功能亮点 |
| :--- | :---: | :--- |
| **实时字幕** | `Alt+1` / `Alt+L`（穿透） | 基于 WASAPI 采集系统播放音频，集成 Silero VAD + 本地 SenseVoice / Whisper Turbo 语音识别，支持极速在线翻译、自定义 OpenAI 兼容接口及本地 Qwen2.5 离线翻译，单句悬浮双语字幕条支持鼠标穿透 |
| **截图与识字** | `Alt+2` | 多显示器 DPI 感知框选截图、基础标注、桌面置顶贴图（Pin）、内置 PP-OCRv4 离线文字识别翻译，以及视频硬字幕区域实时追踪 |
| **轻量词典** | `Alt+3` | 全局划词查词，结合内置离线 ECDICT SQLite 词库与在线词典兜底，提供英/美音标发音、双语例句及可选 AI 语境解析 |
| **桌面便签** | `Alt+4` | 在鼠标旁新建便签，记录文字、网址、图片与待办，支持拖动、缩放、置顶和 0–100% 背景不透明度；右键菜单可剪切/复制/粘贴、设置加粗、斜体、列表、待办、插入图片并调整背景透明度，图片可拖右/下边缘改大小 |
| **轻量录屏** | `Alt+5` | 零 FFmpeg，直接调用 Windows Media Foundation 编码 H.264 MP4（支持同步录制系统声音）及内置 GIF 编码器；悬浮录制控制条自动排除出录屏画面 |

### 桌面交互体验

- **便签自动保存在本机**。按 `Esc` 收起，右键菜单可在正文中剪切 / 复制 / 粘贴、设置加粗/斜体/列表/待办、插入图片，并调整背景不透明度（调到 0% 时便签只保留正文）；截图选区工具栏也可以把当前截图和标注直接添加到新便签。

- **双形态无缝切换**：支持完整主界面与「迷你悬浮工具栏」一键切换，主界面支持日间 / 夜间双主题且切换无白屏闪烁。
- **迷你栏桌边自动缩进**：拖动至桌面**真正的外边界**（自动过滤多显示器拼接过渡区）时自动吸附并缩进隐藏，鼠标触碰边缘平滑展开；上下边缘横向排布，左右边缘自动切换为纵向图标/文字布局。

---

## 软件架构

LiteKit 采用**前端多入口轻量化 WebView + 后端 Rust 核心服务与模块化管道**的分层架构：

```mermaid
flowchart TB
  subgraph Frontend["前端渲染层（React 19 + TypeScript + Tailwind CSS 4）"]
    W1["主界面 settings.html"]
    W2["迷你栏 dock.html"]
    W3["字幕浮窗 overlay.html"]
    W4["截图选区/贴图/OCR selector · pin · ocr-result"]
    W5["录屏条/词典/提示 recorder · dict · toast"]
  end

  subgraph Core["Rust 核心基础设施层（src-tauri/src/core）"]
    C1["窗口生命周期与桌边停靠控制器<br/>window.rs · dock.rs"]
    C2["系统托盘 / 全局热键 / 持久化配置<br/>tray.rs · settings.rs"]
    C3["原生采集层<br/>WASAPI 回环 · xcap 抓屏 · Win32 API"]
    C4["本地 AI 与翻译引擎层<br/>Sherpa/Whisper · Silero VAD · PP-OCRv4 · Qwen/在线翻译"]
  end

  subgraph Modules["业务功能模块层（src-tauri/src/modules）"]
    M1["subtitle<br/>实时字幕流水线"]
    M2["screenshot & ocr<br/>截图/贴图/硬字幕追踪"]
    M3["recorder<br/>MP4 (Media Foundation) & GIF"]
    M4["dict<br/>ECDICT SQLite & 划词查词"]
  end

  Frontend <-->|"Tauri IPC / Events"| Modules
  Modules --> Core
```

### 目录结构

```text
.
├── src/                        # 前端多窗口页面与共享组件
│   ├── settings/               # 完整主界面（工具箱、模型管理、设置）
│   ├── dock/                   # 迷你悬浮工具栏（横/纵向自适应 + 边缘隐藏指示条）
│   ├── overlay/                # 透明置顶双语字幕条
│   ├── selector/               # 多显示器全屏框选（截图 / 录屏共用）
│   ├── pin/                    # 桌面置顶贴图浮窗
│   ├── ocr/                    # OCR 识别与翻译结果浮窗
│   ├── recorder/               # 悬浮录屏控制胶囊条
│   ├── dict/                   # 轻量词典浮窗
│   ├── toast/                  # 非侵入式轻量提示胶囊
│   └── shared/                 # 公共类型与 UI 组件
├── src-tauri/                  # Tauri 2 + Rust 原生后端
│   ├── src/core/               # 窗口管理、桌边停靠、音频回环、抓屏、本地推理与翻译引擎
│   ├── src/modules/            # 字幕、截图、OCR、录屏、词典五大业务模块命令与管道
│   ├── resources/models/       # 随包内置的轻量运行时、VAD 与 PP-OCRv4 模型
│   └── tauri.conf.json         # Tauri 应用与 NSIS 打包配置
└── *.html                      # 各独立 WebView 窗口入口 HTML
```

---

## 快速启动

### 环境要求

- **操作系统**：Windows 10 / Windows 11（64 位，内置 WebView2 Runtime）
- **Node.js**：`20+` 与 **pnpm**（`9+`）
- **Rust**：稳定版 Rust 工具链（`rustup`）与 **Visual Studio Build Tools（MSVC C++ 生成工具）**

### 本地开发

```bash
# 1. 安装前端依赖
pnpm install

# 2. 启动 Tauri 开发模式（自动拉起 Vite 前端与 Rust 后端）
pnpm tauri dev
```

### 生产构建

```bash
# 方式一：构建完整 Windows NSIS 安装包
pnpm tauri build

# 方式二：仅构建单文件 Release 可执行程序（src-tauri/target/release/litekit.exe）
pnpm build
cargo build --release --features custom-protocol --manifest-path src-tauri/Cargo.toml
```

> **模型说明**：截图识字（PP-OCRv4）与语音活动检测（Silero VAD）已随 `src-tauri/resources/models/` 内置；语音识别（SenseVoice / Whisper Turbo）、离线翻译（Qwen2.5）和离线词库（ECDICT）可在软件内「模型管理」页面按需一键下载至 `models/` 目录。

---

## 开源协议

本项目基于 [MIT License](./LICENSE) 开源，你可以自由使用、修改和分发。
