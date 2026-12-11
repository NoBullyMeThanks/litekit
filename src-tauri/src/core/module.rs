use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleAvailability {
    Active,
    Planned,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDescriptor {
    pub id: String,
    pub name: String,
    pub description: String,
    pub default_hotkey: Option<String>,
    pub phase: String,
    pub availability: ModuleAvailability,
    pub shared_engines: Vec<String>,
}

/// 有默认快捷键的工具按 Alt+1~6 展示（截图 / 便签 / 词典 / 字幕 / 录屏 / 取色），其后是文件互传。
pub fn builtin_toolbox_descriptors() -> Vec<ToolDescriptor> {
    vec![
        ToolDescriptor {
            id: "screenshot-annotate".into(),
            name: "截图与识字".into(),
            description: "框选截图、标注贴图、识字翻译与硬字幕追踪".into(),
            default_hotkey: Some("Alt+1".into()),
            phase: "已就绪".into(),
            availability: ModuleAvailability::Active,
            shared_engines: vec![],
        },
        ToolDescriptor {
            id: "sticky-notes".into(),
            name: "桌面便签".into(),
            description: "在鼠标旁记下文字、链接与图片".into(),
            default_hotkey: Some("Alt+2".into()),
            phase: "已就绪".into(),
            availability: ModuleAvailability::Active,
            shared_engines: vec![],
        },
        ToolDescriptor {
            id: "dictionary".into(),
            name: "轻量词典".into(),
            description: "划词查词、音标发音、双语例句".into(),
            default_hotkey: Some("Alt+3".into()),
            phase: "已就绪".into(),
            availability: ModuleAvailability::Active,
            shared_engines: vec![],
        },
        ToolDescriptor {
            id: "realtime-subtitle".into(),
            name: "实时字幕".into(),
            description: "系统声音实时转双语字幕".into(),
            default_hotkey: Some("Alt+4".into()),
            phase: "已就绪".into(),
            availability: ModuleAvailability::Active,
            shared_engines: vec![],
        },
        ToolDescriptor {
            id: "lightweight-recorder".into(),
            name: "轻量录屏".into(),
            description: "区域录屏导出 MP4 / GIF".into(),
            default_hotkey: Some("Alt+5".into()),
            phase: "已就绪".into(),
            availability: ModuleAvailability::Active,
            shared_engines: vec![],
        },
        ToolDescriptor {
            id: "color-picker".into(),
            name: "取色器".into(),
            description: "点取屏幕任意位置，读取 RGB 与十六进制色值".into(),
            default_hotkey: Some("Alt+6".into()),
            phase: "已就绪".into(),
            availability: ModuleAvailability::Active,
            shared_engines: vec![],
        },
        ToolDescriptor {
            id: "file-transfer".into(),
            name: "文件互传".into(),
            description: "iPhone、iPad 与 Windows 原文件互传".into(),
            default_hotkey: None,
            phase: "已就绪".into(),
            availability: ModuleAvailability::Active,
            shared_engines: vec![],
        },
    ]
}
