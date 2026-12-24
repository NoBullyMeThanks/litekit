use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_float, c_int};
use std::path::Path;
use std::sync::{Arc, Mutex};

use libloading::{Library, Symbol};

use super::manager::{
    onnxruntime_dll, sense_voice_model_path, sense_voice_tokens_path, sherpa_c_api_dll,
    silero_vad_path,
};
use super::text_clean::{clean_subtitle_text, is_kana_or_hangul, is_soft_bgm_hallucination};
use crate::core::settings::VadSensitivity;

// =========================================================================
// 与 sherpa-onnx v2.0.3 include/sherpa-onnx/c-api/c-api.h 对齐的 Silero VAD C ABI
// =========================================================================

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxSileroVadModelConfig {
    model: *const c_char,
    threshold: c_float,
    min_silence_duration: c_float,
    min_speech_duration: c_float,
    window_size: i32,
    max_speech_duration: c_float,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxTenVadModelConfig {
    model: *const c_char,
    threshold: c_float,
    min_silence_duration: c_float,
    min_speech_duration: c_float,
    window_size: i32,
    max_speech_duration: c_float,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxVadModelConfig {
    silero_vad: SherpaOnnxSileroVadModelConfig,
    sample_rate: i32,
    num_threads: i32,
    provider: *const c_char,
    debug: i32,
    ten_vad: SherpaOnnxTenVadModelConfig,
}

#[repr(C)]
struct SherpaOnnxSpeechSegment {
    start: i64,
    samples: *mut c_float,
    n: i32,
}

enum SherpaOnnxVoiceActivityDetector {}

type FnCreateVad = unsafe extern "C" fn(
    *const SherpaOnnxVadModelConfig,
    c_float,
) -> *const SherpaOnnxVoiceActivityDetector;
type FnDestroyVad = unsafe extern "C" fn(*const SherpaOnnxVoiceActivityDetector);
type FnVadAcceptWaveform =
    unsafe extern "C" fn(*const SherpaOnnxVoiceActivityDetector, *const c_float, i32);
type FnVadEmpty = unsafe extern "C" fn(*const SherpaOnnxVoiceActivityDetector) -> c_int;
type FnVadDetected = unsafe extern "C" fn(*const SherpaOnnxVoiceActivityDetector) -> c_int;
type FnVadPop = unsafe extern "C" fn(*const SherpaOnnxVoiceActivityDetector);
type FnVadFront =
    unsafe extern "C" fn(*const SherpaOnnxVoiceActivityDetector) -> *const SherpaOnnxSpeechSegment;
type FnDestroySpeechSegment = unsafe extern "C" fn(*const SherpaOnnxSpeechSegment);
type FnVadFlush = unsafe extern "C" fn(*const SherpaOnnxVoiceActivityDetector);
type FnVadReset = unsafe extern "C" fn(*const SherpaOnnxVoiceActivityDetector);

/// 动态加载的 `sherpa-onnx-c-api.dll` 运行时句柄（供 Silero VAD v5 与 SenseVoice 轻量 CPU 识别共用）。
pub struct SherpaRuntime {
    /// 先按绝对路径加载同目录的新版 `onnxruntime.dll`，防止 Windows 11 优先抓到 System32 里的旧版 1.17.1
    _ort_lib: Library,
    lib: Library,
}

unsafe impl Send for SherpaRuntime {}
unsafe impl Sync for SherpaRuntime {}

impl SherpaRuntime {
    pub fn load(models_root: &Path) -> Result<Arc<Self>, String> {
        let ort_path = onnxruntime_dll(models_root);
        let dll_path = sherpa_c_api_dll(models_root);
        if !dll_path.exists() || !ort_path.exists() {
            return Err(format!(
                "未找到基础语音运行时（{}），请先在「模型管理」页下载语音识别模型",
                dll_path.display()
            ));
        }

        let ort_lib = unsafe { Library::new(&ort_path) }
            .map_err(|e| format!("加载新版 onnxruntime.dll 失败: {e}"))?;
        let lib = unsafe { Library::new(&dll_path) }
            .map_err(|e| format!("加载 sherpa-onnx-c-api.dll 失败: {e}"))?;
        Ok(Arc::new(Self {
            _ort_lib: ort_lib,
            lib,
        }))
    }
}

/// 神经网络 Silero VAD v5：底层高灵敏度人声活动爆发探测器（与动态自适应端点头协同工作）。
pub struct SileroVad {
    rt: Arc<SherpaRuntime>,
    handle: *const SherpaOnnxVoiceActivityDetector,
    pending: Vec<f32>,
}

unsafe impl Send for SileroVad {}

impl SileroVad {
    /// Silero VAD v5 在 16kHz 下的标准推理帧长：512 采样点（32ms）
    pub const WINDOW_SAMPLES: usize = 512;

    pub fn new(
        rt: Arc<SherpaRuntime>,
        models_root: &Path,
        sensitivity: VadSensitivity,
    ) -> Result<Self, String> {
        let vad_model = silero_vad_path(models_root);
        if !vad_model.exists() {
            return Err(format!(
                "未找到 Silero VAD 模型（{}），请先在「模型管理」页下载语音识别模型",
                vad_model.display()
            ));
        }

        let c_model = path_to_cstring(&vad_model)?;
        let c_provider = CString::new("cpu").unwrap();

        // Silero VAD 参数平衡（配合流水线 VAD 专用的 250Hz~3400Hz 人声带通预处理）：
        // - High 档兼顾歌曲唱腔、强 BGM 与低音量人声；
        // - Standard 档适合日常视频/播客/会议；
        // - NoiseResistant 档适合极高噪声环境严格防误触；
        // - max_speech_duration 放宽至 30s，长独白交由流水线能量谷底平滑切分，避免 VAD 重置丢词。
        let (threshold, min_silence, min_speech) = match sensitivity {
            VadSensitivity::High => (0.24, 0.36, 0.14),
            VadSensitivity::Standard => (0.36, 0.44, 0.18),
            VadSensitivity::NoiseResistant => (0.50, 0.52, 0.22),
        };

        let mut cfg: SherpaOnnxVadModelConfig = unsafe { std::mem::zeroed() };
        cfg.silero_vad.model = c_model.as_ptr();
        cfg.silero_vad.threshold = threshold;
        cfg.silero_vad.min_silence_duration = min_silence;
        cfg.silero_vad.min_speech_duration = min_speech;
        cfg.silero_vad.window_size = Self::WINDOW_SAMPLES as i32;
        cfg.silero_vad.max_speech_duration = 30.0;

        cfg.sample_rate = 16_000;
        cfg.num_threads = 1;
        cfg.provider = c_provider.as_ptr();
        cfg.debug = 0;

        let handle = unsafe {
            let create: Symbol<FnCreateVad> = rt
                .lib
                .get(b"SherpaOnnxCreateVoiceActivityDetector\0")
                .map_err(|e| format!("查找 SherpaOnnxCreateVoiceActivityDetector 失败: {e}"))?;
            create(&cfg, 30.0)
        };

        if handle.is_null() {
            return Err("初始化 Silero VAD v5 失败，请检查模型文件是否完整".into());
        }

        Ok(Self {
            rt,
            handle,
            pending: Vec::with_capacity(Self::WINDOW_SAMPLES * 4),
        })
    }

    pub fn push_f32(&mut self, samples: &[f32]) -> Vec<Vec<f32>> {
        self.pending.extend_from_slice(samples);
        unsafe {
            let accept: Symbol<FnVadAcceptWaveform> = self
                .rt
                .lib
                .get(b"SherpaOnnxVoiceActivityDetectorAcceptWaveform\0")
                .expect("missing AcceptWaveform");

            while self.pending.len() >= Self::WINDOW_SAMPLES {
                accept(
                    self.handle,
                    self.pending.as_ptr(),
                    Self::WINDOW_SAMPLES as i32,
                );
                self.pending.drain(..Self::WINDOW_SAMPLES);
            }
        }
        self.drain_segments()
    }

    pub fn is_speech_detected(&self) -> bool {
        unsafe {
            let detected: Symbol<FnVadDetected> = self
                .rt
                .lib
                .get(b"SherpaOnnxVoiceActivityDetectorDetected\0")
                .expect("missing Detected");
            detected(self.handle) != 0
        }
    }

    pub fn flush(&mut self) -> Vec<Vec<f32>> {
        self.pending.clear();
        unsafe {
            let flush_fn: Symbol<FnVadFlush> = self
                .rt
                .lib
                .get(b"SherpaOnnxVoiceActivityDetectorFlush\0")
                .expect("missing Flush");
            flush_fn(self.handle);
        }
        self.drain_segments()
    }

    pub fn reset(&mut self) {
        self.pending.clear();
        unsafe {
            let reset_fn: Symbol<FnVadReset> = self
                .rt
                .lib
                .get(b"SherpaOnnxVoiceActivityDetectorReset\0")
                .expect("missing Reset");
            reset_fn(self.handle);
        }
    }

    fn drain_segments(&self) -> Vec<Vec<f32>> {
        let mut out = Vec::new();
        unsafe {
            let is_empty: Symbol<FnVadEmpty> = self
                .rt
                .lib
                .get(b"SherpaOnnxVoiceActivityDetectorEmpty\0")
                .expect("missing Empty");
            let front: Symbol<FnVadFront> = self
                .rt
                .lib
                .get(b"SherpaOnnxVoiceActivityDetectorFront\0")
                .expect("missing Front");
            let pop: Symbol<FnVadPop> = self
                .rt
                .lib
                .get(b"SherpaOnnxVoiceActivityDetectorPop\0")
                .expect("missing Pop");
            let destroy_seg: Symbol<FnDestroySpeechSegment> = self
                .rt
                .lib
                .get(b"SherpaOnnxDestroySpeechSegment\0")
                .expect("missing DestroySpeechSegment");

            while is_empty(self.handle) == 0 {
                let seg_ptr = front(self.handle);
                if !seg_ptr.is_null() {
                    let seg = &*seg_ptr;
                    if !seg.samples.is_null() && seg.n > 0 {
                        let slice = std::slice::from_raw_parts(seg.samples, seg.n as usize);
                        out.push(slice.to_vec());
                    }
                    destroy_seg(seg_ptr);
                }
                pop(self.handle);
            }
        }
        out
    }
}

impl Drop for SileroVad {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                if let Ok(destroy) = self
                    .rt
                    .lib
                    .get::<FnDestroyVad>(b"SherpaOnnxDestroyVoiceActivityDetector\0")
                {
                    destroy(self.handle);
                }
            }
        }
    }
}

fn path_to_cstring(p: &Path) -> Result<CString, String> {
    let s = p.to_string_lossy();
    CString::new(s.as_ref()).map_err(|e| format!("路径包含非法空字节 ({}): {e}", p.display()))
}

// =========================================================================
// 与 sherpa-onnx v2.0.3 include/sherpa-onnx/c-api/c-api.h 严格字节对齐的 Offline ASR C ABI
// =========================================================================

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxFeatureConfig {
    sample_rate: i32,
    feature_dim: i32,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineTransducerModelConfig {
    encoder: *const c_char,
    decoder: *const c_char,
    joiner: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineParaformerModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineNemoEncDecCtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineWhisperModelConfig {
    encoder: *const c_char,
    decoder: *const c_char,
    language: *const c_char,
    task: *const c_char,
    tail_paddings: i32,
    enable_token_timestamps: i32,
    enable_segment_timestamps: i32,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineCanaryModelConfig {
    encoder: *const c_char,
    decoder: *const c_char,
    src_lang: *const c_char,
    tgt_lang: *const c_char,
    use_pnc: i32,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineCohereTranscribeModelConfig {
    encoder: *const c_char,
    decoder: *const c_char,
    language: *const c_char,
    use_punct: i32,
    use_itn: i32,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineFireRedAsrModelConfig {
    encoder: *const c_char,
    decoder: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineFireRedAsrCtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineMoonshineModelConfig {
    preprocessor: *const c_char,
    encoder: *const c_char,
    uncached_decoder: *const c_char,
    cached_decoder: *const c_char,
    merged_decoder: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineTdnnModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineLMConfig {
    model: *const c_char,
    scale: c_float,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineSenseVoiceModelConfig {
    model: *const c_char,
    language: *const c_char,
    use_itn: i32,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineDolphinModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineZipformerCtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineWenetCtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineOmnilingualAsrCtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineFunASRNanoModelConfig {
    encoder_adaptor: *const c_char,
    llm: *const c_char,
    embedding: *const c_char,
    tokenizer: *const c_char,
    system_prompt: *const c_char,
    user_prompt: *const c_char,
    max_new_tokens: i32,
    temperature: c_float,
    top_p: c_float,
    seed: i32,
    language: *const c_char,
    itn: i32,
    hotwords: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineQwen3ASRModelConfig {
    conv_frontend: *const c_char,
    encoder: *const c_char,
    decoder: *const c_char,
    tokenizer: *const c_char,
    max_total_len: i32,
    max_new_tokens: i32,
    temperature: c_float,
    top_p: c_float,
    seed: i32,
    hotwords: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineMedAsrCtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineModelConfig {
    transducer: SherpaOnnxOfflineTransducerModelConfig,
    paraformer: SherpaOnnxOfflineParaformerModelConfig,
    nemo_ctc: SherpaOnnxOfflineNemoEncDecCtcModelConfig,
    whisper: SherpaOnnxOfflineWhisperModelConfig,
    tdnn: SherpaOnnxOfflineTdnnModelConfig,
    tokens: *const c_char,
    num_threads: i32,
    debug: i32,
    provider: *const c_char,
    model_type: *const c_char,
    modeling_unit: *const c_char,
    bpe_vocab: *const c_char,
    telespeech_ctc: *const c_char,
    sense_voice: SherpaOnnxOfflineSenseVoiceModelConfig,
    moonshine: SherpaOnnxOfflineMoonshineModelConfig,
    fire_red_asr: SherpaOnnxOfflineFireRedAsrModelConfig,
    dolphin: SherpaOnnxOfflineDolphinModelConfig,
    zipformer_ctc: SherpaOnnxOfflineZipformerCtcModelConfig,
    canary: SherpaOnnxOfflineCanaryModelConfig,
    wenet_ctc: SherpaOnnxOfflineWenetCtcModelConfig,
    omnilingual: SherpaOnnxOfflineOmnilingualAsrCtcModelConfig,
    medasr: SherpaOnnxOfflineMedAsrCtcModelConfig,
    funasr_nano: SherpaOnnxOfflineFunASRNanoModelConfig,
    fire_red_asr_ctc: SherpaOnnxOfflineFireRedAsrCtcModelConfig,
    qwen3_asr: SherpaOnnxOfflineQwen3ASRModelConfig,
    cohere_transcribe: SherpaOnnxOfflineCohereTranscribeModelConfig,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxHomophoneReplacerConfig {
    dict_dir: *const c_char,
    lexicon: *const c_char,
    rule_fsts: *const c_char,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineCtcFstDecoderConfig {
    graph: *const c_char,
    max_active: i32,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct SherpaOnnxOfflineRecognizerConfig {
    feat_config: SherpaOnnxFeatureConfig,
    model_config: SherpaOnnxOfflineModelConfig,
    lm_config: SherpaOnnxOfflineLMConfig,
    decoding_method: *const c_char,
    max_active_paths: i32,
    hotwords_file: *const c_char,
    hotwords_score: c_float,
    rule_fsts: *const c_char,
    rule_fars: *const c_char,
    blank_penalty: c_float,
    hr: SherpaOnnxHomophoneReplacerConfig,
    ctc_fst_decoder_config: SherpaOnnxOfflineCtcFstDecoderConfig,
}

#[repr(C)]
struct SherpaOnnxOfflineRecognizerResult {
    text: *const c_char,
    timestamps: *mut c_float,
    count: i32,
    tokens: *const c_char,
    tokens_arr: *const *const c_char,
    json: *const c_char,
    lang: *const c_char,
    emotion: *const c_char,
    event: *const c_char,
    durations: *mut c_float,
    ys_log_probs: *mut c_float,
    segment_timestamps: *const c_float,
    segment_durations: *const c_float,
    segment_texts: *const c_char,
    segment_texts_arr: *const *const c_char,
    segment_count: i32,
}

enum SherpaOnnxOfflineRecognizer {}
enum SherpaOnnxOfflineStream {}

type FnCreateOfflineRecognizer =
    unsafe extern "C" fn(*const SherpaOnnxOfflineRecognizerConfig) -> *const SherpaOnnxOfflineRecognizer;
type FnDestroyOfflineRecognizer = unsafe extern "C" fn(*const SherpaOnnxOfflineRecognizer);
type FnCreateOfflineStream =
    unsafe extern "C" fn(*const SherpaOnnxOfflineRecognizer) -> *const SherpaOnnxOfflineStream;
type FnDestroyOfflineStream = unsafe extern "C" fn(*const SherpaOnnxOfflineStream);
type FnAcceptWaveformOffline =
    unsafe extern "C" fn(*const SherpaOnnxOfflineStream, i32, *const c_float, i32);
type FnDecodeOfflineStream =
    unsafe extern "C" fn(*const SherpaOnnxOfflineRecognizer, *const SherpaOnnxOfflineStream);
type FnGetOfflineStreamResult =
    unsafe extern "C" fn(*const SherpaOnnxOfflineStream) -> *const SherpaOnnxOfflineRecognizerResult;
type FnDestroyOfflineRecognizerResult =
    unsafe extern "C" fn(*const SherpaOnnxOfflineRecognizerResult);

/// 纯 CPU 轻量多语种语音识别器（阿里 SenseVoiceSmall INT8 ONNX，支持英/日/韩/中/粤）。
///
/// - 进程内直接通过 `sherpa-onnx-c-api.dll` 推理，零子进程、零 HTTP 序列化、零独显唤醒（RTX 独显保持休眠）
/// - 非自回归架构一次前向直接输出带标点完整句子，在桌面 CPU（3~4 线程）上单句耗时仅 ~40-75ms
pub struct SenseVoiceRecognizer {
    rt: Arc<SherpaRuntime>,
    handle: *const SherpaOnnxOfflineRecognizer,
    decode_lock: Mutex<()>,
}

unsafe impl Send for SenseVoiceRecognizer {}
unsafe impl Sync for SenseVoiceRecognizer {}

impl SenseVoiceRecognizer {
    pub fn new(
        rt: Arc<SherpaRuntime>,
        models_root: &Path,
        source_lang: &str,
    ) -> Result<Self, String> {
        let model_path = sense_voice_model_path(models_root);
        let tokens_path = sense_voice_tokens_path(models_root);
        if !model_path.exists() || !tokens_path.exists() {
            return Err(
                "尚未安装「SenseVoice 轻量多语种」语音模型，请先在「模型管理」页下载（约 230 MB）"
                    .into(),
            );
        }

        let lang = normalize_sense_voice_lang(source_lang);
        let threads = std::thread::available_parallelism()
            .map(|n| (n.get() / 4).clamp(2, 4))
            .unwrap_or(3);

        let c_model = path_to_cstring(&model_path)?;
        let c_tokens = path_to_cstring(&tokens_path)?;
        let c_lang = CString::new(lang).unwrap();
        let c_provider = CString::new("cpu").unwrap();
        let c_decoding = CString::new("greedy_search").unwrap();

        let mut cfg: SherpaOnnxOfflineRecognizerConfig = unsafe { std::mem::zeroed() };
        cfg.feat_config.sample_rate = 16_000;
        cfg.feat_config.feature_dim = 80;

        cfg.model_config.sense_voice.model = c_model.as_ptr();
        cfg.model_config.sense_voice.language = c_lang.as_ptr();
        cfg.model_config.sense_voice.use_itn = 1;
        cfg.model_config.tokens = c_tokens.as_ptr();
        cfg.model_config.num_threads = threads as i32;
        cfg.model_config.provider = c_provider.as_ptr();
        cfg.model_config.debug = 0;

        cfg.decoding_method = c_decoding.as_ptr();

        let handle = unsafe {
            let create: Symbol<FnCreateOfflineRecognizer> = rt
                .lib
                .get(b"SherpaOnnxCreateOfflineRecognizer\0")
                .map_err(|e| format!("查找 SherpaOnnxCreateOfflineRecognizer 失败: {e}"))?;
            create(&cfg)
        };

        if handle.is_null() {
            return Err("初始化 SenseVoice 轻量语音识别引擎失败，请检查模型文件是否完整".into());
        }

        tracing::info!(
            "SenseVoiceSmall (INT8 纯 CPU 静音模式, threads={}, lang={}) 已就绪",
            threads,
            lang
        );

        Ok(Self {
            rt,
            handle,
            decode_lock: Mutex::new(()),
        })
    }

    pub fn transcribe_sync(&self, samples: &[f32]) -> Result<String, String> {
        if samples.len() < 1600 {
            return Ok(String::new());
        }
        let _guard = self
            .decode_lock
            .lock()
            .map_err(|_| "SenseVoice 推理锁异常".to_string())?;

        unsafe {
            let create_stream: Symbol<FnCreateOfflineStream> = self
                .rt
                .lib
                .get(b"SherpaOnnxCreateOfflineStream\0")
                .map_err(|e| format!("查找 CreateOfflineStream 失败: {e}"))?;
            let accept_waveform: Symbol<FnAcceptWaveformOffline> = self
                .rt
                .lib
                .get(b"SherpaOnnxAcceptWaveformOffline\0")
                .map_err(|e| format!("查找 AcceptWaveformOffline 失败: {e}"))?;
            let decode_stream: Symbol<FnDecodeOfflineStream> = self
                .rt
                .lib
                .get(b"SherpaOnnxDecodeOfflineStream\0")
                .map_err(|e| format!("查找 DecodeOfflineStream 失败: {e}"))?;
            let get_result: Symbol<FnGetOfflineStreamResult> = self
                .rt
                .lib
                .get(b"SherpaOnnxGetOfflineStreamResult\0")
                .map_err(|e| format!("查找 GetOfflineStreamResult 失败: {e}"))?;
            let destroy_result: Symbol<FnDestroyOfflineRecognizerResult> = self
                .rt
                .lib
                .get(b"SherpaOnnxDestroyOfflineRecognizerResult\0")
                .map_err(|e| format!("查找 DestroyOfflineRecognizerResult 失败: {e}"))?;
            let destroy_stream: Symbol<FnDestroyOfflineStream> = self
                .rt
                .lib
                .get(b"SherpaOnnxDestroyOfflineStream\0")
                .map_err(|e| format!("查找 DestroyOfflineStream 失败: {e}"))?;

            let stream = create_stream(self.handle);
            if stream.is_null() {
                return Err("创建 SenseVoice 识别流失败".into());
            }

            accept_waveform(stream, 16_000, samples.as_ptr(), samples.len() as i32);
            decode_stream(self.handle, stream);

            let res_ptr = get_result(stream);
            let mut recognized = String::new();
            if !res_ptr.is_null() {
                let text_ptr = (*res_ptr).text;
                let event_ptr = (*res_ptr).event;
                let event_tag = if !event_ptr.is_null() {
                    CStr::from_ptr(event_ptr).to_string_lossy().into_owned()
                } else {
                    String::new()
                };
                if !text_ptr.is_null() {
                    let raw = CStr::from_ptr(text_ptr).to_string_lossy();
                    let cleaned = clean_subtitle_text(&raw);
                    if !cleaned.is_empty() && !should_drop_sense_voice_event(&event_tag, &cleaned) {
                        recognized = cleaned;
                    } else if !cleaned.is_empty() {
                        tracing::debug!(
                            "SenseVoice 过滤非人声事件 ({}): {}",
                            event_tag,
                            cleaned
                        );
                    }
                }
                destroy_result(res_ptr);
            }
            destroy_stream(stream);

            Ok(recognized)
        }
    }

    pub async fn transcribe_f32(self: &Arc<Self>, samples: &[f32]) -> Result<String, String> {
        if samples.len() < 1600 {
            return Ok(String::new());
        }
        let owned = samples.to_vec();
        let me = Arc::clone(self);
        tokio::task::spawn_blocking(move || me.transcribe_sync(&owned))
            .await
            .map_err(|e| format!("SenseVoice 推理任务异常: {e}"))?
    }
}

impl Drop for SenseVoiceRecognizer {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                if let Ok(destroy) = self
                    .rt
                    .lib
                    .get::<FnDestroyOfflineRecognizer>(b"SherpaOnnxDestroyOfflineRecognizer\0")
                {
                    destroy(self.handle);
                }
            }
        }
    }
}

fn normalize_sense_voice_lang(raw: &str) -> &'static str {
    let trimmed = raw.trim().to_ascii_lowercase();
    let main = trimmed.split(['-', '_']).next().unwrap_or("auto");
    match main {
        "en" => "en",
        "ja" | "jp" => "ja",
        "ko" | "kr" => "ko",
        "zh" => "zh",
        "yue" => "yue",
        _ => "auto",
    }
}

/// 结合 SenseVoice 原生音频事件标签（AED）过滤纯伴奏/鼓点/掌声/笑声触发的幻觉词：
/// - 歌曲歌词全程伴随伴奏，SenseVoice 常标为 `<|BGM|>`，因此对 `<|BGM|>` 仅拦截伴奏幻觉黑名单
///   或单字/单词碎杂音（<= 1 单元），完整短歌词（如 "Hold me close" / "君が好き"）一律放行；
/// - 纯音效事件（掌声/笑声/哭声/咳嗽）则保持更严格的 <= 3 单元过滤。
fn should_drop_sense_voice_event(event_tag: &str, cleaned_text: &str) -> bool {
    let norm = event_tag
        .trim()
        .trim_start_matches("<|")
        .trim_end_matches("|>")
        .trim()
        .to_ascii_lowercase();
    let is_bgm_event = matches!(norm.as_str(), "bgm" | "music");
    let is_sfx_event = matches!(
        norm.as_str(),
        "applause" | "laughter" | "crying" | "sneeze" | "cough"
    );
    if !is_bgm_event && !is_sfx_event {
        return false;
    }
    if is_soft_bgm_hallucination(cleaned_text) {
        return true;
    }
    let east_asian = cleaned_text
        .chars()
        .filter(|&c| ('\u{4E00}'..='\u{9FFF}').contains(&c) || is_kana_or_hangul(c))
        .count();
    let spaced_words = cleaned_text
        .split_whitespace()
        .filter(|w| {
            w.chars().any(|c| {
                c.is_alphanumeric()
                    && !('\u{4E00}'..='\u{9FFF}').contains(&c)
                    && !is_kana_or_hangul(c)
            })
        })
        .count();
    let units = east_asian + spaced_words;
    if is_bgm_event {
        units <= 1
    } else {
        units <= 3
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_sense_voice_supported_languages() {
        assert_eq!(normalize_sense_voice_lang("auto"), "auto");
        assert_eq!(normalize_sense_voice_lang("en-US"), "en");
        assert_eq!(normalize_sense_voice_lang("ja"), "ja");
        assert_eq!(normalize_sense_voice_lang("ko"), "ko");
        assert_eq!(normalize_sense_voice_lang("yue"), "yue");
        assert_eq!(normalize_sense_voice_lang("fr"), "auto");
    }

    #[test]
    fn sense_voice_event_filter_blocks_bgm_hallucinations_but_keeps_speech() {
        assert!(should_drop_sense_voice_event("<|BGM|>", "Thank you."));
        assert!(should_drop_sense_voice_event("<|BGM|>", "You."));
        assert!(should_drop_sense_voice_event("<|BGM|>", "的"));
        assert!(should_drop_sense_voice_event("<|Applause|>", "谢谢"));
        assert!(!should_drop_sense_voice_event("<|Speech|>", "Thank you."));
        // 短歌词即使带 <|BGM|> 标签也应放行，不再大段漏词
        assert!(!should_drop_sense_voice_event("<|BGM|>", "Hold me close tonight"));
        assert!(!should_drop_sense_voice_event("<|BGM|>", "君が好きだ"));
        assert!(!should_drop_sense_voice_event(
            "<|BGM|>",
            "I think we should go back to the office right now."
        ));
    }

    #[test]
    fn resolves_all_offline_asr_symbols_from_sherpa_dll_if_present() {
        let root = std::path::PathBuf::from(r"E:\real_time_translation\models");
        if !sherpa_c_api_dll(&root).exists() {
            return;
        }
        let rt = SherpaRuntime::load(&root).expect("load sherpa-onnx-c-api.dll");
        unsafe {
            rt.lib
                .get::<FnCreateOfflineRecognizer>(b"SherpaOnnxCreateOfflineRecognizer\0")
                .expect("SherpaOnnxCreateOfflineRecognizer");
            rt.lib
                .get::<FnDestroyOfflineRecognizer>(b"SherpaOnnxDestroyOfflineRecognizer\0")
                .expect("SherpaOnnxDestroyOfflineRecognizer");
            rt.lib
                .get::<FnCreateOfflineStream>(b"SherpaOnnxCreateOfflineStream\0")
                .expect("SherpaOnnxCreateOfflineStream");
            rt.lib
                .get::<FnDestroyOfflineStream>(b"SherpaOnnxDestroyOfflineStream\0")
                .expect("SherpaOnnxDestroyOfflineStream");
            rt.lib
                .get::<FnAcceptWaveformOffline>(b"SherpaOnnxAcceptWaveformOffline\0")
                .expect("SherpaOnnxAcceptWaveformOffline");
            rt.lib
                .get::<FnDecodeOfflineStream>(b"SherpaOnnxDecodeOfflineStream\0")
                .expect("SherpaOnnxDecodeOfflineStream");
            rt.lib
                .get::<FnGetOfflineStreamResult>(b"SherpaOnnxGetOfflineStreamResult\0")
                .expect("SherpaOnnxGetOfflineStreamResult");
            rt.lib
                .get::<FnDestroyOfflineRecognizerResult>(
                    b"SherpaOnnxDestroyOfflineRecognizerResult\0",
                )
                .expect("SherpaOnnxDestroyOfflineRecognizerResult");
        }
    }
}
