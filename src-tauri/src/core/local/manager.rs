use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant};

use bzip2::read::BzDecoder;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tar::Archive;
use tracing::{info, warn};

pub const PKG_ASR_SENSE_VOICE: &str = "asr_sense_voice";
pub const PKG_ASR_WHISPER_TURBO: &str = "asr_whisper_turbo";
pub const PKG_TRANSLATOR_QWEN: &str = "translator_qwen";
pub const PKG_OCR_PPOCR: &str = "ocr_ppocr";
pub const PKG_DICT_ECDICT: &str = "dict_ecdict";

const URL_ECDICT_SQLITE_FULL: &str =
    "https://github.com/skywind3000/ECDICT/releases/download/1.0.28/ecdict-sqlite-28.zip";

const URL_SHERPA_RUNTIME: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.3/sherpa-onnx-v2.0.3-win-x64-shared-MT-Release-no-tts.tar.bz2";
const URL_SILERO_VAD_V5: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad_v5.onnx";

const URL_SENSE_VOICE_MODEL_HF_MIRROR: &str = "https://hf-mirror.com/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/main/model.int8.onnx";
const URL_SENSE_VOICE_MODEL_MODELSCOPE: &str = "https://www.modelscope.cn/api/v1/models/pengzhendong/sherpa-onnx-sense-voice-zh-en-ja-ko-yue/repo?Revision=master&FilePath=model.int8.onnx";
const URL_SENSE_VOICE_MODEL_HF: &str = "https://huggingface.co/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/main/model.int8.onnx";

const URL_SENSE_VOICE_TOKENS_HF_MIRROR: &str = "https://hf-mirror.com/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/main/tokens.txt";
const URL_SENSE_VOICE_TOKENS_MODELSCOPE: &str = "https://www.modelscope.cn/api/v1/models/pengzhendong/sherpa-onnx-sense-voice-zh-en-ja-ko-yue/repo?Revision=master&FilePath=tokens.txt";
const URL_SENSE_VOICE_TOKENS_HF: &str = "https://huggingface.co/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/main/tokens.txt";

const URL_WHISPER_RUNTIME_CUDA: &str = "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-win-cuda-12.4.0-x64.zip";
const URL_WHISPER_RUNTIME_CPU: &str = "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-blas-bin-x64.zip";
const URL_WHISPER_TURBO_GGML_PRIMARY: &str = "https://hf-mirror.com/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin";
const URL_WHISPER_TURBO_GGML_FALLBACK: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin";

const URL_LLAMA_VULKAN: &str = "https://github.com/ggml-org/llama.cpp/releases/download/b12900/llama-b12900-bin-win-vulkan-x64.zip";
const URL_QWEN25_GGUF_PRIMARY: &str = "https://www.modelscope.cn/api/v1/models/Qwen/Qwen2.5-1.5B-Instruct-GGUF/repo?Revision=master&FilePath=qwen2.5-1.5b-instruct-q4_k_m.gguf";
const URL_QWEN25_GGUF_FALLBACK: &str = "https://huggingface.co/Qwen/Qwen2.5-1.5B-Instruct-GGUF/resolve/main/qwen2.5-1.5b-instruct-q4_k_m.gguf";

const URL_PPOCR_DET_PRIMARY: &str = "https://www.modelscope.cn/api/v1/models/RapidAI/RapidOCR/repo?Revision=master&FilePath=onnx/PP-OCRv4/det/ch_PP-OCRv4_det_mobile.onnx";
const URL_PPOCR_DET_FALLBACK: &str = "https://huggingface.co/SWHL/RapidOCR/resolve/main/PP-OCRv4/ch_PP-OCRv4_det_infer.onnx";
const URL_PPOCR_REC_PRIMARY: &str = "https://www.modelscope.cn/api/v1/models/RapidAI/RapidOCR/repo?Revision=master&FilePath=onnx/PP-OCRv4/rec/ch_PP-OCRv4_rec_mobile.onnx";
const URL_PPOCR_REC_FALLBACK: &str = "https://huggingface.co/SWHL/RapidOCR/resolve/main/PP-OCRv4/ch_PP-OCRv4_rec_infer.onnx";
const URL_PPOCR_KEYS_PRIMARY: &str = "https://www.modelscope.cn/api/v1/models/RapidAI/RapidOCR/repo?Revision=master&FilePath=paddle/PP-OCRv4/rec/ch_PP-OCRv4_rec_mobile/ppocr_keys_v1.txt";
const URL_PPOCR_KEYS_FALLBACK: &str = "https://raw.githubusercontent.com/PaddlePaddle/PaddleOCR/main/ppocr/utils/ppocr_keys_v1.txt";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelPackageStatus {
    pub id: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub size_label: String,
    pub required: bool,
    pub installed: bool,
    pub local_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadProgressEvent {
    pub package_id: String,
    pub stage: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub percent: f32,
}

static CUSTOM_MODELS_ROOT: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();
static BUNDLED_MODELS_ROOT: OnceLock<PathBuf> = OnceLock::new();
static FALLBACK_WRITABLE_MODELS_ROOT: OnceLock<PathBuf> = OnceLock::new();
static AUTO_MODELS_ROOT: OnceLock<PathBuf> = OnceLock::new();

/// 在应用启动阶段注入：
/// - `bundled_root`：安装包预置的只读/共享基础资源目录（`<resource_dir>/models`）
/// - `fallback_writable_root`：当安装目录不可写时（例如 `Program Files`）的兜底可写模型目录
pub fn init_app_model_dirs(
    bundled_root: Option<PathBuf>,
    fallback_writable_root: Option<PathBuf>,
) {
    if let Some(dir) = bundled_root {
        let _ = BUNDLED_MODELS_ROOT.set(dir);
    }
    if let Some(dir) = fallback_writable_root {
        let _ = FALLBACK_WRITABLE_MODELS_ROOT.set(dir);
    }
}

/// 探测目标目录（或其最近已存在祖先目录）是否具备普通用户写权限。
pub fn is_dir_writable(dir: &Path) -> bool {
    let mut probe_parent = dir;
    while !probe_parent.exists() {
        match probe_parent.parent() {
            Some(p) => probe_parent = p,
            None => return false,
        }
    }
    let probe_file = probe_parent.join(format!(".litekit_probe_{}", std::process::id()));
    match File::create(&probe_file) {
        Ok(_) => {
            let _ = fs::remove_file(&probe_file);
            true
        }
        Err(_) => false,
    }
}

/// cargo 在 `target/` 下写入的缓存目录标记签名（<https://bford.info/cachedir/>）。
const CACHEDIR_SIGNATURE: &str = "Signature: 8a477f597d28d172789f06886806bc55";

/// 判断 `dir` 自身或其任意祖先是否位于 cargo 构建缓存（`target/`）之内。
///
/// 构建缓存随时可能被 `cargo clean` 清空，因此绝不能把用户数据（模型、截图）落进去。
pub fn is_under_build_cache(dir: &Path) -> bool {
    let mut cur = Some(dir);
    while let Some(path) = cur {
        if is_cargo_cache_dir(path) {
            return true;
        }
        cur = path.parent();
    }
    false
}

/// 只认 cargo 写入的签名内容，避免用户目录里恰好有个同名文件造成误判。
fn is_cargo_cache_dir(dir: &Path) -> bool {
    fs::read_to_string(dir.join("CACHEDIR.TAG"))
        .map(|content| content.starts_with(CACHEDIR_SIGNATURE))
        .unwrap_or(false)
}

/// 优先从主模型目录查找预置基础资产，找不到时透明回退到安装包内置的 `resources/models`。
fn resolve_asset_with_bundled(root: &Path, rel: &[&str]) -> PathBuf {
    let mut primary = root.to_path_buf();
    for seg in rel {
        primary.push(seg);
    }
    if primary.exists() {
        return primary;
    }
    if let Some(bundled) = BUNDLED_MODELS_ROOT.get() {
        let mut fallback = bundled.clone();
        for seg in rel {
            fallback.push(seg);
        }
        if fallback.exists() {
            return fallback;
        }
    }
    primary
}

fn github_urls_with_mirrors(raw_github_url: &str) -> Vec<String> {
    vec![
        format!("https://ghfast.top/{raw_github_url}"),
        format!("https://gh-proxy.com/{raw_github_url}"),
        raw_github_url.to_string(),
    ]
}

/// 设置或清除用户自定义的本地模型根目录（实时生效，无需重启）。
pub fn set_custom_models_root(custom: Option<&str>) {
    let lock = CUSTOM_MODELS_ROOT.get_or_init(|| RwLock::new(None));
    if let Ok(mut guard) = lock.write() {
        *guard = custom
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
    }
}

/// 定位可写本地模型根目录：
/// 1. 优先使用用户自定义目录（`settings.models_dir`）；
/// 2. 否则放在「程序数据根目录」下的 `models/`（见 [`preferred_data_root`]）：
///    发行版即安装目录，开发态即仓库根目录——都在程序所在盘，不占用 C 盘，
///    开发态还会自动避开 `target/`，避免模型被 `cargo clean` 清掉；
/// 3. 上述目录都不可写时，才回退到用户数据目录。
pub fn resolve_models_root() -> PathBuf {
    if let Some(lock) = CUSTOM_MODELS_ROOT.get() {
        if let Ok(guard) = lock.read() {
            if let Some(ref custom) = *guard {
                return custom.clone();
            }
        }
    }
    AUTO_MODELS_ROOT
        .get_or_init(|| {
            let candidate = preferred_data_root().join("models");
            if fs::create_dir_all(&candidate).is_ok() || candidate.is_dir() {
                return candidate;
            }
            if let Some(fallback) = FALLBACK_WRITABLE_MODELS_ROOT.get() {
                let _ = fs::create_dir_all(fallback);
                return fallback.clone();
            }
            PathBuf::from("models")
        })
        .clone()
}

/// 程序数据根目录（模型、截图、录屏都挂在这里）：优先 exe 所在盘，保持
/// 「不占用 C 盘」的既有策略；开发态（exe 位于 cargo 构建缓存内）退到构建目录
/// 之外的仓库根目录；exe 目录不可写（如装在 `C:\Program Files`）时才回退用户数据目录。
pub fn preferred_data_root() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let root = if is_under_build_cache(dir) {
                dev_workspace_root(dir).unwrap_or_else(|| dir.to_path_buf())
            } else {
                dir.to_path_buf()
            };
            if is_dir_writable(&root) {
                return root;
            }
        }
    }
    if let Some(models_root) = FALLBACK_WRITABLE_MODELS_ROOT.get() {
        if let Some(parent) = models_root.parent() {
            return parent.to_path_buf();
        }
    }
    PathBuf::from(".")
}

/// 用户数据目录下的默认可写模型根（`init_app_model_dirs` 之前返回 `None`）。
pub fn fallback_writable_models_root() -> Option<PathBuf> {
    FALLBACK_WRITABLE_MODELS_ROOT.get().cloned()
}

/// 开发态：从 `<crate>/target/<profile>` 回退到仓库根目录。
/// `target` 的父目录是 crate 目录（含 `Cargo.toml`），再上一层含 `src-tauri`
/// 或 `.git` 即仓库根；都不匹配时退到 crate 目录本身。
fn dev_workspace_root(exe_dir: &Path) -> Option<PathBuf> {
    let cache_dir = nearest_build_cache_root(exe_dir)?;
    let crate_dir = cache_dir.parent()?;
    if !crate_dir.join("Cargo.toml").exists() {
        return Some(crate_dir.to_path_buf());
    }
    if let Some(parent) = crate_dir.parent() {
        if parent.join(".git").exists() || parent.join("src-tauri").exists() {
            return Some(parent.to_path_buf());
        }
    }
    Some(crate_dir.to_path_buf())
}

/// 向上找到最近的 cargo 构建缓存根（即含 `CACHEDIR.TAG` 的那一级，通常是 `target/`）。
fn nearest_build_cache_root(start: &Path) -> Option<PathBuf> {
    let mut cur = Some(start);
    while let Some(path) = cur {
        if is_cargo_cache_dir(path) {
            return Some(path.to_path_buf());
        }
        cur = path.parent();
    }
    None
}

/// 旧版本会把模型下载到 `target/*/models`（开发态）或安装目录里可被构建流程覆盖的位置。
/// 新的模型根固定在「程序数据根目录/models」后，首次启动把旧目录里已下载的模型搬运过来，
/// 避免用户重新下载 200 MB ~ 1 GB 的模型。返回被迁移的旧目录（未迁移则为 `None`）。
pub fn migrate_legacy_models_if_needed() -> Option<PathBuf> {
    let target = resolve_models_root();
    if models_root_has_content(&target) {
        return None;
    }
    let legacy = find_legacy_models_root(&target)?;
    match move_model_entries(&legacy, &target) {
        Ok(moved) if !moved.is_empty() => {
            info!(
                "已把 {} 项模型从 {} 迁移到 {}",
                moved.len(),
                legacy.display(),
                target.display()
            );
            Some(legacy)
        }
        Ok(_) => None,
        Err(error) => {
            warn!("模型目录迁移失败（可在设置里手动指定模型目录）: {error}");
            None
        }
    }
}

/// `asr` / `dict` / `translator` 任一子目录下有内容，即视为「已装有模型」。
fn models_root_has_content(dir: &Path) -> bool {
    ["asr", "dict", "translator"].iter().any(|sub| {
        let path = dir.join(sub);
        path.is_dir()
            && fs::read_dir(&path)
                .map(|mut entries| entries.next().is_some())
                .unwrap_or(false)
    })
}

/// 复用旧版「从 exe 向上找 `models/`」的规则定位历史模型目录（含构建缓存内的目录）。
fn find_legacy_models_root(target: &Path) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let mut cur = exe.parent();
    for _ in 0..6 {
        let dir = cur?;
        let candidate = dir.join("models");
        if candidate != target && models_root_has_content(&candidate) {
            return Some(candidate);
        }
        cur = dir.parent();
    }
    None
}

/// 把旧根下的顶层条目搬到新根；已存在同名目录的条目跳过，`tmp/` 属于临时下载残留不参与迁移。
fn move_model_entries(src_root: &Path, dst_root: &Path) -> Result<Vec<String>, String> {
    fs::create_dir_all(dst_root).map_err(|e| format!("创建模型目录失败: {e}"))?;
    let mut moved = Vec::new();
    let entries = fs::read_dir(src_root).map_err(|e| format!("读取旧模型目录失败: {e}"))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("读取旧模型条目失败: {e}"))?;
        let name = entry.file_name();
        if name.to_string_lossy() == "tmp" {
            continue;
        }
        let src = entry.path();
        let dst = dst_root.join(&name);
        if dst.exists() {
            continue;
        }
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            move_dir(&src, &dst)?;
        } else {
            fs::copy(&src, &dst).map_err(|e| format!("复制模型文件失败: {e}"))?;
            let _ = fs::remove_file(&src);
        }
        moved.push(name.to_string_lossy().into_owned());
    }
    // 旧目录搬空后就删掉，避免留下空壳
    let _ = fs::remove_dir(src_root);
    Ok(moved)
}

fn move_dir(src: &Path, dst: &Path) -> Result<(), String> {
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    // 跨卷时先完整复制到临时名，再原子改名落位，最后删除源目录，
    // 避免中途中断后把半截数据当成完整模型加载。
    let name = dst
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("models");
    let tmp = dst.with_file_name(format!(".{name}.migrating"));
    let _ = fs::remove_dir_all(&tmp);
    copy_dir_all(src, &tmp)?;
    fs::rename(&tmp, dst).map_err(|e| format!("落盘迁移目录失败: {e}"))?;
    fs::remove_dir_all(src).map_err(|e| format!("清理旧模型目录失败: {e}"))?;
    Ok(())
}

fn copy_dir_all(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("创建目录 {} 失败: {e}", dst.display()))?;
    for entry in fs::read_dir(src).map_err(|e| format!("读取目录 {} 失败: {e}", src.display()))? {
        let entry = entry.map_err(|e| format!("读取目录项失败: {e}"))?;
        let file_type = entry.file_type().map_err(|e| format!("读取文件类型失败: {e}"))?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_all(&from, &to)?;
        } else if file_type.is_file() {
            fs::copy(&from, &to).map_err(|e| format!("复制 {} 失败: {e}", from.display()))?;
        }
    }
    Ok(())
}

pub fn sherpa_lib_dir(root: &Path) -> PathBuf {
    root.join("runtime").join("sherpa").join("lib")
}

pub fn sherpa_c_api_dll(root: &Path) -> PathBuf {
    resolve_asset_with_bundled(root, &["runtime", "sherpa", "lib", "sherpa-onnx-c-api.dll"])
}

pub fn onnxruntime_dll(root: &Path) -> PathBuf {
    resolve_asset_with_bundled(root, &["runtime", "sherpa", "lib", "onnxruntime.dll"])
}

pub fn silero_vad_path(root: &Path) -> PathBuf {
    resolve_asset_with_bundled(root, &["vad", "silero_vad_v5.onnx"])
}

pub fn sense_voice_dir(root: &Path) -> PathBuf {
    root.join("asr").join("sense-voice")
}

pub fn sense_voice_model_path(root: &Path) -> PathBuf {
    sense_voice_dir(root).join("model.int8.onnx")
}

pub fn sense_voice_tokens_path(root: &Path) -> PathBuf {
    sense_voice_dir(root).join("tokens.txt")
}

pub fn whisper_turbo_dir(root: &Path) -> PathBuf {
    root.join("asr").join("whisper-turbo")
}

pub fn whisper_runtime_dir(root: &Path) -> PathBuf {
    root.join("runtime").join("whisper")
}

pub fn whisper_server_exe(root: &Path) -> PathBuf {
    whisper_runtime_dir(root).join("whisper-server.exe")
}

pub fn whisper_ggml_path(root: &Path) -> PathBuf {
    whisper_turbo_dir(root).join("ggml-large-v3-turbo-q5_0.bin")
}

pub fn has_legacy_whisper_onnx(root: &Path) -> bool {
    whisper_turbo_dir(root)
        .join("turbo-encoder.int8.onnx")
        .exists()
}

pub fn has_nvidia_cuda_driver() -> bool {
    Path::new(r"C:\Windows\System32\nvcuda.dll").exists()
        || Path::new(r"C:\Windows\SysWOW64\nvcuda.dll").exists()
}

pub fn llama_runtime_dir(root: &Path) -> PathBuf {
    root.join("runtime").join("llama")
}

pub fn llama_server_exe(root: &Path) -> PathBuf {
    llama_runtime_dir(root).join("llama-server.exe")
}

pub fn qwen25_dir(root: &Path) -> PathBuf {
    root.join("translator").join("qwen2.5-1.5b")
}

pub fn qwen25_gguf_path(root: &Path) -> PathBuf {
    qwen25_dir(root).join("qwen2.5-1.5b-instruct-q4_k_m.gguf")
}

pub fn ocr_ppocr_dir(root: &Path) -> PathBuf {
    let primary = root.join("ocr").join("ppocr-v4");
    if primary.join("det.onnx").exists()
        && primary.join("rec.onnx").exists()
        && primary.join("keys.txt").exists()
    {
        return primary;
    }
    if let Some(bundled) = BUNDLED_MODELS_ROOT.get() {
        let fallback = bundled.join("ocr").join("ppocr-v4");
        if fallback.join("det.onnx").exists()
            && fallback.join("rec.onnx").exists()
            && fallback.join("keys.txt").exists()
        {
            return fallback;
        }
    }
    primary
}

pub fn dict_ecdict_dir(root: &Path) -> PathBuf {
    root.join("dict")
}

pub fn dict_ecdict_db_path(root: &Path) -> PathBuf {
    let dir = dict_ecdict_dir(root);
    let stardict = dir.join("stardict.db");
    if stardict.exists() {
        return stardict;
    }
    let ecdict = dir.join("ecdict.db");
    if ecdict.exists() {
        return ecdict;
    }
    stardict
}

pub fn is_ecdict_installed(root: &Path) -> bool {
    let p = dict_ecdict_db_path(root);
    p.exists() && fs::metadata(&p).map(|m| m.len() > 1024 * 1024).unwrap_or(false)
}

pub fn is_sherpa_runtime_ready(root: &Path) -> bool {
    sherpa_c_api_dll(root).exists()
        && onnxruntime_dll(root).exists()
        && silero_vad_path(root).exists()
}

pub fn is_sense_voice_installed(root: &Path) -> bool {
    is_sherpa_runtime_ready(root)
        && sense_voice_model_path(root).exists()
        && sense_voice_tokens_path(root).exists()
}

pub fn is_whisper_turbo_installed(root: &Path) -> bool {
    is_sherpa_runtime_ready(root)
        && whisper_server_exe(root).exists()
        && whisper_ggml_path(root).exists()
}

pub fn is_qwen_installed(root: &Path) -> bool {
    llama_server_exe(root).exists() && qwen25_gguf_path(root).exists()
}

pub fn is_ocr_installed(root: &Path) -> bool {
    let d = ocr_ppocr_dir(root);
    onnxruntime_dll(root).exists()
        && d.join("det.onnx").exists()
        && d.join("rec.onnx").exists()
        && d.join("keys.txt").exists()
}

pub fn list_model_packages() -> Vec<ModelPackageStatus> {
    let root = resolve_models_root();
    vec![
        ModelPackageStatus {
            id: PKG_ASR_SENSE_VOICE.into(),
            name: "SenseVoice".into(),
            category: "asr".into(),
            description: "中/英/日/韩/粤 · CPU".into(),
            size_label: "230 MB".into(),
            required: false,
            installed: is_sense_voice_installed(&root),
            local_path: sense_voice_dir(&root).display().to_string(),
        },
        ModelPackageStatus {
            id: PKG_ASR_WHISPER_TURBO.into(),
            name: "Whisper Turbo".into(),
            category: "asr".into(),
            description: if has_nvidia_cuda_driver() {
                "99 语种 · CUDA / CPU".into()
            } else {
                "99 语种 · CPU".into()
            },
            size_label: if has_nvidia_cuda_driver() {
                "1.3 GB".into()
            } else {
                "595 MB".into()
            },
            required: false,
            installed: is_whisper_turbo_installed(&root),
            local_path: whisper_turbo_dir(&root).display().to_string(),
        },
        ModelPackageStatus {
            id: PKG_TRANSLATOR_QWEN.into(),
            name: "Qwen2.5-1.5B".into(),
            category: "translator".into(),
            description: "多语种离线 · 本地模型".into(),
            size_label: "1.06 GB".into(),
            required: false,
            installed: is_qwen_installed(&root),
            local_path: qwen25_dir(&root).display().to_string(),
        },
        ModelPackageStatus {
            id: PKG_OCR_PPOCR.into(),
            name: "PP-OCRv4 离线识字".into(),
            category: "ocr".into(),
            description: "中英文字 / 画面硬字幕".into(),
            size_label: "15 MB".into(),
            required: false,
            installed: is_ocr_installed(&root),
            local_path: ocr_ppocr_dir(&root).display().to_string(),
        },
        ModelPackageStatus {
            id: PKG_DICT_ECDICT.into(),
            name: "ECDICT 全量离线词库".into(),
            category: "dict".into(),
            description: "77 万英汉词条 · 音标考纲词态".into(),
            size_label: "80 MB".into(),
            required: false,
            installed: is_ecdict_installed(&root),
            local_path: dict_ecdict_dir(&root).display().to_string(),
        },
    ]
}

pub fn remove_model_package(package_id: &str) -> Result<(), String> {
    let root = resolve_models_root();
    match package_id {
        PKG_ASR_SENSE_VOICE => {
            let _ = fs::remove_dir_all(sense_voice_dir(&root));
            Ok(())
        }
        PKG_ASR_WHISPER_TURBO => {
            let _ = fs::remove_dir_all(whisper_turbo_dir(&root));
            let _ = fs::remove_dir_all(whisper_runtime_dir(&root));
            Ok(())
        }
        PKG_TRANSLATOR_QWEN => {
            let _ = fs::remove_dir_all(qwen25_dir(&root));
            let _ = fs::remove_dir_all(llama_runtime_dir(&root));
            Ok(())
        }
        PKG_OCR_PPOCR => {
            let writable_dir = root.join("ocr").join("ppocr-v4");
            if writable_dir.exists() {
                let _ = fs::remove_dir_all(&writable_dir);
            }
            if is_ocr_installed(&root) {
                return Err("内置 PP-OCRv4 识字模型位于只读安装目录，无需手动删除".into());
            }
            Ok(())
        }
        PKG_DICT_ECDICT => {
            let _ = fs::remove_dir_all(dict_ecdict_dir(&root));
            Ok(())
        }
        _ => Err(format!("未知模型包 ID: {package_id}")),
    }
}

async fn ensure_sherpa_runtime_and_vad<F>(
    root: &Path,
    tmp_dir: &Path,
    package_id: &str,
    on_progress: &F,
) -> Result<(), String>
where
    F: Fn(DownloadProgressEvent),
{
    if !sherpa_c_api_dll(root).exists() || !onnxruntime_dll(root).exists() {
        let archive = tmp_dir.join("sherpa-runtime.tar.bz2");
        let urls = github_urls_with_mirrors(URL_SHERPA_RUNTIME);
        let url_refs: Vec<&str> = urls.iter().map(String::as_str).collect();
        download_file_with_fallback(
            &url_refs,
            &archive,
            package_id,
            "正在下载语音与 ONNX 基础运行时",
            on_progress,
        )
        .await?;
        on_progress(DownloadProgressEvent {
            package_id: package_id.into(),
            stage: "正在解压基础运行时...".into(),
            downloaded_bytes: 0,
            total_bytes: 0,
            percent: 99.0,
        });
        let dst = root.join("runtime").join("sherpa");
        extract_tar_bz2_strip1(&archive, &dst)?;
        let _ = fs::remove_file(&archive);
    }

    if !silero_vad_path(root).exists() {
        let urls = github_urls_with_mirrors(URL_SILERO_VAD_V5);
        let url_refs: Vec<&str> = urls.iter().map(String::as_str).collect();
        download_file_with_fallback(
            &url_refs,
            &silero_vad_path(root),
            package_id,
            "正在下载 Silero VAD v5 神经网络",
            on_progress,
        )
        .await?;
    }
    Ok(())
}

pub async fn download_model_package<F>(package_id: &str, on_progress: F) -> Result<(), String>
where
    F: Fn(DownloadProgressEvent) + Send + Sync + 'static,
{
    let root = resolve_models_root();
    let tmp_dir = root.join("tmp");
    fs::create_dir_all(&tmp_dir).map_err(|e| format!("创建临时目录失败: {e}"))?;

    match package_id {
        PKG_ASR_SENSE_VOICE => {
            ensure_sherpa_runtime_and_vad(&root, &tmp_dir, package_id, &on_progress).await?;
            let dir = sense_voice_dir(&root);
            fs::create_dir_all(&dir)
                .map_err(|e| format!("创建 SenseVoice 模型目录失败: {e}"))?;
            if !sense_voice_model_path(&root).exists() {
                download_file_with_fallback(
                    &[
                        URL_SENSE_VOICE_MODEL_HF_MIRROR,
                        URL_SENSE_VOICE_MODEL_MODELSCOPE,
                        URL_SENSE_VOICE_MODEL_HF,
                    ],
                    &sense_voice_model_path(&root),
                    package_id,
                    "正在下载 SenseVoice 轻量多语种模型 (1/2)",
                    &on_progress,
                )
                .await?;
            }
            if !sense_voice_tokens_path(&root).exists() {
                download_file_with_fallback(
                    &[
                        URL_SENSE_VOICE_TOKENS_HF_MIRROR,
                        URL_SENSE_VOICE_TOKENS_MODELSCOPE,
                        URL_SENSE_VOICE_TOKENS_HF,
                    ],
                    &sense_voice_tokens_path(&root),
                    package_id,
                    "正在下载 SenseVoice 词表文件 (2/2)",
                    &on_progress,
                )
                .await?;
            }
        }
        PKG_ASR_WHISPER_TURBO => {
            ensure_sherpa_runtime_and_vad(&root, &tmp_dir, package_id, &on_progress).await?;
            if !whisper_server_exe(&root).exists() {
                let use_cuda = has_nvidia_cuda_driver();
                let (runtime_url, stage_label, zip_name) = if use_cuda {
                    (
                        URL_WHISPER_RUNTIME_CUDA,
                        "正在下载 whisper.cpp CUDA GPU 运行时 (1/2)",
                        "whisper-cuda-runtime.zip",
                    )
                } else {
                    (
                        URL_WHISPER_RUNTIME_CPU,
                        "正在下载 whisper.cpp OpenBLAS 运行时 (1/2)",
                        "whisper-blas-runtime.zip",
                    )
                };
                let archive = tmp_dir.join(zip_name);
                let urls = github_urls_with_mirrors(runtime_url);
                let url_refs: Vec<&str> = urls.iter().map(String::as_str).collect();
                download_file_with_fallback(
                    &url_refs,
                    &archive,
                    package_id,
                    stage_label,
                    &on_progress,
                )
                .await?;
                on_progress(DownloadProgressEvent {
                    package_id: package_id.into(),
                    stage: "正在解压 whisper.cpp 运行时...".into(),
                    downloaded_bytes: 0,
                    total_bytes: 0,
                    percent: 99.0,
                });
                extract_zip_flat_to(&archive, &whisper_runtime_dir(&root))?;
                let _ = fs::remove_file(&archive);
            }

            let dir = whisper_turbo_dir(&root);
            fs::create_dir_all(&dir).map_err(|e| format!("创建 Whisper Turbo 目录失败: {e}"))?;
            if !whisper_ggml_path(&root).exists() {
                download_file_with_fallback(
                    &[
                        URL_WHISPER_TURBO_GGML_PRIMARY,
                        URL_WHISPER_TURBO_GGML_FALLBACK,
                    ],
                    &whisper_ggml_path(&root),
                    package_id,
                    "正在下载 Whisper Large-v3-Turbo 模型 (2/2)",
                    &on_progress,
                )
                .await?;
            }

            // 自动清理旧版慢速 CPU ONNX 文件
            for legacy in [
                "turbo-encoder.int8.onnx",
                "turbo-decoder.int8.onnx",
                "turbo-tokens.txt",
            ] {
                let p = dir.join(legacy);
                if p.exists() {
                    let _ = fs::remove_file(p);
                }
            }
        }
        PKG_TRANSLATOR_QWEN => {
            if !llama_server_exe(&root).exists() {
                let archive = tmp_dir.join("llama-vulkan.zip");
                let urls = github_urls_with_mirrors(URL_LLAMA_VULKAN);
                let url_refs: Vec<&str> = urls.iter().map(String::as_str).collect();
                download_file_with_fallback(
                    &url_refs,
                    &archive,
                    package_id,
                    "正在下载 llama.cpp Vulkan/CPU 运行时 (1/2)",
                    &on_progress,
                )
                .await?;
                on_progress(DownloadProgressEvent {
                    package_id: package_id.into(),
                    stage: "正在解压 llama.cpp 运行时...".into(),
                    downloaded_bytes: 0,
                    total_bytes: 0,
                    percent: 99.0,
                });
                extract_zip_flat_to(&archive, &llama_runtime_dir(&root))?;
                let _ = fs::remove_file(&archive);
            }
            if !qwen25_gguf_path(&root).exists() {
                download_file_with_fallback(
                    &[URL_QWEN25_GGUF_PRIMARY, URL_QWEN25_GGUF_FALLBACK],
                    &qwen25_gguf_path(&root),
                    package_id,
                    "正在下载 Qwen2.5-1.5B-Instruct 模型 (2/2)",
                    &on_progress,
                )
                .await?;
            }
        }
        PKG_OCR_PPOCR => {
            ensure_sherpa_runtime_and_vad(&root, &tmp_dir, package_id, &on_progress).await?;
            let dir = ocr_ppocr_dir(&root);
            fs::create_dir_all(&dir).map_err(|e| format!("创建 OCR 模型目录失败: {e}"))?;
            if !dir.join("det.onnx").exists() {
                download_file_with_fallback(
                    &[URL_PPOCR_DET_PRIMARY, URL_PPOCR_DET_FALLBACK],
                    &dir.join("det.onnx"),
                    package_id,
                    "正在下载 PP-OCRv4 文本检测模型 (1/3)",
                    &on_progress,
                )
                .await?;
            }
            if !dir.join("rec.onnx").exists() {
                download_file_with_fallback(
                    &[URL_PPOCR_REC_PRIMARY, URL_PPOCR_REC_FALLBACK],
                    &dir.join("rec.onnx"),
                    package_id,
                    "正在下载 PP-OCRv4 文本识别模型 (2/3)",
                    &on_progress,
                )
                .await?;
            }
            if !dir.join("keys.txt").exists() {
                download_file_with_fallback(
                    &[URL_PPOCR_KEYS_PRIMARY, URL_PPOCR_KEYS_FALLBACK],
                    &dir.join("keys.txt"),
                    package_id,
                    "正在下载 PP-OCRv4 字符词表 (3/3)",
                    &on_progress,
                )
                .await?;
            }
        }
        PKG_DICT_ECDICT => {
            if !is_ecdict_installed(&root) {
                let archive = tmp_dir.join("ecdict-sqlite-28.zip");
                let urls = github_urls_with_mirrors(URL_ECDICT_SQLITE_FULL);
                let url_refs: Vec<&str> = urls.iter().map(String::as_str).collect();
                download_file_with_fallback(
                    &url_refs,
                    &archive,
                    package_id,
                    "正在下载 ECDICT 全量离线词库",
                    &on_progress,
                )
                .await?;
                on_progress(DownloadProgressEvent {
                    package_id: package_id.into(),
                    stage: "正在解压离线词库（约 230 MB）...".into(),
                    downloaded_bytes: 0,
                    total_bytes: 0,
                    percent: 99.0,
                });
                let dst = dict_ecdict_dir(&root);
                extract_zip_flat_to(&archive, &dst)?;
                let _ = fs::remove_file(&archive);
            }
        }
        _ => return Err(format!("未知模型包: {package_id}")),
    }

    on_progress(DownloadProgressEvent {
        package_id: package_id.into(),
        stage: "安装完成".into(),
        downloaded_bytes: 100,
        total_bytes: 100,
        percent: 100.0,
    });
    info!("本地模型包 `{package_id}` 已准备就绪");
    Ok(())
}

async fn download_file_with_fallback<F>(
    urls: &[&str],
    dest: &Path,
    package_id: &str,
    stage: &str,
    on_progress: &F,
) -> Result<(), String>
where
    F: Fn(DownloadProgressEvent),
{
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
    }

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .user_agent("LiteKit/0.2")
        .build()
        .map_err(|e| format!("初始化下载客户端失败: {e}"))?;

    let mut last_err = String::new();
    for url in urls {
        match download_single_url(&client, url, dest, package_id, stage, on_progress).await {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = e;
            }
        }
    }
    Err(format!("下载 `{stage}` 失败: {last_err}"))
}

async fn download_single_url<F>(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    package_id: &str,
    stage: &str,
    on_progress: &F,
) -> Result<(), String>
where
    F: Fn(DownloadProgressEvent),
{
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("请求失败 ({url}): {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {} ({url})", resp.status()));
    }

    let total = resp.content_length().unwrap_or(0);
    let part_path = dest.with_extension("part");
    let mut file = File::create(&part_path).map_err(|e| format!("创建临时文件失败: {e}"))?;
    let mut stream = resp.bytes_stream();
    let mut downloaded: u64 = 0;
    let mut last_emit = Instant::now();

    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| format!("读取下载流失败: {e}"))?;
        file.write_all(&bytes)
            .map_err(|e| format!("写入本地文件失败: {e}"))?;
        downloaded += bytes.len() as u64;

        if last_emit.elapsed() >= Duration::from_millis(120) {
            let pct = if total > 0 {
                (downloaded as f32 / total as f32) * 100.0
            } else {
                0.0
            };
            on_progress(DownloadProgressEvent {
                package_id: package_id.into(),
                stage: stage.into(),
                downloaded_bytes: downloaded,
                total_bytes: total,
                percent: pct.min(99.5),
            });
            last_emit = Instant::now();
        }
    }
    file.flush().map_err(|e| format!("刷新文件缓冲失败: {e}"))?;
    drop(file);

    if dest.exists() {
        let _ = fs::remove_file(dest);
    }
    fs::rename(&part_path, dest).map_err(|e| format!("重命名下载文件失败: {e}"))?;
    Ok(())
}

fn extract_tar_bz2_strip1(archive_path: &Path, dest_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dest_dir).map_err(|e| format!("创建解压目录失败: {e}"))?;
    let file = File::open(archive_path).map_err(|e| format!("打开压缩包失败: {e}"))?;
    let decoder = BzDecoder::new(file);
    let mut archive = Archive::new(decoder);

    for entry_res in archive.entries().map_err(|e| format!("读取 tar 失败: {e}"))? {
        let mut entry = entry_res.map_err(|e| format!("读取 tar 条目失败: {e}"))?;
        let raw_path = entry
            .path()
            .map_err(|e| format!("解析压缩包路径失败: {e}"))?
            .into_owned();
        let mut comps = raw_path.components();
        comps.next();
        let rel = comps.as_path();
        if rel.as_os_str().is_empty() {
            continue;
        }
        let target = dest_dir.join(rel);
        if entry.header().entry_type().is_dir() {
            fs::create_dir_all(&target).map_err(|e| format!("创建子目录失败: {e}"))?;
        } else if entry.header().entry_type().is_file() {
            if let Some(p) = target.parent() {
                fs::create_dir_all(p).map_err(|e| format!("创建父目录失败: {e}"))?;
            }
            entry
                .unpack(&target)
                .map_err(|e| format!("解压文件失败 ({}): {e}", target.display()))?;
        }
    }
    Ok(())
}

fn extract_zip_flat_to(archive_path: &Path, dest_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dest_dir).map_err(|e| format!("创建解压目录失败: {e}"))?;
    let file = File::open(archive_path).map_err(|e| format!("打开 zip 失败: {e}"))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("解析 zip 失败: {e}"))?;

    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| format!("读取 zip 条目失败: {e}"))?;
        if entry.is_dir() {
            continue;
        }
        let Some(file_name) = Path::new(entry.name()).file_name() else {
            continue;
        };
        let out_path = dest_dir.join(file_name);
        let mut out_file = File::create(&out_path).map_err(|e| format!("创建解压文件失败: {e}"))?;
        std::io::copy(&mut entry, &mut out_file)
            .map_err(|e| format!("写出 zip 内容失败: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("litekit_models_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn build_cache_is_detected_through_ancestors() {
        let root = temp_dir("cache");
        let target = root.join("target");
        let deep = target.join("release").join("models");
        fs::create_dir_all(&deep).unwrap();
        fs::write(
            target.join("CACHEDIR.TAG"),
            format!("{}\n# cache directory\n", CACHEDIR_SIGNATURE),
        )
        .unwrap();

        assert!(is_under_build_cache(&deep));
        assert!(is_under_build_cache(&target));
        assert!(!is_under_build_cache(&root));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn plain_tag_file_is_not_treated_as_build_cache() {
        let root = temp_dir("plaintag");
        let models = root.join("models");
        fs::create_dir_all(&models).unwrap();
        fs::write(root.join("CACHEDIR.TAG"), "some other tag").unwrap();

        assert!(!is_under_build_cache(&models));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn dev_workspace_root_climbs_out_of_target() {
        let root = temp_dir("devroot");
        let repo = root.join("repo");
        let crate_dir = repo.join("src-tauri");
        let profile = crate_dir.join("target").join("release");
        fs::create_dir_all(&profile).unwrap();
        fs::write(crate_dir.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        fs::write(
            crate_dir.join("target").join("CACHEDIR.TAG"),
            format!("{}\n", CACHEDIR_SIGNATURE),
        )
        .unwrap();

        assert_eq!(dev_workspace_root(&profile).unwrap(), repo);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn migrate_moves_model_entries_and_keeps_tmp() {
        let root = temp_dir("migrate");
        let src = root.join("old").join("models");
        let dst = root.join("new").join("models");
        let asr = src.join("asr").join("sense-voice");
        fs::create_dir_all(&asr).unwrap();
        fs::write(asr.join("model.int8.onnx"), b"fake").unwrap();
        fs::create_dir_all(src.join("tmp")).unwrap();
        fs::write(src.join("tmp").join("partial.bin"), b"fake").unwrap();
        fs::create_dir_all(dst.join("ocr")).unwrap();

        let moved = move_model_entries(&src, &dst).unwrap();

        assert_eq!(moved, vec!["asr".to_string()]);
        assert!(dst
            .join("asr")
            .join("sense-voice")
            .join("model.int8.onnx")
            .exists());
        assert!(!src.join("asr").exists());
        assert!(src.join("tmp").exists(), "tmp 属于临时下载残留，不应参与迁移");

        let _ = fs::remove_dir_all(&root);
    }
}
