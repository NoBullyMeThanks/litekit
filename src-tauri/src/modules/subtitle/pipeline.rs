use std::collections::VecDeque;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use futures_util::stream::{FuturesUnordered, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, Mutex, Notify};
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use crate::core::audio::loopback::spawn_loopback_capture;
use crate::core::local::manager::resolve_models_root;
use crate::core::local::online_translator::UnifiedTranslator;
use crate::core::local::qwen_llama::{contains_cjk, is_untranslated_foreign_text};
use crate::core::local::sherpa::{SenseVoiceRecognizer, SherpaRuntime, SileroVad};
use crate::core::local::text_clean::{is_kana_or_hangul, is_primarily_chinese};
use crate::core::local::whisper_server::WhisperServerRecognizer;
use crate::core::settings::{CustomApiConfig, LocalAsrKind, LocalTranslatorKind, VadSensitivity};

/// 推送给前端悬浮窗与历史面板的字幕条目。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubtitleLine {
    pub segment_id: u64,
    pub source_text: String,
    pub translated_text: String,
    pub is_translating: bool,
    pub timestamp_ms: i64,
    pub latency_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubtitleStatusEvent {
    pub running: bool,
    pub click_through: bool,
    pub active_engine_label: String,
    pub error: Option<String>,
}

pub trait SubtitleEventSink: Send + Sync + 'static {
    fn on_subtitle(&self, line: SubtitleLine);
    fn on_audio_level(&self, rms: f32);
    fn on_error(&self, message: String);
}

enum AsrBackend {
    SenseVoice(Arc<SenseVoiceRecognizer>),
    WhisperTurbo(Arc<WhisperServerRecognizer>),
}

impl AsrBackend {
    async fn transcribe_f32(&self, samples: &[f32]) -> Result<String, String> {
        match self {
            Self::SenseVoice(sv) => sv.transcribe_f32(samples).await,
            Self::WhisperTurbo(ws) => ws.transcribe_f32(samples).await,
        }
    }

    fn shutdown(&self) {
        if let Self::WhisperTurbo(ws) = self {
            ws.shutdown();
        }
    }
}

pub struct SubtitlePipelineHandle {
    cancel: CancellationToken,
    asr: Arc<AsrBackend>,
    translator: Arc<UnifiedTranslator>,
}

impl SubtitlePipelineHandle {
    pub fn stop(&self) {
        self.cancel.cancel();
        self.asr.shutdown();
        self.translator.shutdown();
    }
}

impl Drop for SubtitlePipelineHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.asr.shutdown();
        self.translator.shutdown();
    }
}

pub struct LocalPipelineConfig {
    pub asr_kind: LocalAsrKind,
    pub translator_kind: LocalTranslatorKind,
    pub custom_api: CustomApiConfig,
    pub audio_device_id: Option<String>,
    pub source_lang: String,
    pub vad_sensitivity: VadSensitivity,
}

struct PreviewAudioJob {
    burst_id: u64,
    samples: Vec<f32>,
}

struct AudioBurstJob {
    burst_id: u64,
    samples: Vec<f32>,
    captured_at: Instant,
}

struct PreviewTextJob {
    line_id: u64,
    source_text: String,
    started_at: Instant,
}

struct FinalTextJob {
    line_id: u64,
    source_text: String,
    captured_at: Instant,
}

const MAX_PENDING_SUBTITLE_TRANSLATIONS: usize = 4;

/// 启动低延迟动态自适应实时字幕流水线：
/// WASAPI Loopback -> Silero VAD (人声爆发探测) -> Stage 1 (SenseVoice 纯 CPU / Whisper + 动态端点) -> Stage 2 (零等待原文上屏 + 极速在线/本地翻译)
pub async fn start_local_pipeline(
    cfg: LocalPipelineConfig,
    history: Arc<Mutex<Vec<SubtitleLine>>>,
    sink: Arc<dyn SubtitleEventSink>,
) -> Result<SubtitlePipelineHandle, String> {
    let models_root = resolve_models_root();
    let vad_sensitivity = cfg.vad_sensitivity;
    let lang_for_asr = cfg.source_lang.clone();
    let asr_kind = cfg.asr_kind;
    let translator_kind = cfg.translator_kind;
    let custom_api = cfg.custom_api.clone();

    // 1. 并发初始化语音识别（SenseVoice 复用进程内 SherpaRuntime，零子进程零独显唤醒）与翻译引擎
    let root_speech = models_root.clone();
    let speech_fut = async move {
        match asr_kind {
            LocalAsrKind::SenseVoice => {
                let (vad, sv) = tokio::task::spawn_blocking(move || -> Result<_, String> {
                    let rt = SherpaRuntime::load(&root_speech)?;
                    let vad = SileroVad::new(rt.clone(), &root_speech, vad_sensitivity)?;
                    let sv = SenseVoiceRecognizer::new(rt, &root_speech, &lang_for_asr)?;
                    Ok((vad, Arc::new(sv)))
                })
                .await
                .map_err(|e| format!("初始化 SenseVoice 线程异常: {e}"))??;
                Ok::<_, String>((vad, Arc::new(AsrBackend::SenseVoice(sv))))
            }
            LocalAsrKind::WhisperTurbo => {
                let root_vad = root_speech.clone();
                let vad_task = async move {
                    tokio::task::spawn_blocking(move || -> Result<_, String> {
                        let rt = SherpaRuntime::load(&root_vad)?;
                        SileroVad::new(rt, &root_vad, vad_sensitivity)
                    })
                    .await
                    .map_err(|e| format!("初始化 Silero VAD 线程异常: {e}"))?
                };
                let ws_task = WhisperServerRecognizer::start(&root_speech, &lang_for_asr);
                let (vad, ws) = tokio::try_join!(vad_task, ws_task)?;
                Ok((vad, Arc::new(AsrBackend::WhisperTurbo(Arc::new(ws)))))
            }
        }
    };

    let root_trans = models_root.clone();
    let trans_fut =
        async move { UnifiedTranslator::start(translator_kind, &custom_api, &root_trans).await };

    let ((vad, asr), translator) = tokio::try_join!(speech_fut, trans_fut)?;

    let cancel = CancellationToken::new();
    let speech_active = Arc::new(AtomicBool::new(false));
    let (pcm_tx, mut pcm_rx) = mpsc::channel::<Vec<i16>>(128);

    // Stage 1 通道：人声微段高优队列 + 说话中实时草稿单槽覆盖缓冲
    let (burst_audio_tx, mut burst_audio_rx) = mpsc::channel::<AudioBurstJob>(16);
    let preview_audio_slot: Arc<StdMutex<Option<PreviewAudioJob>>> = Arc::new(StdMutex::new(None));
    let preview_audio_notify = Arc::new(Notify::new());

    // Stage 2 通道：完整句定稿高优队列 + 当前活跃句草稿单槽
    let (final_text_tx, final_text_rx) = mpsc::channel::<FinalTextJob>(24);
    let preview_text_slot: Arc<StdMutex<Option<PreviewTextJob>>> = Arc::new(StdMutex::new(None));
    let preview_text_notify = Arc::new(Notify::new());

    // 2. 启动 Windows WASAPI Loopback 系统内录
    let _capture_thread =
        spawn_loopback_capture(cfg.audio_device_id.clone(), pcm_tx, cancel.clone())?;

    // 3. 神经网络 Silero VAD + 自适应软 AGC + 静音心跳 + 重背景音兜底调度任务
    let vad_cancel = cancel.clone();
    let vad_sink = sink.clone();
    let vad_speech_active = speech_active.clone();
    let vad_preview_slot = preview_audio_slot.clone();
    let vad_preview_notify = preview_audio_notify.clone();
    let allow_bgm_fallback = vad_sensitivity != VadSensitivity::NoiseResistant;
    tokio::spawn(async move {
        const PRE_ROLL_MAX: usize = 4_000; // 250ms 句首预缓冲，绝不吞掉 "I / We / He" 等首词
        const SPEECH_HANGOVER_SAMPLES: usize = 4_800; // 300ms 短暂音节低谷容错
        const HARD_MAX_BURST_SAMPLES: usize = 16_000 * 8; // 8.0 秒连续无停顿独白上限
        const BGM_FALLBACK_SAMPLES: usize = 16_000 * 2 + 6_400; // 2.4 秒强背景音人声兜底窗口

        let mut vad = vad;
        let mut agc = AdaptiveSpeechAgc::new();
        let mut current_burst_id: u64 = 1;
        let mut pre_roll: VecDeque<f32> = VecDeque::with_capacity(PRE_ROLL_MAX + 512);
        let mut live_speech_buf: Vec<f32> = Vec::with_capacity(16_000 * 6);
        let mut bgm_fallback_buf: Vec<f32> = Vec::with_capacity(BGM_FALLBACK_SAMPLES + 512);
        let mut hangover_samples: usize = 0;
        let mut last_preview_samples: usize = 0;
        let mut last_audio_at = Instant::now();
        let mut last_vad_speech_at = Instant::now() - Duration::from_secs(5);
        let mut last_meter_emit = Instant::now();
        let mut last_emitted_level: f32 = -1.0;
        let silence_32ms = vec![0.0f32; SileroVad::WINDOW_SAMPLES];
        let mut silence_tick = tokio::time::interval(Duration::from_millis(32));
        silence_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        let clear_stale_preview = |slot: &Arc<StdMutex<Option<PreviewAudioJob>>>, finalized_id: u64| {
            if let Ok(mut guard) = slot.lock() {
                if guard.as_ref().is_some_and(|p| p.burst_id <= finalized_id) {
                    *guard = None;
                }
            }
        };

        let select_best_segment =
            |seg: Vec<f32>, live_buf: &mut Vec<f32>, single_seg: bool| -> Vec<f32> {
                if single_seg
                    && live_buf.len() >= seg.len()
                    && live_buf.len() <= seg.len() + 14_400
                {
                    std::mem::take(live_buf)
                } else {
                    live_buf.clear();
                    seg
                }
            };

        let mut samples_f32: Vec<f32> = Vec::with_capacity(2048);

        loop {
            tokio::select! {
                _ = vad_cancel.cancelled() => {
                    vad_speech_active.store(false, Ordering::Release);
                    for seg in vad.flush() {
                        clear_stale_preview(&vad_preview_slot, current_burst_id);
                        let _ = burst_audio_tx.try_send(AudioBurstJob {
                            burst_id: current_burst_id,
                            samples: seg,
                            captured_at: Instant::now(),
                        });
                        current_burst_id += 1;
                    }
                    break;
                }
                _ = silence_tick.tick() => {
                    if last_audio_at.elapsed() >= Duration::from_millis(45) {
                        if last_meter_emit.elapsed() >= Duration::from_millis(180)
                            && last_emitted_level > 0.001
                        {
                            vad_sink.on_audio_level(0.0);
                            last_emitted_level = 0.0;
                            last_meter_emit = Instant::now();
                        }
                        if vad.is_speech_detected() || !live_speech_buf.is_empty() {
                            let finished = vad.push_f32(&silence_32ms);
                            let single = finished.len() == 1;
                            for seg in finished {
                                let chosen = select_best_segment(seg, &mut live_speech_buf, single);
                                bgm_fallback_buf.clear();
                                hangover_samples = 0;
                                last_preview_samples = 0;
                                last_vad_speech_at = Instant::now();
                                let id = current_burst_id;
                                current_burst_id += 1;
                                clear_stale_preview(&vad_preview_slot, id);
                                if burst_audio_tx
                                    .send(AudioBurstJob {
                                        burst_id: id,
                                        samples: chosen,
                                        captured_at: Instant::now(),
                                    })
                                    .await
                                    .is_err()
                                {
                                    return;
                                }
                            }
                            if !vad.is_speech_detected() {
                                vad_speech_active.store(false, Ordering::Release);
                                live_speech_buf.clear();
                                hangover_samples = 0;
                                last_preview_samples = 0;
                            }
                        } else {
                            vad_speech_active.store(false, Ordering::Release);
                            if !bgm_fallback_buf.is_empty() {
                                bgm_fallback_buf.clear();
                            }
                        }
                    }
                }
                maybe_pcm = pcm_rx.recv() => {
                    let Some(pcm) = maybe_pcm else { break };
                    last_audio_at = Instant::now();

                    samples_f32.clear();
                    samples_f32.extend(pcm.iter().map(|&s| s as f32 * (1.0 / 32768.0)));
                    let raw_rms = compute_rms_f32(&samples_f32);
                    agc.process_in_place(&mut samples_f32, raw_rms);
                    let norm_rms = compute_rms_f32(&samples_f32);

                    let display_level = norm_rms.max(raw_rms);
                    if last_meter_emit.elapsed() >= Duration::from_millis(180)
                        && (display_level - last_emitted_level).abs() >= 0.015
                    {
                        vad_sink.on_audio_level(display_level);
                        last_emitted_level = display_level;
                        last_meter_emit = Instant::now();
                    }

                    let finished_segments = vad.push_f32(&samples_f32);
                    if !finished_segments.is_empty() {
                        vad_speech_active.store(vad.is_speech_detected(), Ordering::Release);
                        let single = finished_segments.len() == 1;
                        for seg in finished_segments {
                            let chosen = select_best_segment(seg, &mut live_speech_buf, single);
                            bgm_fallback_buf.clear();
                            hangover_samples = 0;
                            last_preview_samples = 0;
                            last_vad_speech_at = Instant::now();
                            let id = current_burst_id;
                            current_burst_id += 1;
                            clear_stale_preview(&vad_preview_slot, id);
                            if burst_audio_tx
                                .send(AudioBurstJob {
                                    burst_id: id,
                                    samples: chosen,
                                    captured_at: Instant::now(),
                                })
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                    } else if vad.is_speech_detected() {
                        vad_speech_active.store(true, Ordering::Release);
                        last_vad_speech_at = Instant::now();
                        bgm_fallback_buf.clear();
                        hangover_samples = 0;
                        if live_speech_buf.is_empty() && !pre_roll.is_empty() {
                            live_speech_buf.extend(pre_roll.iter().copied());
                        }
                        live_speech_buf.extend_from_slice(&samples_f32);

                        if live_speech_buf.len() >= HARD_MAX_BURST_SAMPLES {
                            let _ = vad.flush();
                            vad.reset();
                            let seg_samples = std::mem::take(&mut live_speech_buf);
                            last_preview_samples = 0;
                            let id = current_burst_id;
                            current_burst_id += 1;
                            clear_stale_preview(&vad_preview_slot, id);
                            if burst_audio_tx
                                .send(AudioBurstJob {
                                    burst_id: id,
                                    samples: seg_samples,
                                    captured_at: Instant::now(),
                                })
                                .await
                                .is_err()
                            {
                                return;
                            }
                            continue;
                        }

                        // 智能预览节流（1.45s 起步 / 1.40s 步进）：短句一次到位、长句仅刷新原文不触发中途翻译
                        let (min_start, step) = ((16_000 * 145) / 100, (16_000 * 140) / 100);
                        if live_speech_buf.len() >= min_start
                            && live_speech_buf.len().saturating_sub(last_preview_samples) >= step
                        {
                            last_preview_samples = live_speech_buf.len();
                            if let Ok(mut guard) = vad_preview_slot.lock() {
                                *guard = Some(PreviewAudioJob {
                                    burst_id: current_burst_id,
                                    samples: live_speech_buf.clone(),
                                });
                            }
                            vad_preview_notify.notify_one();
                        }
                    } else {
                        vad_speech_active.store(false, Ordering::Release);
                        if !live_speech_buf.is_empty() {
                            hangover_samples += samples_f32.len();
                            live_speech_buf.extend_from_slice(&samples_f32);
                            if hangover_samples >= SPEECH_HANGOVER_SAMPLES {
                                live_speech_buf.clear();
                                hangover_samples = 0;
                                last_preview_samples = 0;
                            }
                        }

                        pre_roll.extend(samples_f32.iter().copied());
                        if pre_roll.len() > PRE_ROLL_MAX {
                            let excess = pre_roll.len() - PRE_ROLL_MAX;
                            pre_roll.drain(..excess);
                        }

                        // 强 BGM 兜底仅在 VAD 连续 900ms 未捕获人声时启用，防止尾音/混响重复触发
                        if allow_bgm_fallback
                            && last_vad_speech_at.elapsed() >= Duration::from_millis(900)
                        {
                            if raw_rms >= 0.0035 {
                                bgm_fallback_buf.extend_from_slice(&samples_f32);
                                if bgm_fallback_buf.len() >= BGM_FALLBACK_SAMPLES {
                                    let seg = std::mem::take(&mut bgm_fallback_buf);
                                    let id = current_burst_id;
                                    current_burst_id += 1;
                                    clear_stale_preview(&vad_preview_slot, id);
                                    let _ = burst_audio_tx.try_send(AudioBurstJob {
                                        burst_id: id,
                                        samples: seg,
                                        captured_at: Instant::now(),
                                    });
                                }
                            } else if !bgm_fallback_buf.is_empty() {
                                if bgm_fallback_buf.len() >= 16_000 {
                                    let seg = std::mem::take(&mut bgm_fallback_buf);
                                    let id = current_burst_id;
                                    current_burst_id += 1;
                                    clear_stale_preview(&vad_preview_slot, id);
                                    let _ = burst_audio_tx.try_send(AudioBurstJob {
                                        burst_id: id,
                                        samples: seg,
                                        captured_at: Instant::now(),
                                    });
                                } else {
                                    bgm_fallback_buf.clear();
                                }
                            }
                        }
                    }
                }
            }
        }
    });

    // 4. Stage 1：音频级未说完续拼 + 动态自适应端点头（按语义完整度、句长、实时语速自动伸缩静音窗口）
    let asr_cancel = cancel.clone();
    let asr_engine = asr.clone();
    let asr_speech_active = speech_active.clone();
    let asr_preview_slot = preview_audio_slot.clone();
    let asr_preview_notify = preview_audio_notify.clone();
    let asr_trans_preview_slot = preview_text_slot.clone();
    let asr_trans_preview_notify = preview_text_notify.clone();
    tokio::spawn(async move {
        const SILENCE_BRIDGE_SAMPLES: usize = 2_400; // 150ms 音频续拼桥接静音
        const MAX_COMBINED_AUDIO_SAMPLES: usize = 16_000 * 9; // 单句续拼最大音频窗口 9s

        let mut committed_burst_id: u64 = 0;
        let mut next_line_id: u64 = 1;
        let mut active_audio: Vec<f32> = Vec::with_capacity(16_000 * 6);
        let mut active_captured_at: Option<Instant> = None;
        let mut committed_prefix_words: Vec<String> = Vec::new();
        let mut pending_text = String::new();
        let mut commit_deadline: Option<tokio::time::Instant> = None;
        let mut pace = SpeakerPaceTracker::new();

        loop {
            enum AsrWork {
                Burst(AudioBurstJob),
                Preview(PreviewAudioJob),
                CommitDue,
            }

            let work = match commit_deadline {
                Some(dl) => tokio::select! {
                    biased;
                    _ = asr_cancel.cancelled() => break,
                    res = burst_audio_rx.recv() => match res {
                        Some(job) => AsrWork::Burst(job),
                        None => break,
                    },
                    _ = tokio::time::sleep_until(dl) => AsrWork::CommitDue,
                    _ = asr_preview_notify.notified() => {
                        if let Ok(job) = burst_audio_rx.try_recv() {
                            AsrWork::Burst(job)
                        } else if let Some(p) = asr_preview_slot.lock().ok().and_then(|mut g| g.take()) {
                            AsrWork::Preview(p)
                        } else {
                            continue;
                        }
                    }
                },
                None => tokio::select! {
                    biased;
                    _ = asr_cancel.cancelled() => break,
                    res = burst_audio_rx.recv() => match res {
                        Some(job) => AsrWork::Burst(job),
                        None => break,
                    },
                    _ = asr_preview_notify.notified() => {
                        if let Ok(job) = burst_audio_rx.try_recv() {
                            AsrWork::Burst(job)
                        } else if let Some(p) = asr_preview_slot.lock().ok().and_then(|mut g| g.take()) {
                            AsrWork::Preview(p)
                        } else {
                            continue;
                        }
                    }
                },
            };

            match work {
                AsrWork::CommitDue => {
                    // 若说话人恰好已重新开口（Silero VAD 正在录音），顺延等待新音频拼入，绝不半途腰斩
                    if asr_speech_active.load(Ordering::Acquire)
                        && active_audio.len() < MAX_COMBINED_AUDIO_SAMPLES
                    {
                        commit_deadline =
                            Some(tokio::time::Instant::now() + Duration::from_millis(320));
                        continue;
                    }
                    commit_deadline = None;
                    let text_to_commit = std::mem::take(&mut pending_text);
                    let audio_sec = active_audio.len() as f32 / 16_000.0;
                    let captured_at = active_captured_at.take().unwrap_or_else(Instant::now);
                    active_audio.clear();
                    committed_prefix_words.clear();

                    if !text_to_commit.trim().is_empty() {
                        pace.record_utterance(&text_to_commit, audio_sec);
                        let line_id = next_line_id;
                        next_line_id += 1;
                        if let Ok(mut g) = asr_trans_preview_slot.lock() {
                            if g.as_ref().is_some_and(|p| p.line_id <= line_id) {
                                *g = None;
                            }
                        }
                        if final_text_tx
                            .send(FinalTextJob {
                                line_id,
                                source_text: text_to_commit,
                                captured_at,
                            })
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
                AsrWork::Preview(job) => {
                    if job.burst_id <= committed_burst_id || !burst_audio_rx.is_empty() {
                        continue;
                    }
                    // 说话进行中推迟提交定时，保证整句连贯不提前切句
                    if commit_deadline.is_some() {
                        commit_deadline =
                            Some(tokio::time::Instant::now() + Duration::from_millis(450));
                    }
                    let started_at = Instant::now();
                    let combined_audio = if active_audio.is_empty() {
                        job.samples
                    } else if active_audio.len() + SILENCE_BRIDGE_SAMPLES + job.samples.len()
                        <= MAX_COMBINED_AUDIO_SAMPLES
                    {
                        let mut buf = Vec::with_capacity(
                            active_audio.len() + SILENCE_BRIDGE_SAMPLES + job.samples.len(),
                        );
                        buf.extend_from_slice(&active_audio);
                        buf.resize(buf.len() + SILENCE_BRIDGE_SAMPLES, 0.0);
                        buf.extend_from_slice(&job.samples);
                        buf
                    } else {
                        job.samples
                    };

                    let Ok(raw_text) = asr_engine.transcribe_f32(&combined_audio).await else {
                        continue;
                    };
                    if raw_text.is_empty()
                        || job.burst_id <= committed_burst_id
                        || !burst_audio_rx.is_empty()
                    {
                        continue;
                    }
                    let fresh = strip_committed_prefix(&raw_text, &committed_prefix_words);
                    if !is_meaningful_preview(&fresh) {
                        continue;
                    }
                    if let Ok(mut guard) = asr_trans_preview_slot.lock() {
                        *guard = Some(PreviewTextJob {
                            line_id: next_line_id,
                            source_text: fresh,
                            started_at,
                        });
                    }
                    asr_trans_preview_notify.notify_one();
                }
                AsrWork::Burst(job) => {
                    let burst_id = job.burst_id;
                    let captured_at = job.captured_at;
                    committed_burst_id = committed_burst_id.max(burst_id);

                    if let Ok(mut g) = asr_preview_slot.lock() {
                        if g.as_ref().is_some_and(|p| p.burst_id <= burst_id) {
                            *g = None;
                        }
                    }

                    // 若当前音频续拼缓冲已满，先把之前未提交句安全落盘，再开新音频窗口
                    if !active_audio.is_empty()
                        && active_audio.len() + SILENCE_BRIDGE_SAMPLES + job.samples.len()
                            > MAX_COMBINED_AUDIO_SAMPLES
                    {
                        let old_text = std::mem::take(&mut pending_text);
                        let old_sec = active_audio.len() as f32 / 16_000.0;
                        let old_ts = active_captured_at.take().unwrap_or(captured_at);
                        active_audio.clear();
                        committed_prefix_words.clear();
                        commit_deadline = None;
                        if !old_text.trim().is_empty() {
                            pace.record_utterance(&old_text, old_sec);
                            let line_id = next_line_id;
                            next_line_id += 1;
                            if final_text_tx
                                .send(FinalTextJob {
                                    line_id,
                                    source_text: old_text,
                                    captured_at: old_ts,
                                })
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                    }

                    // 音频级续拼：把新微段拼到未说完的原音频后，让 Whisper 整体重新听一遍完整句子！
                    if active_audio.is_empty() {
                        active_audio = job.samples;
                        active_captured_at = Some(captured_at);
                    } else {
                        active_audio.resize(active_audio.len() + SILENCE_BRIDGE_SAMPLES, 0.0);
                        active_audio.extend_from_slice(&job.samples);
                    }

                    let asr_res = asr_engine.transcribe_f32(&active_audio).await;
                    let raw_text = match asr_res {
                        Ok(t) if !t.is_empty() => t,
                        Ok(_) => {
                            if pending_text.is_empty() {
                                active_audio.clear();
                                active_captured_at = None;
                                committed_prefix_words.clear();
                                commit_deadline = None;
                            }
                            continue;
                        }
                        Err(e) => {
                            warn!("本地 ASR 语音识别异常: {e}");
                            continue;
                        }
                    };

                    let fresh = strip_committed_prefix(&raw_text, &committed_prefix_words);
                    if fresh.is_empty() {
                        continue;
                    }

                    let audio_sec = active_audio.len() as f32 / 16_000.0;
                    let (completed, remainder) = split_complete_sentences(&fresh);

                    // 若单段语音里已明确包含“前面的完整句 + 后续新句/半句”，立即落盘前面已完结的句子
                    let (sentences_to_commit_now, tail_text) = if !remainder.is_empty() {
                        (completed, remainder)
                    } else if completed.len() >= 2 {
                        let mut all = completed;
                        let last = all.pop().unwrap_or_default();
                        (all, last)
                    } else if let Some(only) = completed.into_iter().next() {
                        (Vec::new(), only)
                    } else {
                        (Vec::new(), String::new())
                    };

                    for sent in sentences_to_commit_now {
                        let line_id = next_line_id;
                        next_line_id += 1;
                        committed_prefix_words.extend(tokenize_normalized_words(&sent));
                        if let Ok(mut g) = asr_trans_preview_slot.lock() {
                            if g.as_ref().is_some_and(|p| p.line_id <= line_id) {
                                *g = None;
                            }
                        }
                        if final_text_tx
                            .send(FinalTextJob {
                                line_id,
                                source_text: sent,
                                captured_at,
                            })
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }

                    if tail_text.is_empty() {
                        active_audio.clear();
                        active_captured_at = None;
                        committed_prefix_words.clear();
                        pending_text.clear();
                        commit_deadline = None;
                        continue;
                    }

                    // 核心：基于语义完整性 + 句长 + 实时语速动态计算还需等待多久（绝不写死固定阈值）
                    let extra_wait =
                        compute_dynamic_extra_wait(&tail_text, audio_sec, pace.pace_factor());

                    if extra_wait.is_zero() && !asr_speech_active.load(Ordering::Acquire) {
                        // 达到单句安全上限，直接定稿并重置音频窗口
                        pace.record_utterance(&tail_text, audio_sec);
                        let line_id = next_line_id;
                        next_line_id += 1;
                        active_audio.clear();
                        active_captured_at = None;
                        committed_prefix_words.clear();
                        pending_text.clear();
                        commit_deadline = None;
                        if let Ok(mut g) = asr_trans_preview_slot.lock() {
                            if g.as_ref().is_some_and(|p| p.line_id <= line_id) {
                                *g = None;
                            }
                        }
                        if final_text_tx
                            .send(FinalTextJob {
                                line_id,
                                source_text: tail_text,
                                captured_at,
                            })
                            .await
                            .is_err()
                        {
                            return;
                        }
                    } else {
                        // 暂留原始音频与文本等待动态窗口；同时原地刷新当前单句字幕条保持低延迟观感
                        pending_text = tail_text.clone();
                        commit_deadline = Some(tokio::time::Instant::now() + extra_wait);
                        if is_meaningful_preview(&tail_text) {
                            if let Ok(mut guard) = asr_trans_preview_slot.lock() {
                                *guard = Some(PreviewTextJob {
                                    line_id: next_line_id,
                                    source_text: tail_text,
                                    started_at: captured_at,
                                });
                            }
                            asr_trans_preview_notify.notify_one();
                        }
                    }
                }
            }
        }
    });

    // 5. Stage 2：原文直接上屏，等待译文期间继续处理新字幕。
    let trans_engine = translator.clone();
    tokio::spawn(run_subtitle_output(
        cancel.clone(),
        final_text_rx,
        preview_text_slot,
        preview_text_notify,
        history,
        sink,
        move |text| {
            let engine = trans_engine.clone();
            async move { engine.translate(&text).await }
        },
    ));

    info!("低延迟实时字幕流水线已启动");
    Ok(SubtitlePipelineHandle {
        cancel,
        asr,
        translator,
    })
}

async fn run_subtitle_output<F, Fut>(
    cancel: CancellationToken,
    mut final_text_rx: mpsc::Receiver<FinalTextJob>,
    preview_slot: Arc<StdMutex<Option<PreviewTextJob>>>,
    preview_notify: Arc<Notify>,
    history: Arc<Mutex<Vec<SubtitleLine>>>,
    sink: Arc<dyn SubtitleEventSink>,
    translate: F,
) where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<String, String>>,
{
    enum Work {
        Final(FinalTextJob),
        Preview(PreviewTextJob),
        Translated(SubtitleLine, Result<String, String>),
    }

    let mut committed_max_id = 0;
    let mut last_preview_id = 0;
    let mut last_preview_norm = String::new();
    let mut pending_translations: VecDeque<(SubtitleLine, Instant)> = VecDeque::new();
    let mut translations = FuturesUnordered::new();

    loop {
        let input_closed = final_text_rx.is_closed() && final_text_rx.is_empty();
        if translations.is_empty() {
            if let Some((mut line, captured_at)) = pending_translations.pop_front() {
                let request = translate(line.source_text.clone());
                translations.push(async move {
                    let result = request.await;
                    line.is_translating = false;
                    line.latency_ms = captured_at.elapsed().as_millis() as u64;
                    (line, result)
                });
            } else if input_closed {
                break;
            }
        }

        // 每次只运行一条翻译请求，但与新原文一起轮询，避免译文阻塞上屏。
        let work = tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            Some((line, result)) = translations.next(), if !translations.is_empty() => {
                Work::Translated(line, result)
            }
            job = final_text_rx.recv(), if !input_closed => match job {
                Some(job) => Work::Final(job),
                None => continue,
            },
            _ = preview_notify.notified(), if !input_closed => {
                let Some(job) = preview_slot.lock().ok().and_then(|mut slot| slot.take()) else {
                    continue;
                };
                Work::Preview(job)
            }
        };

        match work {
            Work::Preview(job) => {
                if job.line_id <= committed_max_id || !final_text_rx.is_empty() {
                    continue;
                }
                let norm = normalize_for_reuse(&job.source_text);
                if norm.is_empty() || (job.line_id == last_preview_id && norm == last_preview_norm)
                {
                    continue;
                }
                last_preview_id = job.line_id;
                last_preview_norm = norm;
                let translated_text = if is_primarily_chinese(&job.source_text) {
                    job.source_text.clone()
                } else {
                    String::new()
                };
                sink.on_subtitle(SubtitleLine {
                    segment_id: job.line_id,
                    source_text: job.source_text,
                    translated_text,
                    is_translating: true,
                    timestamp_ms: Utc::now().timestamp_millis(),
                    latency_ms: job.started_at.elapsed().as_millis() as u64,
                });
            }
            Work::Final(job) => {
                committed_max_id = committed_max_id.max(job.line_id);
                let needs_translation = !is_primarily_chinese(&job.source_text);
                let line = SubtitleLine {
                    segment_id: job.line_id,
                    translated_text: if needs_translation {
                        String::new()
                    } else {
                        job.source_text.clone()
                    },
                    source_text: job.source_text,
                    is_translating: needs_translation,
                    timestamp_ms: Utc::now().timestamp_millis(),
                    latency_ms: job.captured_at.elapsed().as_millis() as u64,
                };
                sink.on_subtitle(line.clone());

                if needs_translation {
                    // 积压时优先翻译近期字幕。被移除的条目已发布原文。
                    if pending_translations.len() == MAX_PENDING_SUBTITLE_TRANSLATIONS {
                        pending_translations.pop_front();
                    }
                    pending_translations.push_back((line, job.captured_at));
                } else {
                    record_subtitle_history(&history, line).await;
                }
            }
            Work::Translated(mut line, result) => match result {
                Ok(text) => {
                    if !is_untranslated_foreign_text(&text) {
                        line.translated_text = text;
                    }
                    sink.on_subtitle(line.clone());
                    if contains_cjk(&line.translated_text) {
                        record_subtitle_history(&history, line).await;
                    }
                }
                Err(message) => {
                    error!("字幕翻译失败: {message}");
                    if line.segment_id >= committed_max_id.max(last_preview_id) {
                        sink.on_subtitle(line);
                        sink.on_error(message);
                    }
                }
            },
        }
    }
}

async fn record_subtitle_history(history: &Mutex<Vec<SubtitleLine>>, line: SubtitleLine) {
    let mut history = history.lock().await;
    // 直出的中文可能先于上一句的译文完成，历史仍按原文上屏顺序排列。
    let index = history.partition_point(|item| {
        (item.timestamp_ms, item.segment_id) <= (line.timestamp_ms, line.segment_id)
    });
    history.insert(index, line);
    let excess = history.len().saturating_sub(200);
    history.drain(..excess);
}

/// 说话人实时语速与句长追踪器（EMA 平滑）：
/// - 快节奏短对白（高语速/短句）-> `pace_factor` 自动收紧至 `0.78~0.90`，切句干脆利落
/// - 慢节奏独白/长难句（低语速/长句）-> `pace_factor` 自动放宽至 `1.08~1.25`，留足思考气口
struct SpeakerPaceTracker {
    ema_wps: f32,
    ema_dur: f32,
    samples: u32,
}

impl SpeakerPaceTracker {
    fn new() -> Self {
        Self {
            ema_wps: 2.6,
            ema_dur: 2.2,
            samples: 0,
        }
    }

    fn record_utterance(&mut self, text: &str, duration_sec: f32) {
        if duration_sec < 0.35 {
            return;
        }
        let units = count_speech_units(text) as f32;
        if units < 1.0 {
            return;
        }
        let wps = (units / duration_sec).clamp(0.8, 6.0);
        let dur = duration_sec.clamp(0.5, 8.0);
        let alpha = if self.samples < 3 { 0.40 } else { 0.22 };
        self.ema_wps = self.ema_wps * (1.0 - alpha) + wps * alpha;
        self.ema_dur = self.ema_dur * (1.0 - alpha) + dur * alpha;
        self.samples = self.samples.saturating_add(1);
    }

    fn pace_factor(&self) -> f32 {
        // 基准语速 ~2.6 词/秒、基准句长 ~2.2s；语速越快系数越小，句长越长系数越大
        let speed_adj = (2.6 / self.ema_wps.max(1.2)).clamp(0.76, 1.22);
        let len_adj = (0.88 + 0.055 * self.ema_dur).clamp(0.90, 1.18);
        (speed_adj * 0.65 + len_adj * 0.35).clamp(0.78, 1.25)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClauseCompleteness {
    /// 明显未说完的悬空从句/残句（即便 Whisper 强行加了句号也不应提前切句）
    Incomplete,
    /// 短促完整句（如 "Really?" / "Wait!" / "I'd love to."）
    ShortComplete,
    /// 常规完整句
    NormalComplete,
}

/// 综合语义完整度、当前句长与说话人实时语速，动态计算 Silero VAD 微停顿之后的“额外等待时长”。
/// 返回 `Duration::ZERO` 表示已达单句上限需立即落盘。
fn compute_dynamic_extra_wait(text: &str, audio_duration_sec: f32, pace_factor: f32) -> Duration {
    let units = count_speech_units(text);
    // 连续不停顿讲话超过 7.5 秒或 22 词/字，避免无限延长延迟，直接落盘
    if audio_duration_sec >= 7.5 || units >= 22 {
        return Duration::ZERO;
    }

    let base_secs = match classify_clause_completeness(text) {
        // 语法悬空/未完从句：大幅放宽等待（含 VAD 0.25s 后总计约 0.90s~1.30s），等下半句进来音频续拼
        ClauseCompleteness::Incomplete => {
            if units <= 4 {
                0.78
            } else {
                0.68
            }
        }
        // 短促问句/感叹句/简短应答：几乎零额外等待（含 VAD 0.25s 后总计约 0.31s~0.35s）
        ClauseCompleteness::ShortComplete => 0.08,
        // 常规完整句：随句长平滑伸缩（2s 句约 +0.16s，5s 句约 +0.30s）
        ClauseCompleteness::NormalComplete => {
            0.14 + 0.045 * (audio_duration_sec - 1.5).clamp(0.0, 4.5)
        }
    };

    let dynamic_secs = (base_secs * pace_factor).clamp(0.06, 1.15);
    Duration::from_millis((dynamic_secs * 1000.0).round() as u64)
}

fn classify_clause_completeness(text: &str) -> ClauseCompleteness {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return ClauseCompleteness::Incomplete;
    }

    // 1. 明显以逗号、省略号、冒号、破折号结尾 -> 肯定没说完
    if trimmed.ends_with("...")
        || trimmed.ends_with("……")
        || trimmed.ends_with([',', '，', ';', '；', ':', '：', '-', '—'])
    {
        return ClauseCompleteness::Incomplete;
    }

    let ends_strong_punct = trimmed.ends_with(['?', '!', '？', '！']);
    let ends_period = trimmed.ends_with(['.', '。']);

    // 2. 没有任何句末标点 -> 视为未完待续
    if !ends_strong_punct && !ends_period {
        return ClauseCompleteness::Incomplete;
    }

    // 3. 即便 Whisper 强行加了句号 '.'，检查是否以悬空功能词/连词/介词/助动词/语气词结尾
    let core = trimmed.trim_end_matches(['.', '。', '"', '\'', '”', '’', ' ']);
    if ends_period && is_dangling_tail(core) {
        return ClauseCompleteness::Incomplete;
    }

    // 4. 检查是否为单从句引导词开头且未出现逗号的悬空条件/时间从句（如 "Before we leave tonight." / "Because I think."）
    let units = count_speech_units(core);
    if ends_period && units <= 8 && !core.contains([',', '，']) && starts_with_subordinator(core) {
        return ClauseCompleteness::Incomplete;
    }

    if ends_strong_punct || units <= 5 {
        ClauseCompleteness::ShortComplete
    } else {
        ClauseCompleteness::NormalComplete
    }
}

fn is_dangling_tail(core: &str) -> bool {
    let lower_core = core.trim().to_ascii_lowercase();
    // 英语常见口语省略完句（如 "I'd love to." / "I'd like to."），短句结尾的 "to" 属于完整应答
    if count_speech_units(core) <= 4
        && (lower_core.ends_with("love to")
            || lower_core.ends_with("like to")
            || lower_core.ends_with("want to")
            || lower_core.ends_with("have to")
            || lower_core.ends_with("need to"))
    {
        return false;
    }

    let Some(last_word_raw) = core.split_whitespace().last() else {
        return false;
    };
    let last_word = last_word_raw
        .trim_matches(|c: char| !c.is_alphanumeric() && c != '\'' && !('\u{4E00}'..='\u{9FFF}').contains(&c))
        .to_ascii_lowercase();

    if matches!(
        last_word.as_str(),
        "and"
            | "but"
            | "or"
            | "so"
            | "because"
            | "if"
            | "when"
            | "while"
            | "although"
            | "though"
            | "unless"
            | "until"
            | "since"
            | "before"
            | "after"
            | "that"
            | "which"
            | "who"
            | "where"
            | "whether"
            | "to"
            | "of"
            | "in"
            | "on"
            | "at"
            | "for"
            | "with"
            | "from"
            | "by"
            | "about"
            | "into"
            | "through"
            | "without"
            | "the"
            | "a"
            | "an"
            | "this"
            | "these"
            | "those"
            | "my"
            | "your"
            | "his"
            | "her"
            | "our"
            | "their"
            | "is"
            | "am"
            | "are"
            | "was"
            | "were"
            | "be"
            | "been"
            | "being"
            | "have"
            | "has"
            | "had"
            | "will"
            | "would"
            | "shall"
            | "should"
            | "can"
            | "could"
            | "may"
            | "might"
            | "must"
            | "gonna"
            | "wanna"
            | "gotta"
            | "trying"
            | "going"
            | "uh"
            | "um"
            | "oh"
            | "well"
            | "just"
            | "really"
            | "very"
            | "i"
            | "you"
            | "we"
            | "they"
            | "he"
            | "she"
            | "i'm"
            | "you're"
            | "we're"
            | "they're"
            | "he's"
            | "she's"
            | "it's"
            | "i've"
            | "i'll"
            | "don't"
            | "didn't"
            | "won't"
            | "can't"
            | "wouldn't"
    ) {
        return true;
    }

    // 中文常见悬空结尾词
    let cjk_dangling = [
        "因为", "所以", "但是", "如果", "虽然", "而且", "然后", "就是", "那个", "但是", "或者",
        "的", "在", "把", "被", "给", "和", "与", "嗯", "呃",
    ];
    cjk_dangling.iter().any(|suffix| core.ends_with(suffix))
}

fn starts_with_subordinator(core: &str) -> bool {
    let Some(first_raw) = core.split_whitespace().next() else {
        return false;
    };
    let first = first_raw
        .trim_matches(|c: char| !c.is_ascii_alphabetic())
        .to_ascii_lowercase();
    matches!(
        first.as_str(),
        "before"
            | "after"
            | "when"
            | "while"
            | "if"
            | "because"
            | "although"
            | "though"
            | "unless"
            | "until"
            | "since"
            | "whenever"
            | "whereas"
    )
}

fn count_speech_units(text: &str) -> usize {
    let east_asian = text
        .chars()
        .filter(|&c| ('\u{4E00}'..='\u{9FFF}').contains(&c) || is_kana_or_hangul(c))
        .count();
    let spaced_words = text
        .split_whitespace()
        .filter(|w| {
            w.chars().any(|c| {
                c.is_alphanumeric()
                    && !('\u{4E00}'..='\u{9FFF}').contains(&c)
                    && !is_kana_or_hangul(c)
            })
        })
        .count();
    east_asian + spaced_words
}

fn tokenize_normalized_words(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(normalize_for_reuse)
        .filter(|w| !w.is_empty())
        .collect()
}

/// 当同一连续音频段的前半句已经定稿提交，续拼新音频重新识别后，按词/字符前缀剥离已提交句，仅保留新增部分。
fn strip_committed_prefix(raw: &str, committed_words: &[String]) -> String {
    if committed_words.is_empty() {
        return raw.trim().to_string();
    }
    let tokens: Vec<&str> = raw.split_whitespace().collect();
    // 兼容日语/中文等无空格连续字符语言的前缀剥离
    if tokens.len() == 1 && committed_words.len() == 1 {
        let raw_trimmed = raw.trim();
        let prefix_norm = &committed_words[0];
        if !prefix_norm.is_empty() {
            let mut matched_chars = 0usize;
            let mut byte_cut = 0usize;
            let pref_chars: Vec<char> = prefix_norm.chars().collect();
            for (idx, ch) in raw_trimmed.char_indices() {
                if !ch.is_alphanumeric() && !('\u{4E00}'..='\u{9FFF}').contains(&ch) && !is_kana_or_hangul(ch) {
                    byte_cut = idx + ch.len_utf8();
                    continue;
                }
                let lower_ch = ch.to_lowercase().next().unwrap_or(ch);
                if matched_chars < pref_chars.len() && lower_ch == pref_chars[matched_chars] {
                    matched_chars += 1;
                    byte_cut = idx + ch.len_utf8();
                } else {
                    break;
                }
            }
            if matched_chars == pref_chars.len() {
                let rest = raw_trimmed[byte_cut..]
                    .trim_start_matches(|c: char| {
                        c.is_whitespace() || matches!(c, '。' | '！' | '？' | '，' | '.' | '!' | '?' | ',')
                    })
                    .trim();
                return rest.to_string();
            }
        }
    }

    if tokens.len() <= committed_words.len() {
        let raw_norm: Vec<String> = tokens.iter().map(|t| normalize_for_reuse(t)).collect();
        if raw_norm == committed_words {
            return String::new();
        }
        return raw.trim().to_string();
    }

    let mut matched = 0usize;
    for (tok, expected) in tokens.iter().zip(committed_words.iter()) {
        if normalize_for_reuse(tok) == *expected {
            matched += 1;
        } else {
            break;
        }
    }

    // 允许轻微标点/冠词抖动：至少匹配 70% 已提交词且不少于 2 词即剥离已提交前缀
    let min_match = ((committed_words.len() * 7) / 10).max(1);
    if matched >= min_match {
        let skip = if matched == committed_words.len() {
            committed_words.len()
        } else {
            matched
        };
        tokens[skip..].join(" ").trim().to_string()
    } else {
        raw.trim().to_string()
    }
}

/// 标准化原文用于判断定稿与预览是否实质一致（忽略大小写、多余空格与句末标点差异）。
fn normalize_for_reuse(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = false;
    for ch in text.trim().chars() {
        if ch.is_alphanumeric() || ('\u{4E00}'..='\u{9FFF}').contains(&ch) || ch == '\'' {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
            prev_space = false;
        } else if ch.is_whitespace() && !prev_space && !out.is_empty() {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

/// 预览至少需包含有效短语（>= 2 个英文词或 >= 2 个中文字符），防止单音节/语气词半成品触发错译或闪屏。
fn is_meaningful_preview(text: &str) -> bool {
    count_speech_units(text) >= 2
}

fn is_common_abbrev(token: &str) -> bool {
    let trimmed = token.trim_matches(|c: char| !c.is_ascii_alphabetic() && c != '.');
    if trimmed.contains('.') {
        return trimmed.split('.').all(|part| part.len() <= 2);
    }
    if trimmed.len() == 1 && trimmed.chars().all(|c| c.is_ascii_uppercase()) {
        return true;
    }
    matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "mr" | "mrs" | "ms" | "dr" | "prof" | "sr" | "jr" | "st" | "vs" | "etc"
    )
}

fn split_complete_sentences(text: &str) -> (Vec<String>, String) {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let n = chars.len();
    let mut sentences = Vec::new();
    let mut seg_start = 0usize;
    let mut i = 0usize;

    while i < n {
        let (byte_idx, ch) = chars[i];
        let is_cjk_end = matches!(ch, '。' | '！' | '？');
        let is_ascii_end = matches!(ch, '.' | '!' | '?');

        if is_cjk_end || is_ascii_end {
            if ch == '.' {
                let prev_dot = i > 0 && chars[i - 1].1 == '.';
                let next_dot = i + 1 < n && chars[i + 1].1 == '.';
                if prev_dot || next_dot {
                    i += 1;
                    continue;
                }
                let next_is_boundary = i + 1 >= n
                    || chars[i + 1].1.is_whitespace()
                    || matches!(chars[i + 1].1, '"' | '\'' | '”' | '’' | ')' | ']');
                if !next_is_boundary {
                    i += 1;
                    continue;
                }
                let before = &text[seg_start..byte_idx];
                let prev_word = before.split_whitespace().last().unwrap_or("");
                if is_common_abbrev(prev_word) {
                    i += 1;
                    continue;
                }
            }

            let mut end_idx = i;
            while end_idx + 1 < n
                && matches!(
                    chars[end_idx + 1].1,
                    '!' | '?' | '！' | '？' | '"' | '”' | '\'' | '’'
                )
            {
                end_idx += 1;
            }
            let cut_byte = if end_idx + 1 < n {
                chars[end_idx + 1].0
            } else {
                text.len()
            };
            let piece = text[seg_start..cut_byte].trim();
            if !piece.is_empty() {
                sentences.push(piece.to_string());
            }
            seg_start = cut_byte;
            i = end_idx + 1;
            continue;
        }
        i += 1;
    }

    let remainder = text[seg_start..].trim().to_string();
    (sentences, remainder)
}

fn compute_rms_f32(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum_sq / samples.len() as f64).sqrt() as f32
}

/// 自适应软自动增益控制（AGC）：
/// 将低音量系统内录平滑拉升至 Silero VAD / ASR 最佳工作电平，对纯静音零放大，对爆音软限幅。
struct AdaptiveSpeechAgc {
    env_rms: f32,
    current_gain: f32,
    initialized: bool,
}

impl AdaptiveSpeechAgc {
    const TARGET_RMS: f32 = 0.14;
    const NOISE_FLOOR: f32 = 0.0006;
    const MAX_GAIN: f32 = 14.0;

    fn new() -> Self {
        Self {
            env_rms: 0.02,
            current_gain: 1.0,
            initialized: false,
        }
    }

    fn process_in_place(&mut self, samples: &mut [f32], chunk_rms: f32) {
        if samples.is_empty() || chunk_rms < Self::NOISE_FLOOR {
            return;
        }
        if !self.initialized {
            self.env_rms = chunk_rms;
            self.initialized = true;
        } else {
            let alpha = if chunk_rms > self.env_rms { 0.30 } else { 0.06 };
            self.env_rms = self.env_rms * (1.0 - alpha) + chunk_rms * alpha;
        }

        let desired_gain = (Self::TARGET_RMS / self.env_rms.max(0.008)).clamp(1.0, Self::MAX_GAIN);
        let gain_slew = if desired_gain < self.current_gain {
            0.45
        } else {
            0.30
        };
        self.current_gain = self.current_gain * (1.0 - gain_slew) + desired_gain * gain_slew;

        let g = self.current_gain;
        if (g - 1.0).abs() < 0.02 {
            return;
        }
        for s in samples.iter_mut() {
            let boosted = *s * g;
            *s = if boosted.abs() > 0.85 {
                boosted.signum() * (0.85 + 0.14 * ((boosted.abs() - 0.85) / 0.14).tanh())
            } else {
                boosted
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestSubtitleSink(mpsc::UnboundedSender<SubtitleLine>);

    impl SubtitleEventSink for TestSubtitleSink {
        fn on_subtitle(&self, line: SubtitleLine) {
            self.0.send(line).unwrap();
        }

        fn on_audio_level(&self, _: f32) {}

        fn on_error(&self, message: String) {
            panic!("字幕翻译不应失败：{message}");
        }
    }

    async fn receive_subtitle(events: &mut mpsc::UnboundedReceiver<SubtitleLine>) -> SubtitleLine {
        tokio::time::timeout(Duration::from_secs(2), events.recv())
            .await
            .expect("等待字幕事件超时")
            .expect("字幕任务提前结束")
    }

    #[tokio::test]
    async fn slow_translation_does_not_block_previews_or_final_source_lines() {
        let cancel = CancellationToken::new();
        let (final_tx, final_rx) = mpsc::channel(24);
        let preview_slot = Arc::new(StdMutex::new(None));
        let preview_notify = Arc::new(Notify::new());
        let history = Arc::new(Mutex::new(Vec::new()));
        let (event_tx, mut events) = mpsc::unbounded_channel();
        let release_translation = Arc::new(Notify::new());
        let output = tokio::spawn(run_subtitle_output(
            cancel.clone(),
            final_rx,
            preview_slot.clone(),
            preview_notify.clone(),
            history.clone(),
            Arc::new(TestSubtitleSink(event_tx)),
            {
                let release_translation = release_translation.clone();
                move |_| {
                    let release = release_translation.clone();
                    async move {
                        release.notified().await;
                        Ok("译文已经返回。".to_owned())
                    }
                }
            },
        ));

        let send_final = |line_id| {
            final_tx
                .try_send(FinalTextJob {
                    line_id,
                    source_text: format!("This is sentence {line_id}."),
                    captured_at: Instant::now(),
                })
                .unwrap();
        };
        send_final(1);
        let first = receive_subtitle(&mut events).await;
        assert_eq!(first.segment_id, 1);
        assert!(first.is_translating);

        *preview_slot.lock().unwrap() = Some(PreviewTextJob {
            line_id: 2,
            source_text: "This is the next".to_owned(),
            started_at: Instant::now(),
        });
        preview_notify.notify_one();
        let preview = receive_subtitle(&mut events).await;
        assert_eq!(preview.segment_id, 2);
        assert_eq!(preview.source_text, "This is the next");

        let last_id = MAX_PENDING_SUBTITLE_TRANSLATIONS as u64 + 3;
        for line_id in 2..=last_id {
            send_final(line_id);
            let original = receive_subtitle(&mut events).await;
            assert_eq!(original.segment_id, line_id);
            assert_eq!(original.source_text, format!("This is sentence {line_id}."));
            assert!(original.translated_text.is_empty());
        }

        release_translation.notify_one();
        let translated = receive_subtitle(&mut events).await;
        assert_eq!(translated.segment_id, first.segment_id);
        assert_eq!(translated.timestamp_ms, first.timestamp_ms);
        assert!(!translated.is_translating);
        assert_eq!(translated.translated_text, "译文已经返回。");

        release_translation.notify_one();
        let next_translation = receive_subtitle(&mut events).await;
        // 两条最早的等待项已被淘汰，后续请求从第 4 句开始。
        assert_eq!(next_translation.segment_id, 4);

        cancel.cancel();
        tokio::time::timeout(Duration::from_secs(2), output)
            .await
            .expect("取消后字幕任务应立即结束")
            .unwrap();
        assert!(events.recv().await.is_none());
        let history = history.lock().await;
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].segment_id, 1);
        assert_eq!(history[1].segment_id, 4);
    }

    #[test]
    fn adaptive_agc_boosts_quiet_speech_without_amplifying_silence() {
        let mut agc = AdaptiveSpeechAgc::new();
        let mut silence = vec![0.0f32; 512];
        agc.process_in_place(&mut silence, 0.0);
        assert_eq!(compute_rms_f32(&silence), 0.0);

        let mut last_rms = 0.0f32;
        for _ in 0..30 {
            let mut quiet: Vec<f32> = (0..512)
                .map(|i| (i as f32 * 0.2).sin() * 0.015)
                .collect();
            let raw = compute_rms_f32(&quiet);
            agc.process_in_place(&mut quiet, raw);
            last_rms = compute_rms_f32(&quiet);
        }
        assert!(
            last_rms > 0.08 && last_rms <= 0.25,
            "expected boosted RMS in speech range, got {last_rms}"
        );
    }

    #[test]
    fn dynamic_endpointer_adapts_to_incomplete_clauses_vs_short_replies() {
        // 即使 Whisper 补了假句号，悬空从句与功能词结尾仍应判定为未说完，动态拉长等待续拼窗口
        assert_eq!(
            classify_clause_completeness("Before we leave tonight."),
            ClauseCompleteness::Incomplete
        );
        assert_eq!(
            classify_clause_completeness("Because I think."),
            ClauseCompleteness::Incomplete
        );
        assert_eq!(
            classify_clause_completeness("I was trying to."),
            ClauseCompleteness::Incomplete
        );
        assert_eq!(
            classify_clause_completeness("Oh, uh,"),
            ClauseCompleteness::Incomplete
        );

        // 短促完整应答立即判定为短句完结，额外等待极短
        assert_eq!(
            classify_clause_completeness("Really?"),
            ClauseCompleteness::ShortComplete
        );
        assert_eq!(
            classify_clause_completeness("I'd love to."),
            ClauseCompleteness::ShortComplete
        );

        let wait_short = compute_dynamic_extra_wait("Really?", 0.8, 1.0);
        let wait_normal =
            compute_dynamic_extra_wait("I gotta do one thing before we go.", 3.2, 1.0);
        let wait_incomplete = compute_dynamic_extra_wait("Before we leave tonight.", 1.6, 1.0);
        assert!(wait_short < wait_normal, "short reply should commit faster than long sentence");
        assert!(
            wait_normal < wait_incomplete,
            "incomplete clause should wait longer to allow audio continuation"
        );
    }

    #[test]
    fn pace_tracker_tightens_for_fast_dialogue_and_relaxes_for_slow_monologue() {
        let mut fast = SpeakerPaceTracker::new();
        for _ in 0..5 {
            fast.record_utterance("Wait a second right now!", 1.1);
        }
        let mut slow = SpeakerPaceTracker::new();
        for _ in 0..5 {
            slow.record_utterance("Before we leave tonight we should think carefully.", 5.0);
        }
        assert!(
            fast.pace_factor() < slow.pace_factor(),
            "fast dialogue pace_factor ({}) should be lower than slow monologue ({})",
            fast.pace_factor(),
            slow.pace_factor()
        );
    }

    #[test]
    fn strips_committed_prefix_after_audio_continuation() {
        let committed = tokenize_normalized_words("I wish we could.");
        let merged = "I wish we could. Oh, uh, I gotta do one thing before we go.";
        assert_eq!(
            strip_committed_prefix(merged, &committed),
            "Oh, uh, I gotta do one thing before we go."
        );

        // 日语无空格连续句子前缀剥离与语音单元计数
        let ja_committed = tokenize_normalized_words("今日はいい天気ですね。");
        let ja_merged = "今日はいい天気ですね。散歩に行きましょう。";
        assert_eq!(
            strip_committed_prefix(ja_merged, &ja_committed),
            "散歩に行きましょう。"
        );
        assert!(count_speech_units("ありがとうございます") >= 5);
        assert!(count_speech_units("안녕하세요 반갑습니다") >= 8);
    }

    #[test]
    fn sentence_splitter_preserves_abbreviations_decimals_and_ellipsis() {
        let (done, rem) =
            split_complete_sentences("Dr. Smith spent 3.5 hours in the U.S. yesterday.");
        assert_eq!(
            done,
            vec!["Dr. Smith spent 3.5 hours in the U.S. yesterday."]
        );
        assert_eq!(rem, "");

        let (done2, rem2) = split_complete_sentences("Well... I think so");
        assert!(done2.is_empty());
        assert_eq!(rem2, "Well... I think so");
    }

    #[test]
    fn normalize_for_reuse_matches_despite_punctuation_and_case() {
        assert_eq!(
            normalize_for_reuse("I gotta do one thing before we go"),
            normalize_for_reuse("I gotta do one thing before we go.")
        );
    }
}
