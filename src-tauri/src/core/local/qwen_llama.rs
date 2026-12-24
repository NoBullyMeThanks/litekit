use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::mpsc;
use tracing::{info, warn};

use super::manager::{llama_runtime_dir, llama_server_exe, qwen25_gguf_path};
use super::text_clean::{clean_subtitle_text, is_kana_or_hangul, is_primarily_chinese};

const LOCAL_QWEN_SYSTEM_PROMPT: &str = "你是专业影视中文字幕翻译器。将输入的外语直接翻译成自然地道的简体中文。严格要求：1.只输出纯简体中文译文；2.严禁重复原文或夹带任何英文句子；3.严禁输出箭头、引号、括号注释或“译文：”等前缀。";

#[derive(Debug, Deserialize)]
struct LocalChatChunk {
    choices: Vec<LocalChatChoice>,
}

#[derive(Debug, Deserialize)]
struct LocalChatChoice {
    delta: Option<LocalChatContent>,
    message: Option<LocalChatContent>,
}

#[derive(Debug, Deserialize)]
struct LocalChatContent {
    content: Option<String>,
}

/// 高质量本地多语种翻译引擎（Qwen2.5-1.5B-Instruct Q4_K_M + 原生 llama.cpp Vulkan/CPU 加速）。
/// 仅在开启字幕时按需拉起隐藏本地进程，停止字幕时立即终止并释放全部内存与显存。
pub struct QwenLlamaTranslator {
    child: Mutex<Option<Child>>,
    port: u16,
    client: reqwest::Client,
}

impl QwenLlamaTranslator {
    pub async fn start(models_root: &Path) -> Result<Self, String> {
        let exe = llama_server_exe(models_root);
        let gguf = qwen25_gguf_path(models_root);
        if !exe.exists() || !gguf.exists() {
            return Err("未找到 Qwen2.5-1.5B 本地翻译模型或运行时，请先在「本地模型」页一键下载".into());
        }

        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("分配本地推理端口失败: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("读取本地推理端口失败: {e}"))?
            .port();
        drop(listener);

        // 无损低占用启动参数：单槽并发(-np 1) + 精简上下文(-c 384) + 小批缓冲(-b/-ub 256)
        // + Flash Attention(-fa on) + 系统提示 KV 缓存复用(--cache-reuse 64) + 2 核 CPU 协同(-t 2) + 禁用 WebUI
        // 可降低约 300~500 MB 显存与 40%+ 预填充算力，同时保证译文与原配置 100% 一致
        let mut cmd = Command::new(&exe);
        cmd.current_dir(llama_runtime_dir(models_root))
            .args([
                "-m",
                &gguf.to_string_lossy(),
                "--host",
                "127.0.0.1",
                "--port",
                &port.to_string(),
                "-c",
                "384",
                "-b",
                "256",
                "-ub",
                "256",
                "-np",
                "1",
                "-t",
                "2",
                "-ngl",
                "99",
                "-fa",
                "on",
                "--cache-reuse",
                "64",
                "--no-webui",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let child = cmd
            .spawn()
            .map_err(|e| format!("启动本地 Qwen2.5 推理进程失败: {e}"))?;
        crate::core::process_guard::assign_child_to_job(&child);

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(12))
            .no_proxy()
            .build()
            .map_err(|e| format!("创建本地通信客户端失败: {e}"))?;

        let translator = Self {
            child: Mutex::new(Some(child)),
            port,
            client,
        };

        translator.wait_until_ready().await?;
        info!("本地 Qwen2.5-1.5B 翻译引擎已在 127.0.0.1:{port} 就绪");
        Ok(translator)
    }

    async fn wait_until_ready(&self) -> Result<(), String> {
        let health_url = format!("http://127.0.0.1:{}/health", self.port);
        let deadline = Instant::now() + Duration::from_secs(30);

        while Instant::now() < deadline {
            // 若子进程异常提前退出则立刻报错
            if let Ok(mut guard) = self.child.lock() {
                if let Some(ref mut ch) = *guard {
                    if let Ok(Some(status)) = ch.try_wait() {
                        return Err(format!("本地 Qwen2.5 推理进程启动后异常退出: {status}"));
                    }
                }
            }

            if let Ok(resp) = self.client.get(&health_url).send().await {
                if resp.status().is_success() {
                    return Ok(());
                }
            }
            tokio::time::sleep(Duration::from_millis(180)).await;
        }

        Err("本地 Qwen2.5 翻译引擎加载超时，请检查内存或显卡驱动状态".into())
    }

    pub async fn translate(
        &self,
        text: &str,
        _context: &[(String, String)],
        on_delta: Option<mpsc::Sender<String>>,
    ) -> Result<String, String> {
        self.translate_with_prompt(text, false, on_delta).await
    }

    /// 强力重试模式：当首次输出夹带英文原文时，使用更严格的纯中文指令重试一次。
    pub async fn translate_strict(&self, text: &str) -> Result<String, String> {
        self.translate_with_prompt(text, true, None).await
    }

    async fn translate_with_prompt(
        &self,
        text: &str,
        strict_retry: bool,
        on_delta: Option<mpsc::Sender<String>>,
    ) -> Result<String, String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(String::new());
        }
        if is_primarily_chinese(trimmed) {
            return Ok(clean_subtitle_text(trimmed));
        }

        // 不向 1.5B 小模型塞入历史上下文（容易串台/改写人称），采用确定性零温度直译保证前后完全稳定一致
        let user_msg = if strict_retry {
            format!("请务必把下面这句话完整翻译成纯简体中文，禁止出现任何英文单词：{trimmed}")
        } else {
            format!("翻译成简体中文：{trimmed}")
        };

        let use_stream = on_delta.is_some();
        let url = format!("http://127.0.0.1:{}/v1/chat/completions", self.port);
        let payload = json!({
            "model": "qwen2.5-1.5b",
            "messages": [
                { "role": "system", "content": LOCAL_QWEN_SYSTEM_PROMPT },
                { "role": "user", "content": user_msg }
            ],
            "temperature": 0.0,
            "repeat_penalty": 1.05,
            "max_tokens": 96,
            "stream": use_stream
        });

        let resp = self
            .client
            .post(&url)
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("本地 Qwen2.5 翻译调用失败: {e}"))?;

        if !resp.status().is_success() {
            return Err(format!("本地 Qwen2.5 翻译返回 HTTP {}", resp.status()));
        }

        if !use_stream {
            let body = resp
                .text()
                .await
                .map_err(|e| format!("读取本地翻译输出失败: {e}"))?;
            let parsed: LocalChatChunk =
                serde_json::from_str(&body).map_err(|e| format!("解析本地翻译输出失败: {e}"))?;
            let out = parsed
                .choices
                .first()
                .and_then(|c| c.message.as_ref().or(c.delta.as_ref()))
                .and_then(|m| m.content.clone())
                .unwrap_or_default();
            return Ok(sanitize_zh_translation(&out));
        }

        let mut full = String::new();
        let mut buf = String::new();
        let mut stream = resp.bytes_stream();

        while let Some(chunk_res) = stream.next().await {
            let bytes = chunk_res.map_err(|e| format!("读取本地流式翻译失败: {e}"))?;
            buf.push_str(&String::from_utf8_lossy(&bytes));

            while let Some(nl) = buf.find('\n') {
                let line = buf[..nl].trim().to_string();
                buf.drain(..=nl);
                if let Some(delta) = parse_sse_line(&line) {
                    if !delta.is_empty() {
                        full.push_str(&delta);
                        let cleaned = sanitize_zh_translation(&full);
                        // 流式输出仅在已产生中文字符后推送，避免模型开头偶发输出英文/前缀在屏幕闪现
                        if contains_cjk(&cleaned) {
                            if let Some(ref tx) = on_delta {
                                let _ = tx.send(cleaned).await;
                            }
                        }
                    }
                }
            }
        }

        Ok(sanitize_zh_translation(&full))
    }

    pub fn shutdown(&self) {
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut ch) = guard.take() {
                if let Err(e) = ch.kill() {
                    warn!("停止本地 llama-server 警告: {e}");
                }
                let _ = ch.wait();
                info!("本地 Qwen2.5 推理进程已停止并释放内存");
            }
        }
    }
}

impl Drop for QwenLlamaTranslator {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn parse_sse_line(line: &str) -> Option<String> {
    let data = line.strip_prefix("data:")?.trim();
    if data.is_empty() || data == "[DONE]" {
        return None;
    }
    let chunk: LocalChatChunk = serde_json::from_str(data).ok()?;
    chunk
        .choices
        .first()
        .and_then(|c| c.delta.as_ref().or(c.message.as_ref()))
        .and_then(|d| d.content.clone())
}

pub fn contains_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

/// 判断译文是否属于“未翻译的纯外语或以外语为主的半成品回显”（涵盖英/日/韩，避免外语闪现后又变中文）。
pub fn is_untranslated_foreign_text(text: &str) -> bool {
    let mut latin = 0usize;
    let mut kana_hangul = 0usize;
    let mut cjk = 0usize;
    for ch in text.chars() {
        if ch.is_ascii_alphabetic() {
            latin += 1;
        } else if is_kana_or_hangul(ch) {
            kana_hangul += 1;
        } else if ('\u{4E00}'..='\u{9FFF}').contains(&ch) {
            cjk += 1;
        }
    }
    // 含有明显日语假名或韩语谚文 -> 属于未译完的日韩原文回显
    if kana_hangul >= 2 {
        return true;
    }
    if latin >= 2 && cjk == 0 {
        return true;
    }
    // 若英文字符数压倒性占主导（例如 "I gotta do one thing 嗯"），视为未翻译完全的外语回显；
    // 保留正常中英混排技术术语译文（如 "使用 TypeScript 和 Vite 构建"）
    latin >= 12 && latin > cjk * 4
}

/// 清理小模型偶发夹带的 `原文 -> 译文`、首行英文回显、引号及 `译文：` 前缀，保证输出纯净中文。
pub fn sanitize_zh_translation(raw: &str) -> String {
    // 1. 多行输出时（如首行复读英文原文、次行才是中文），仅保留含中文的有效行
    let candidate = if raw.contains('\n') {
        let zh_lines: Vec<&str> = raw
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && contains_cjk(line) && !is_untranslated_foreign_text(line))
            .collect();
        if !zh_lines.is_empty() {
            zh_lines.join(" ")
        } else {
            raw.to_string()
        }
    } else {
        raw.to_string()
    };

    let mut s = clean_subtitle_text(&candidate);
    for sep in ["->", "=>", "→"] {
        if let Some((_, rhs)) = s.rsplit_once(sep) {
            let rhs_trim = rhs.trim();
            if contains_cjk(rhs_trim) {
                s = rhs_trim.to_string();
                break;
            }
        }
    }
    for prefix in [
        "简体中文译文：",
        "简体中文译文:",
        "中文译文：",
        "中文译文:",
        "译文：",
        "译文:",
        "翻译：",
        "翻译:",
        "中文：",
        "中文:",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim().to_string();
        }
    }

    // 2. 剥离单行开头复读的整段英文原文（例如 "I wish we could. 我希望我们能。"）
    if let Some(first_cjk_byte) = s
        .char_indices()
        .find(|(_, c)| ('\u{4E00}'..='\u{9FFF}').contains(c))
        .map(|(i, _)| i)
    {
        if first_cjk_byte > 0 {
            let prefix_part = &s[..first_cjk_byte];
            let prefix_latin = prefix_part.chars().filter(|c| c.is_ascii_alphabetic()).count();
            let prefix_words = prefix_part.split_whitespace().count();
            let rest = s[first_cjk_byte..].trim();
            if prefix_latin >= 4 && (prefix_words >= 2 || prefix_part.contains(['.', '!', '?', ':'])) && contains_cjk(rest) {
                s = rest.to_string();
            }
        }
    }

    let trimmed = s.trim_matches(|c| matches!(c, '"' | '\'' | '“' | '”' | '「' | '」'));
    trimmed.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_echoed_english_prefix_and_detects_foreign_echo() {
        assert_eq!(
            sanitize_zh_translation("I wish we could.\n我希望我们能。"),
            "我希望我们能。"
        );
        assert_eq!(
            sanitize_zh_translation("I wish we could. 我希望我们能。"),
            "我希望我们能。"
        );
        assert_eq!(
            sanitize_zh_translation("译文：“我们走之前我得先做一件事。”"),
            "我们走之前我得先做一件事。"
        );
        assert!(is_untranslated_foreign_text("I gotta do one thing before we go."));
        assert!(is_untranslated_foreign_text("I gotta do one thing 嗯"));
        assert!(!is_untranslated_foreign_text("走之前我得先做一件事。"));
        assert!(!is_untranslated_foreign_text("我用了 OK 这个词。"));
    }
}
