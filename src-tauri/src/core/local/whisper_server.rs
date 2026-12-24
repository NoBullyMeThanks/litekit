use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;
use tracing::{info, warn};

use super::manager::{whisper_ggml_path, whisper_runtime_dir, whisper_server_exe};
use super::text_clean::{clean_subtitle_text, is_soft_bgm_hallucination};
use crate::core::audio::resampler::{encode_wav_pcm16, f32_to_i16, TARGET_SAMPLE_RATE};

const MULTIPART_BOUNDARY: &str = "----LiteKitWhisperBoundary9f4a2c8e";

#[derive(Debug, Deserialize)]
struct WhisperSegment {
    text: Option<String>,
    no_speech_prob: Option<f32>,
    avg_logprob: Option<f32>,
    compression_ratio: Option<f32>,
}

#[derive(Debug, Deserialize)]
struct WhisperInferenceResponse {
    text: Option<String>,
    segments: Option<Vec<WhisperSegment>>,
    error: Option<String>,
}

/// GPU 加速的 Whisper Large-v3-Turbo 本地推理引擎（基于官方 `whisper.cpp` `whisper-server.exe`）。
///
/// - 仅在开启实时字幕时按需启动隐藏常驻进程（模型驻留显存/内存，零重复加载）
/// - 自动优先使用 CUDA GPU + Flash Attention；若本机无兼容 GPU 或驱动异常则自动无缝回退至 `--no-gpu` CPU 模式
/// - 停止字幕或对象 Drop 时立即终止子进程并释放全部显存与内存
pub struct WhisperServerRecognizer {
    child: Mutex<Option<Child>>,
    port: u16,
    client: reqwest::Client,
    language: String,
    gpu_enabled: bool,
}

impl WhisperServerRecognizer {
    pub async fn start(models_root: &Path, source_lang: &str) -> Result<Self, String> {
        let exe = whisper_server_exe(models_root);
        let model = whisper_ggml_path(models_root);
        if !exe.exists() || !model.exists() {
            return Err(
                "尚未安装 GPU 加速版「Whisper Turbo」模型或运行时，请先在「模型管理」页下载"
                    .into(),
            );
        }

        let language = normalize_whisper_language(source_lang);
        let cpu_fallback_threads = std::thread::available_parallelism()
            .map(|n| (n.get() / 2).clamp(4, 8))
            .unwrap_or(4);

        // GPU 模式下矩阵计算全部在显卡完成，仅分配 2 核 CPU 避免空转线程与调度开销；CPU 回退模式才拉满多线程
        match Self::spawn_and_wait(models_root, &language, 2, true).await {
            Ok(rec) => {
                info!(
                    "本地 Whisper Turbo (GPU/CUDA 加速) 引擎已在 127.0.0.1:{} 就绪 (lang={})",
                    rec.port, rec.language
                );
                Ok(rec)
            }
            Err(gpu_err) => {
                warn!("Whisper Turbo GPU 模式启动失败，自动回退至 CPU 模式: {gpu_err}");
                let rec = Self::spawn_and_wait(models_root, &language, cpu_fallback_threads, false)
                    .await
                    .map_err(|cpu_err| {
                        format!(
                            "启动 Whisper Turbo 失败（GPU: {gpu_err}；CPU 回退: {cpu_err}）"
                        )
                    })?;
                info!(
                    "本地 Whisper Turbo (CPU 回退模式) 引擎已在 127.0.0.1:{} 就绪 (lang={})",
                    rec.port, rec.language
                );
                Ok(rec)
            }
        }
    }

    async fn spawn_and_wait(
        models_root: &Path,
        language: &str,
        threads: usize,
        use_gpu: bool,
    ) -> Result<Self, String> {
        let exe = whisper_server_exe(models_root);
        let model = whisper_ggml_path(models_root);

        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("分配 Whisper 本地推理端口失败: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("读取 Whisper 本地推理端口失败: {e}"))?
            .port();
        drop(listener);

        let beam_size = if use_gpu { "2" } else { "1" };
        let mut cmd = Command::new(&exe);
        cmd.current_dir(whisper_runtime_dir(models_root))
            .args([
                "-m",
                &model.to_string_lossy(),
                "--host",
                "127.0.0.1",
                "--port",
                &port.to_string(),
                "-t",
                &threads.to_string(),
                "-l",
                language,
                // 保留完整编码上下文（不裁 -ac 512，避免 large-v3-turbo 位置编码错位与精度暴跌）；
                // GPU 使用 2 束搜索提升准确率、保留时间戳供 verbose_json 输出 no_speech_prob 过滤非人声幻觉
                "-bs",
                beam_size,
                "-bo",
                beam_size,
                "-mc",
                "0",
                "-nth",
                "0.72",
                "-sns",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        if !use_gpu {
            cmd.arg("--no-gpu");
        }

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let child = cmd
            .spawn()
            .map_err(|e| format!("启动本地 whisper-server 进程失败: {e}"))?;
        crate::core::process_guard::assign_child_to_job(&child);

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(12))
            .no_proxy()
            .build()
            .map_err(|e| format!("创建 Whisper 本地通信客户端失败: {e}"))?;

        let rec = Self {
            child: Mutex::new(Some(child)),
            port,
            client,
            language: language.to_string(),
            gpu_enabled: use_gpu,
        };

        rec.wait_until_ready().await?;
        Ok(rec)
    }

    async fn wait_until_ready(&self) -> Result<(), String> {
        let health_url = format!("http://127.0.0.1:{}/health", self.port);
        let deadline = Instant::now() + Duration::from_secs(30);

        while Instant::now() < deadline {
            if let Ok(mut guard) = self.child.lock() {
                if let Some(ref mut ch) = *guard {
                    if let Ok(Some(status)) = ch.try_wait() {
                        return Err(format!("whisper-server 进程启动后异常退出: {status}"));
                    }
                }
            }

            if let Ok(resp) = self.client.get(&health_url).send().await {
                if resp.status().is_success() {
                    return Ok(());
                }
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
        }

        Err("Whisper Turbo 本地服务加载超时，请检查显卡驱动或内存状态".into())
    }

    pub fn gpu_enabled(&self) -> bool {
        self.gpu_enabled
    }

    /// 零磁盘 I/O：将 16kHz Mono f32 语音段在内存中封装为标准 WAV 并直接投递给本地 `whisper-server`。
    /// 支持传入上一句短文本作为 `prompt`，提升专有名词、连贯语境与标点准确率。
    pub async fn transcribe_f32(
        &self,
        samples: &[f32],
        prompt: Option<&str>,
    ) -> Result<String, String> {
        // 忽略极短（< 120ms）噪声片段，减少无意义推理与幻觉
        if samples.len() < 1920 {
            return Ok(String::new());
        }

        let pcm: Vec<i16> = samples.iter().map(|&s| f32_to_i16(s)).collect();
        let wav_bytes = encode_wav_pcm16(&pcm, TARGET_SAMPLE_RATE);
        let body = build_multipart_wav_request(&wav_bytes, &self.language, prompt);

        let url = format!("http://127.0.0.1:{}/inference", self.port);
        let content_type = format!("multipart/form-data; boundary={MULTIPART_BOUNDARY}");

        let resp = self
            .client
            .post(&url)
            .header(reqwest::header::CONTENT_TYPE, content_type)
            .body(body)
            .send()
            .await
            .map_err(|e| format!("Whisper Turbo 推理请求失败: {e}"))?;

        if !resp.status().is_success() {
            return Err(format!("Whisper Turbo 推理返回 HTTP {}", resp.status()));
        }

        let text_body = resp
            .text()
            .await
            .map_err(|e| format!("读取 Whisper Turbo 推理结果失败: {e}"))?;

        parse_whisper_inference_json(&text_body)
    }

    pub fn shutdown(&self) {
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut ch) = guard.take() {
                if let Err(e) = ch.kill() {
                    warn!("停止本地 whisper-server 警告: {e}");
                }
                let _ = ch.wait();
                info!("本地 Whisper Turbo 推理进程已停止并释放显存/内存");
            }
        }
    }
}

impl Drop for WhisperServerRecognizer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn normalize_whisper_language(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed == "auto" {
        return "auto".to_string();
    }
    // 兼容类似 "en-US" / "zh-CN" 形式，提取主语言代码
    trimmed
        .split(['-', '_'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("auto")
        .to_string()
}

fn build_multipart_wav_request(wav_bytes: &[u8], language: &str, prompt: Option<&str>) -> Vec<u8> {
    let mut out = Vec::with_capacity(wav_bytes.len() + 960);

    fn push_text_field(buf: &mut Vec<u8>, name: &str, value: &str) {
        buf.extend_from_slice(b"--");
        buf.extend_from_slice(MULTIPART_BOUNDARY.as_bytes());
        buf.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
        buf.extend_from_slice(name.as_bytes());
        buf.extend_from_slice(b"\"\r\n\r\n");
        buf.extend_from_slice(value.as_bytes());
        buf.extend_from_slice(b"\r\n");
    }

    // 音频 WAV 文件字段
    out.extend_from_slice(b"--");
    out.extend_from_slice(MULTIPART_BOUNDARY.as_bytes());
    out.extend_from_slice(
        b"\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n",
    );
    out.extend_from_slice(wav_bytes);
    out.extend_from_slice(b"\r\n");

    push_text_field(&mut out, "response_format", "verbose_json");
    push_text_field(&mut out, "temperature", "0.0");
    push_text_field(&mut out, "temperature_inc", "0.2");
    push_text_field(&mut out, "language", language);
    if let Some(p) = prompt.map(str::trim).filter(|s| !s.is_empty()) {
        // 仅传最近一小段上下文提示，避免超长 prompt 诱导 Whisper 复读
        let clipped: String = p.chars().take(120).collect();
        push_text_field(&mut out, "prompt", &clipped);
    }

    out.extend_from_slice(b"--");
    out.extend_from_slice(MULTIPART_BOUNDARY.as_bytes());
    out.extend_from_slice(b"--\r\n");
    out
}

fn parse_whisper_inference_json(body: &str) -> Result<String, String> {
    let parsed: WhisperInferenceResponse =
        serde_json::from_str(body).map_err(|e| format!("解析 Whisper JSON 失败: {e}"))?;
    if let Some(err) = parsed.error {
        return Err(format!("Whisper Turbo 服务端错误: {err}"));
    }

    // 优先使用 verbose_json 的逐段置信度剔除纯音乐/beat 幻觉与复读死循环
    if let Some(segments) = parsed.segments {
        if !segments.is_empty() {
            let mut kept = Vec::new();
            for seg in segments {
                let no_speech = seg.no_speech_prob.unwrap_or(0.0);
                let avg_logprob = seg.avg_logprob.unwrap_or(0.0);
                let comp_ratio = seg.compression_ratio.unwrap_or(1.0);
                if no_speech > 0.78
                    || (no_speech > 0.55 && avg_logprob < -1.10)
                    || avg_logprob < -1.45
                    || comp_ratio > 2.4
                {
                    continue;
                }
                let cleaned = clean_subtitle_text(&seg.text.unwrap_or_default());
                if cleaned.is_empty() {
                    continue;
                }
                if no_speech > 0.42 && is_soft_bgm_hallucination(&cleaned) {
                    continue;
                }
                kept.push(cleaned);
            }
            return Ok(clean_subtitle_text(&kept.join(" ")));
        }
    }

    Ok(clean_subtitle_text(&parsed.text.unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_valid_multipart_body_with_wav_and_fields() {
        let wav = encode_wav_pcm16(&[0i16, 1200, -1200], 16_000);
        let body = build_multipart_wav_request(&wav, "en", Some("Previous context."));
        let as_lossy = String::from_utf8_lossy(&body);
        assert!(as_lossy.contains("name=\"file\"; filename=\"audio.wav\""));
        assert!(as_lossy.contains("Content-Type: audio/wav"));
        assert!(as_lossy.contains("name=\"response_format\"\r\n\r\nverbose_json\r\n"));
        assert!(as_lossy.contains("name=\"language\"\r\n\r\nen\r\n"));
        assert!(as_lossy.contains("name=\"prompt\"\r\n\r\nPrevious context.\r\n"));
        assert!(as_lossy.ends_with(&format!("--{MULTIPART_BOUNDARY}--\r\n")));
    }

    #[test]
    fn parses_whisper_json_and_cleans_non_speech_tags() {
        let ok = parse_whisper_inference_json(r#"{"text": " [Music] Hello world! \n"}"#).unwrap();
        assert_eq!(ok, "Hello world!");

        let blank = parse_whisper_inference_json(r#"{"text": " [BLANK_AUDIO] "}"#).unwrap();
        assert_eq!(blank, "");

        let filtered = parse_whisper_inference_json(
            r#"{
                "text": "You. Real speech here.",
                "segments": [
                    {"text": "You.", "no_speech_prob": 0.72, "avg_logprob": -0.8, "compression_ratio": 1.0},
                    {"text": "Real speech here.", "no_speech_prob": 0.08, "avg_logprob": -0.25, "compression_ratio": 1.1}
                ]
            }"#,
        )
        .unwrap();
        assert_eq!(filtered, "Real speech here.");

        let err = parse_whisper_inference_json(r#"{"error": "failed to process audio"}"#);
        assert!(err.is_err());
    }

    #[test]
    fn normalizes_whisper_language_codes() {
        assert_eq!(normalize_whisper_language(""), "auto");
        assert_eq!(normalize_whisper_language("AUTO"), "auto");
        assert_eq!(normalize_whisper_language("en-US"), "en");
        assert_eq!(normalize_whisper_language("ja"), "ja");
    }
}
