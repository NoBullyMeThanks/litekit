use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri::ipc::Request;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::core::capture::copy_text_to_clipboard;
use crate::core::local::manager::{is_ocr_installed, is_qwen_installed, resolve_models_root};
use crate::core::local::ocr::PpOcrV4Engine;
use crate::core::local::online_translator::UnifiedTranslator;
use crate::core::local::text_clean::is_primarily_chinese;
use crate::core::settings::LocalTranslatorKind;
use crate::core::window::{
    close_all_selector_windows, close_ocr_result_window, close_overlay_window,
    ensure_overlay_window, ensure_settings_window, open_ocr_result_window, show_toast_popup,
};
use crate::modules::ocr::tracker::{start_ocr_tracker, OcrTrackRegion};
use crate::modules::screenshot::commands::{screenshot_png, screenshot_region};
use crate::modules::subtitle::pipeline::{SubtitleEventSink, SubtitleLine, SubtitleStatusEvent};
use crate::AppState;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrResultPayload {
    pub status: String, // "loading" | "done" | "error"
    pub source_text: String,
    pub translated_text: String,
    pub is_chinese_only: bool,
    pub engine_label: String,
    pub elapsed_ms: u64,
    pub error: Option<String>,
}

struct OcrOverlaySink {
    app: AppHandle,
}

impl SubtitleEventSink for OcrOverlaySink {
    fn on_subtitle(&self, line: SubtitleLine) {
        let _ = self.app.emit("subtitle:line", &line);
    }

    fn on_audio_level(&self, _rms: f32) {}

    fn on_error(&self, message: String) {
        let _ = self.app.emit("subtitle:error", &message);
        show_toast_popup(&self.app, "err", message, 3200);
    }
}

async fn get_or_load_ocr(state: &AppState) -> Result<Arc<PpOcrV4Engine>, String> {
    {
        let guard = state.ocr_engine.lock().await;
        if let Some(engine) = guard.as_ref() {
            return Ok(engine.clone());
        }
    }
    let root = resolve_models_root();
    if !is_ocr_installed(&root) {
        return Err("尚未安装「PP-OCRv4」识字模型（15 MB），请先在「模型管理」页下载".into());
    }
    let loaded = tokio::task::spawn_blocking(move || PpOcrV4Engine::load(&root))
        .await
        .map_err(|e| format!("加载 OCR 引擎线程异常: {e}"))??;
    let arc = Arc::new(loaded);
    let mut guard = state.ocr_engine.lock().await;
    *guard = Some(arc.clone());
    Ok(arc)
}

/// 单次选区 OCR 识字 + 翻译：先校验模型并关闭选区窗，弹出加载态浮窗后异步推理推送结果。
#[tauri::command]
pub async fn ocr_recognize_region(
    app: AppHandle,
    state: State<'_, AppState>,
    request: Request<'_>,
) -> Result<(), String> {
    let png_bytes = screenshot_png(request.body())?;
    let region = screenshot_region(&request)?;
    {
        let mut guard = state.pending_captures.lock().await;
        guard.clear();
    }
    close_all_selector_windows(&app);

    let root = resolve_models_root();
    if !is_ocr_installed(&root) {
        let msg = "尚未安装「PP-OCRv4」模型（15 MB），请先在「模型管理」页下载";
        let _ = ensure_settings_window(&app);
        show_toast_popup(&app, "err", msg, 3200);
        return Err(msg.into());
    }

    let loading_payload = OcrResultPayload {
        status: "loading".into(),
        source_text: String::new(),
        translated_text: String::new(),
        is_chinese_only: false,
        engine_label: "PP-OCRv4".into(),
        elapsed_ms: 0,
        error: None,
    };
    {
        let mut res_guard = state.ocr_result.lock().await;
        *res_guard = Some(loading_payload.clone());
    }

    let app_main = app.clone();
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
    app.run_on_main_thread(move || {
        let r = open_ocr_result_window(&app_main, region.x, region.y, region.w, region.h);
        let _ = tx.send(r);
    })
    .map_err(|e| format!("调度打开 OCR 浮窗失败: {e}"))?;
    rx.await
        .map_err(|_| "打开 OCR 浮窗中断".to_string())??;
    let _ = app.emit("ocr:result", &loading_payload);

    let app_bg = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app_bg.state::<AppState>();
        let t0 = std::time::Instant::now();

        let final_payload = match get_or_load_ocr(&state).await {
            Err(err) => OcrResultPayload {
                status: "error".into(),
                source_text: String::new(),
                translated_text: String::new(),
                is_chinese_only: false,
                engine_label: "PP-OCRv4".into(),
                elapsed_ms: t0.elapsed().as_millis() as u64,
                error: Some(err),
            },
            Ok(ocr_engine) => {
                let rec = tokio::task::spawn_blocking(move || ocr_engine.recognize_png(&png_bytes))
                    .await
                    .map_err(|e| format!("OCR 推理线程异常: {e}"))
                    .and_then(|r| r);

                match rec {
                    Err(err) => OcrResultPayload {
                        status: "error".into(),
                        source_text: String::new(),
                        translated_text: String::new(),
                        is_chinese_only: false,
                        engine_label: "PP-OCRv4".into(),
                        elapsed_ms: t0.elapsed().as_millis() as u64,
                        error: Some(err),
                    },
                    Ok(r) if r.text.trim().is_empty() => OcrResultPayload {
                        status: "done".into(),
                        source_text: String::new(),
                        translated_text: String::new(),
                        is_chinese_only: true,
                        engine_label: "PP-OCRv4".into(),
                        elapsed_ms: t0.elapsed().as_millis() as u64,
                        error: Some("选区内未检测到可识别的文字".into()),
                    },
                    Ok(r) => {
                        let source_text = r.text.trim().to_string();
                        let chinese_only = is_primarily_chinese(&source_text);
                        let (translated_text, label, trans_err) = if chinese_only {
                            (String::new(), "PP-OCRv4".to_string(), None)
                        } else {
                            let settings_snap = state.settings.lock().await.clone();
                            let root = resolve_models_root();
                            match UnifiedTranslator::start(
                                settings_snap.translator_engine,
                                &settings_snap.custom_api,
                                &root,
                            )
                            .await
                            {
                                Ok(translator) => {
                                    let engine_tag = format!("PP-OCRv4 · {}", translator.label());
                                    let res = translator.translate(&source_text).await;
                                    translator.shutdown();
                                    match res {
                                        Ok(zh) => (zh, engine_tag, None),
                                        Err(e) => (
                                            String::new(),
                                            "PP-OCRv4".to_string(),
                                            Some(format!("翻译失败：{e}")),
                                        ),
                                    }
                                }
                                Err(e) => (String::new(), "PP-OCRv4".to_string(), Some(e)),
                            }
                        };

                        OcrResultPayload {
                            status: "done".into(),
                            source_text,
                            translated_text,
                            is_chinese_only: chinese_only,
                            engine_label: label,
                            elapsed_ms: t0.elapsed().as_millis() as u64,
                            error: trans_err,
                        }
                    }
                }
            }
        };

        {
            let mut res_guard = state.ocr_result.lock().await;
            *res_guard = Some(final_payload.clone());
        }
        let _ = app_bg.emit("ocr:result", &final_payload);
    });

    Ok(())
}

#[tauri::command]
pub async fn get_ocr_result(state: State<'_, AppState>) -> Result<Option<OcrResultPayload>, String> {
    Ok(state.ocr_result.lock().await.clone())
}

#[tauri::command]
pub async fn copy_ocr_text(text: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || copy_text_to_clipboard(&text))
        .await
        .map_err(|e| format!("复制文本线程异常: {e}"))?
}

#[tauri::command]
pub async fn close_ocr_result(app: AppHandle) -> Result<(), String> {
    close_ocr_result_window(&app);
    Ok(())
}

/// 关闭当前 OCR 结果浮窗并立即重新唤起截屏选区（修复“重选”按钮命令未注册与自毁竞态）。
#[tauri::command]
pub async fn start_ocr_selector(
    app: AppHandle,
    hide_settings: Option<bool>,
) -> Result<(), String> {
    close_ocr_result_window(&app);
    crate::modules::screenshot::commands::start_screenshot_internal(
        &app,
        hide_settings.unwrap_or(false),
    )
    .await
}

/// 启动选区硬字幕实时追踪翻译：直接复用悬浮字幕窗口（平滑聊天滚动 + 点击穿透 + 历史记录）。
#[tauri::command]
pub async fn start_ocr_tracking(
    app: AppHandle,
    state: State<'_, AppState>,
    phys_x: i32,
    phys_y: i32,
    phys_w: u32,
    phys_h: u32,
) -> Result<SubtitleStatusEvent, String> {
    {
        let mut guard = state.pending_captures.lock().await;
        guard.clear();
    }
    close_all_selector_windows(&app);
    close_ocr_result_window(&app);

    let settings = state.settings.lock().await.clone();
    let root = resolve_models_root();
    if !is_ocr_installed(&root) {
        let msg = "尚未安装「PP-OCRv4 离线识字」模型（15 MB），请先在「模型管理」页一键下载";
        let _ = ensure_settings_window(&app);
        show_toast_popup(&app, "err", msg, 3200);
        return Err(msg.into());
    }
    if settings.translator_engine == LocalTranslatorKind::Qwen25Local && !is_qwen_installed(&root) {
        let msg = "尚未安装「Qwen2.5-1.5B」本地翻译模型，请先下载或切换为「极速在线翻译」";
        let _ = ensure_settings_window(&app);
        show_toast_popup(&app, "err", msg, 3200);
        return Err(msg.into());
    }
    if settings.translator_engine == LocalTranslatorKind::CustomApi
        && (settings.custom_api.api_base.trim().is_empty()
            || settings.custom_api.model.trim().is_empty()
            || settings.custom_api.api_key.trim().is_empty())
    {
        let msg = "尚未完整填写「自定义 AI 翻译」接口信息（地址 / 模型 / API Key），请先在设置页填写或切换为「在线翻译」";
        let _ = ensure_settings_window(&app);
        show_toast_popup(&app, "err", msg, 3200);
        return Err(msg.into());
    }

    let my_epoch = state.subtitle_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;

    // 停掉旧的音频字幕或旧的 OCR 追踪任务，确保悬浮字幕窗单一数据源
    {
        let mut guard = state.pipeline.lock().await;
        if let Some(old) = guard.take() {
            old.stop();
        }
    }
    {
        let mut guard = state.ocr_tracker.lock().await;
        if let Some(old) = guard.take() {
            old.stop();
        }
    }

    let ocr_engine = get_or_load_ocr(&state).await?;

    ensure_overlay_window(&app, &settings.overlay)?;

    let tracker = match start_ocr_tracker(
        OcrTrackRegion {
            phys_x,
            phys_y,
            phys_w: phys_w.max(16),
            phys_h: phys_h.max(16),
        },
        ocr_engine,
        settings.translator_engine,
        settings.custom_api.clone(),
        state.history.clone(),
        Arc::new(OcrOverlaySink { app: app.clone() }),
    )
    .await
    {
        Ok(h) => h,
        Err(e) => {
            if state.subtitle_epoch.load(std::sync::atomic::Ordering::SeqCst) == my_epoch {
                close_overlay_window(&app);
            }
            return Err(e);
        }
    };

    if state.subtitle_epoch.load(std::sync::atomic::Ordering::SeqCst) != my_epoch {
        tracker.stop();
        close_overlay_window(&app);
        let cancelled = SubtitleStatusEvent {
            running: false,
            click_through: settings.overlay.click_through,
            active_engine_label: String::new(),
            error: None,
        };
        let _ = app.emit("subtitle:status", &cancelled);
        return Ok(cancelled);
    }

    {
        let mut guard = state.ocr_tracker.lock().await;
        *guard = Some(tracker);
    }

    let trans_label = match settings.translator_engine {
        LocalTranslatorKind::OnlineFree => "极速在线翻译",
        LocalTranslatorKind::CustomApi => "AI 在线翻译",
        LocalTranslatorKind::Qwen25Local => "Qwen2.5",
    };
    let status = SubtitleStatusEvent {
        running: true,
        click_through: settings.overlay.click_through,
        active_engine_label: format!("硬字幕 OCR · {trans_label}"),
        error: None,
    };
    let _ = app.emit("subtitle:status", &status);
    Ok(status)
}
