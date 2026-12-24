use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use tauri::{AppHandle, Emitter, Manager, State};

use crate::core::local::manager::{dict_ecdict_db_path, is_ecdict_installed, resolve_models_root};
use crate::core::window::{close_dict_window, create_dict_window, present_dict_window, DICT_LABEL};
use crate::AppState;

use super::ecdict::EcdictEngine;
use super::online_dict::{
    clean_word_query, explain_word_with_custom_ai, is_word_like_query, translate_sentence_fallback,
    OnlineDictClient,
};
use super::selection::{capture_selection, SelectionCapture};
use super::types::{DictLookupResult, DictSuggestion};

const RECENT_HISTORY_CAP: usize = 30;

async fn get_or_load_ecdict(state: &AppState) -> Option<Arc<EcdictEngine>> {
    let root = resolve_models_root();
    if !is_ecdict_installed(&root) {
        let mut guard = state.dict_ecdict.lock().await;
        *guard = None;
        return None;
    }
    {
        let guard = state.dict_ecdict.lock().await;
        if let Some(eng) = guard.as_ref() {
            return Some(eng.clone());
        }
    }
    let db_path = dict_ecdict_db_path(&root);
    let opened = tokio::task::spawn_blocking(move || EcdictEngine::open(&db_path))
        .await
        .ok()?
        .ok()?;
    let arc = Arc::new(opened);
    let mut guard = state.dict_ecdict.lock().await;
    *guard = Some(arc.clone());
    Some(arc)
}

async fn get_or_init_online_dict(state: &AppState) -> Result<Arc<OnlineDictClient>, String> {
    {
        let guard = state.dict_online.lock().await;
        if let Some(cli) = guard.as_ref() {
            return Ok(cli.clone());
        }
    }
    let cli = OnlineDictClient::new()?;
    let mut guard = state.dict_online.lock().await;
    *guard = Some(cli.clone());
    Ok(cli)
}

async fn push_recent_history(state: &AppState, query: &str) {
    let q = query.trim();
    if q.is_empty() {
        return;
    }
    let mut hist = state.dict_history.lock().await;
    hist.retain(|x| !x.eq_ignore_ascii_case(q));
    hist.insert(0, q.to_string());
    if hist.len() > RECENT_HISTORY_CAP {
        hist.truncate(RECENT_HISTORY_CAP);
    }
}

async fn current_dict_theme(app: &AppHandle) -> &'static str {
    match app.state::<AppState>().settings.lock().await.theme {
        crate::core::settings::ThemeMode::Light => "light",
        crate::core::settings::ThemeMode::Dark => "dark",
    }
}

/// 把待查词条写入共享状态并广播，前端挂载后主动拉取即可显示。
async fn set_dict_pending_state(app: &AppHandle, initial_query: Option<String>) -> Option<String> {
    let state = app.state::<AppState>();
    let cleaned = initial_query
        .map(|s| clean_word_query(&s))
        .filter(|s| !s.is_empty());

    if let Some(ref q) = cleaned {
        let mode = if is_word_like_query(q) {
            "word"
        } else {
            "sentence"
        };
        let loading = DictLookupResult::loading(q, mode);
        *state.dict_result.lock().await = loading.clone();
        let _ = app.emit("dict:result", &loading);
    } else {
        let idle = DictLookupResult::idle();
        *state.dict_result.lock().await = idle.clone();
        let _ = app.emit("dict:result", &idle);
    }

    cleaned
}

/// 窗口显示后再触发查询（有词条走查询，没有则聚焦输入框）。
async fn arm_dict_query(app: &AppHandle, cleaned: Option<String>) {
    if let Some(q) = cleaned {
        let app_bg = app.clone();
        tauri::async_runtime::spawn(async move {
            let _ = execute_lookup(&app_bg, q).await;
        });
    } else {
        let _ = app.emit("dict:focus-input", ());
    }
}

fn run_on_main_thread<T: Send + 'static>(
    app: &AppHandle,
    task: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        let _ = tx.send(task());
    })
    .map_err(|e| format!("调度词典浮窗任务失败: {e}"))?;
    rx.recv()
        .map_err(|_| "词典浮窗任务中断".to_string())
}

struct AtomicBusyGuard<'a>(&'a AtomicBool);

impl Drop for AtomicBusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 供全局热键（默认 Alt+3）触发：无钩子读取当前选中文本并在光标旁弹出词典浮窗。
///
/// 串行顺序：先在目标窗口保持原焦点的前提下完成划词取词，再创建/复定位词典浮窗，
/// 避免首次建窗（WebView2 初始化）与划词并行时短暂扰动焦点或 UIA 状态；
/// 同时通过 `dict_hotkey_busy` + 极短重复触发防抖避免按住热键触发重入覆盖刚查到的词条。
pub async fn open_dict_hotkey_internal(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    if state.dict_hotkey_busy.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let _busy_guard = AtomicBusyGuard(&state.dict_hotkey_busy);

    // 防止按住快捷键稍久时系统自动连发在词典刚聚焦后立刻重入、把刚查到的词清空
    let dict_focused = app
        .get_webview_window(DICT_LABEL)
        .and_then(|w| w.is_focused().ok())
        .unwrap_or(false);
    let last_ms = state.dict_last_hotkey_ms.load(Ordering::SeqCst);
    if dict_focused && now_epoch_ms().saturating_sub(last_ms) < 300 {
        return Ok(());
    }

    let started = Instant::now();
    let capture_started = Instant::now();
    let captured = tauri::async_runtime::spawn_blocking(capture_selection)
        .await
        .map_err(|e| format!("划词任务中断: {e}"))?;
    let capture_ms = capture_started.elapsed().as_millis();

    let theme = current_dict_theme(app).await;
    let app_main = app.clone();
    let build_started = Instant::now();
    let created = tauri::async_runtime::spawn_blocking(move || {
        let inner = app_main.clone();
        run_on_main_thread(&app_main, move || {
            create_dict_window(&inner, true, theme)
        })
    })
    .await
    .map_err(|e| format!("词典建窗任务中断: {e}"))??;
    let build_ms = build_started.elapsed().as_millis();
    let win = created?;

    let selected = match captured {
        SelectionCapture::Text(text) => Some(text),
        SelectionCapture::Empty => {
            tracing::info!("词典：未取到选中文本，将打开空白词典窗口");
            None
        }
    };

    let cleaned = set_dict_pending_state(app, selected).await;

    let win_show = win.clone();
    app.run_on_main_thread(move || present_dict_window(&win_show))
        .map_err(|e| format!("显示词典浮窗失败: {e}"))?;
    state
        .dict_last_hotkey_ms
        .store(now_epoch_ms(), Ordering::SeqCst);
    tracing::info!(
        "词典浮窗就绪：{}ms（划词 {}ms / 建窗 {}ms）",
        started.elapsed().as_millis(),
        capture_ms,
        build_ms,
    );

    arm_dict_query(app, cleaned).await;
    Ok(())
}

pub async fn open_dict_with_query_internal(
    app: &AppHandle,
    initial_query: Option<String>,
    near_cursor: bool,
) -> Result<(), String> {
    let theme = current_dict_theme(app).await;
    let cleaned = set_dict_pending_state(app, initial_query).await;

    let app_main = app.clone();
    let created = tauri::async_runtime::spawn_blocking(move || {
        let inner = app_main.clone();
        run_on_main_thread(&app_main, move || {
            create_dict_window(&inner, near_cursor, theme)
        })
    })
    .await
    .map_err(|e| format!("词典建窗任务中断: {e}"))??;
    let win = created?;
    let win_show = win.clone();
    app.run_on_main_thread(move || present_dict_window(&win_show))
        .map_err(|e| format!("显示词典浮窗失败: {e}"))?;

    arm_dict_query(app, cleaned).await;
    Ok(())
}

async fn execute_lookup(app: &AppHandle, raw_query: String) -> Result<DictLookupResult, String> {
    let state = app.state::<AppState>();
    let query = clean_word_query(&raw_query);
    if query.is_empty() {
        let idle = DictLookupResult::idle();
        *state.dict_result.lock().await = idle.clone();
        let _ = app.emit("dict:result", &idle);
        return Ok(idle);
    }

    let my_epoch = state.dict_epoch.fetch_add(1, Ordering::SeqCst) + 1;
    let t0 = Instant::now();
    let word_like = is_word_like_query(&query);
    let mode = if word_like { "word" } else { "sentence" };

    let loading = DictLookupResult::loading(&query, mode);
    *state.dict_result.lock().await = loading.clone();
    let _ = app.emit("dict:result", &loading);

    // 1. 单词/短语模式：优先本地 ECDICT 毫秒级出词，随后异步补充在线例句与发音
    if word_like {
        let local_hit = if let Some(ecdict) = get_or_load_ecdict(&state).await {
            let q_clone = query.clone();
            tokio::task::spawn_blocking(move || ecdict.lookup(&q_clone))
                .await
                .ok()
                .flatten()
        } else {
            None
        };

        if let Some(mut local_res) = local_hit {
            if state.dict_epoch.load(Ordering::SeqCst) != my_epoch {
                return Ok(local_res);
            }
            local_res.elapsed_ms = t0.elapsed().as_millis() as u64;
            push_recent_history(&state, &local_res.headword).await;
            *state.dict_result.lock().await = local_res.clone();
            let _ = app.emit("dict:result", &local_res);

            // 后台无感补充双语例句与更精细音标（断网或失败时静默保留离线结果）
            let app_enrich = app.clone();
            let q_enrich = local_res.headword.clone();
            let base_res = local_res.clone();
            tauri::async_runtime::spawn(async move {
                let st = app_enrich.state::<AppState>();
                let Ok(online) = get_or_init_online_dict(&st).await else {
                    return;
                };
                if let Ok(online_res) = online.lookup_word(&q_enrich).await {
                    if st.dict_epoch.load(Ordering::SeqCst) != my_epoch {
                        return;
                    }
                    let mut merged = base_res;
                    if !online_res.examples.is_empty() {
                        merged.examples = online_res.examples;
                        merged.source_label = "ECDICT 离线 + 在线例句".into();
                    }
                    if !online_res.phonetic_uk.is_empty() {
                        merged.phonetic_uk = online_res.phonetic_uk;
                    }
                    if !online_res.phonetic_us.is_empty() {
                        merged.phonetic_us = online_res.phonetic_us;
                    }
                    if !online_res.audio_uk_url.is_empty() {
                        merged.audio_uk_url = online_res.audio_uk_url;
                    }
                    if !online_res.audio_us_url.is_empty() {
                        merged.audio_us_url = online_res.audio_us_url;
                    }
                    *st.dict_result.lock().await = merged.clone();
                    let _ = app_enrich.emit("dict:result", &merged);
                }
            });

            return Ok(local_res);
        }

        // 未装离线词库或离线库未命中（如中文查英文、新词）：走在线词典
        if let Ok(online) = get_or_init_online_dict(&state).await {
            if let Ok(mut online_res) = online.lookup_word(&query).await {
                if state.dict_epoch.load(Ordering::SeqCst) != my_epoch {
                    return Ok(online_res);
                }
                online_res.elapsed_ms = t0.elapsed().as_millis() as u64;
                push_recent_history(&state, &online_res.headword).await;
                *state.dict_result.lock().await = online_res.clone();
                let _ = app.emit("dict:result", &online_res);
                return Ok(online_res);
            }
        }
    }

    // 2. 长句模式或词典未命中时：自动回落到现有翻译引擎（遵循当前运行模式）
    let settings = state.settings.lock().await.clone();
    let root = resolve_models_root();
    let trans_res = translate_sentence_fallback(
        &query,
        settings.translator_engine,
        &settings.custom_api,
        &root,
    )
    .await;

    if state.dict_epoch.load(Ordering::SeqCst) != my_epoch {
        return Ok(DictLookupResult::idle());
    }

    let final_res = match trans_res {
        Ok((translated, label)) => {
            push_recent_history(&state, &query).await;
            DictLookupResult {
                query: query.clone(),
                mode: "sentence".into(),
                status: "done".into(),
                headword: query,
                phonetic_uk: String::new(),
                phonetic_us: String::new(),
                audio_uk_url: String::new(),
                audio_us_url: String::new(),
                exam_tags: Vec::new(),
                meanings: Vec::new(),
                forms: Vec::new(),
                examples: Vec::new(),
                sentence_translation: translated,
                source_label: label,
                elapsed_ms: t0.elapsed().as_millis() as u64,
                error: None,
            }
        }
        Err(err) => DictLookupResult {
            query: query.clone(),
            mode: mode.into(),
            status: "error".into(),
            headword: query,
            phonetic_uk: String::new(),
            phonetic_us: String::new(),
            audio_uk_url: String::new(),
            audio_us_url: String::new(),
            exam_tags: Vec::new(),
            meanings: Vec::new(),
            forms: Vec::new(),
            examples: Vec::new(),
            sentence_translation: String::new(),
            source_label: String::new(),
            elapsed_ms: t0.elapsed().as_millis() as u64,
            error: Some(err),
        },
    };

    *state.dict_result.lock().await = final_res.clone();
    let _ = app.emit("dict:result", &final_res);
    Ok(final_res)
}

#[tauri::command]
pub async fn open_dict_window_cmd(
    app: AppHandle,
    initial_query: Option<String>,
) -> Result<(), String> {
    open_dict_with_query_internal(&app, initial_query, false).await
}

#[tauri::command]
pub async fn dict_lookup(app: AppHandle, query: String) -> Result<DictLookupResult, String> {
    execute_lookup(&app, query).await
}

#[tauri::command]
pub async fn dict_suggest(
    state: State<'_, AppState>,
    prefix: String,
) -> Result<Vec<DictSuggestion>, String> {
    let Some(ecdict) = get_or_load_ecdict(&state).await else {
        return Ok(Vec::new());
    };
    let list = tokio::task::spawn_blocking(move || ecdict.suggest(&prefix, 6))
        .await
        .unwrap_or_default();
    Ok(list)
}

#[tauri::command]
pub async fn dict_ai_explain(
    state: State<'_, AppState>,
    word: String,
) -> Result<String, String> {
    let settings = state.settings.lock().await.clone();
    explain_word_with_custom_ai(word.trim(), &settings.custom_api).await
}

#[tauri::command]
pub async fn get_latest_dict_result(
    state: State<'_, AppState>,
) -> Result<DictLookupResult, String> {
    Ok(state.dict_result.lock().await.clone())
}

#[tauri::command]
pub async fn get_dict_history(state: State<'_, AppState>) -> Result<Vec<String>, String> {
    Ok(state.dict_history.lock().await.clone())
}

#[tauri::command]
pub async fn set_dict_pinned(state: State<'_, AppState>, pinned: bool) -> Result<(), String> {
    state.dict_pinned.store(pinned, Ordering::SeqCst);
    Ok(())
}

#[tauri::command]
pub async fn get_dict_pinned(state: State<'_, AppState>) -> Result<bool, String> {
    Ok(state.dict_pinned.load(Ordering::SeqCst))
}

#[tauri::command]
pub async fn close_dict_window_cmd(app: AppHandle) -> Result<(), String> {
    let app_main = app.clone();
    let _ = app.run_on_main_thread(move || {
        close_dict_window(&app_main);
    });
    Ok(())
}
