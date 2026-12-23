<div align="center">
  <img src="./src-tauri/icons/128x128.png" alt="LiteKit Logo" width="96" height="96" />
  <h1>LiteKit</h1>
  <p>轻量级 Windows 桌面模块化效率工具箱 —— 实时双语字幕 · 截图识字贴图 · 轻量录屏 · 划词词典</p>

  <p>
    <img src="https://img.shields.io/badge/version-3.0.1-141413?style=flat-square" alt="Version 3.0.1" />
    <img src="https://img.shields.io/badge/platform-Windows%2010%2F11-141413?style=flat-square" alt="Windows" />
    <img src="https://img.shields.io/badge/Tauri-2.x-141413?style=flat-square" alt="Tauri 2" />
    <img src="https://img.shields.io/badge/license-MIT-141413?style=flat-square" alt="MIT License" />
  </p>
</div>

---

## 软件简介

**LiteKit** 是一款基于 **Tauri 2 + Rust + React** 构建的轻量级 Windows 桌面效率工具箱。所有核心能力均以原生 Rust 与轻量嵌入式引擎实现，**无需 Python 环境、无需 FFmpeg 外部依赖**；各类浮窗采用按需创建、关闭即销毁策略，日常静默驻留内存极低。

### 核心功能模块

| 模块 | 默认快捷键 | 功能亮点 |
| :--- | :---: | :--- |
| **截图与识字** | `Alt+1` | 多显示器 DPI 感知框选截图、可二次编辑的矢量标注（画完可再选中、拖动位移、拖控制点缩放，支持撤销/重做）、桌面置顶贴图（Pin）、内置 PP-OCRv4 离线文字识别翻译，以及视频硬字幕区域实时追踪 |
| **桌面便签** | `Alt+2` | 在鼠标旁新建便签，记录文字、网址、图片与待办，支持拖动、缩放、置顶和 0–100% 背景不透明度；右键菜单可剪切/复制/粘贴、设置加粗、斜体、列表、待办、插入图片并调整背景透明度，图片可拖右/下边缘改大小 |
| **轻量词典** | `Alt+3` | 全局划词查词，结合内置离线 ECDICT SQLite 词库与在线词典兜底，提供英/美音标发音、双语例句及可选 AI 语境解析 |
| **实时字幕** | `Alt+4` / `Alt+L`（穿透） | 基于 WASAPI 采集系统播放音频，集成 Silero VAD + 本地 SenseVoice / Whisper Turbo 语音识别，支持极速在线翻译、自定义 OpenAI 兼容接口及本地 Qwen2.5 离线翻译，单句悬浮双语字幕条支持鼠标穿透 |
| **轻量录屏** | `Alt+5` | 零 FFmpeg，直接调用 Windows Media Foundation 编码 H.264 MP4（支持同步录制系统声音）及内置 GIF 编码器；悬浮录制控制条自动排除出录屏画面 |
| **屏幕取色器** | `Alt+6` | 类似 PS 吸管：整屏冻结画面取色，放大镜实时预览，单击即可读取并复制 `#RRGGBB` 与 `RGB(r, g, b)` |
| **文件互传** | — | iPhone、iPad 用 Safari 扫码与 Windows 双向传输原文件，手机端无需安装 App |

---

## Windows 安装包

在项目根目录运行 `pnpm tauri build --bundles nsis`。打包前会检查项目和构建目录的 Windows 完整性级别，完成后会复查项目、主程序和 NSIS 安装包。检查失败时命令返回非零退出码，请勿分发该次构建。

如果检测到低完整性，请先检查工作区和上级目录的权限来源。发布时建议将安装包复制到工作区之外，并对副本再次运行以下检查，避免后续工作区权限变更影响交付文件。

```powershell
powershell.exe -NoProfile -File .\scripts\check-integrity.ps1 "安装包的完整路径"
```

直接调用 `cargo tauri` 或 `pnpm exec tauri` 会绕过项目的检查脚本。

## 开源协议

本项目基于 [MIT License](./LICENSE) 开源，你可以自由使用、修改和分发。
