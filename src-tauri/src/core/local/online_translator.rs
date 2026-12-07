use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::RwLock;
use tracing::{debug, warn};

use super::manager::is_qwen_installed;
use super::qwen_llama::{is_untranslated_foreign_text, sanitize_zh_translation, QwenLlamaTranslator};
use super::text_clean::{clean_subtitle_text, is_kana_or_hangul, is_primarily_chinese};
use crate::core::settings::{CustomApiConfig, LocalTranslatorKind};

const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0";
const MOBILE_UA: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_4 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Mobile/15E148 Safari/604.1";

/// 主源超过该阈值仍未返回时，不中断主源并并发拉起备用源竞速（消除偶发网络抖动长尾）
const HEDGING_DELAY_MS: u64 = 300;
const SINGLE_PROVIDER_TIMEOUT_MS: u64 = 2400;
const LRU_CAPACITY: usize = 256;

const CUSTOM_LLM_SYSTEM_PROMPT: &str = "你是专业影视实时中文字幕翻译器。将输入的外语（英语/日语/韩语等）直接翻译成自然简练的简体中文。严格遵守：1.只输出纯简体中文译文；2.禁止重复原文或附带任何解释、引号与前缀。";

#[derive(Default)]
struct TranslationLruCache {
    entries: StdMutex<VecDeque<(String, String)>>,
}

impl TranslationLruCache {
    fn get(&self, key: &str) -> Option<String> {
        let mut guard = self.entries.lock().ok()?;
        if let Some(idx) = guard.iter().position(|(k, _)| k == key) {
            let pair = guard.remove(idx)?;
            let val = pair.1.clone();
            guard.push_back(pair);
            return Some(val);
        }
        None
    }

    fn put(&self, key: String, val: String) {
        if key.is_empty() || val.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.entries.lock() {
            if let Some(idx) = guard.iter().position(|(k, _)| k == &key) {
                guard.remove(idx);
            }
            if guard.len() >= LRU_CAPACITY {
                guard.pop_front();
            }
            guard.push_back((key, val));
        }
    }
}

#[derive(Clone)]
struct EdgeTokenCache {
    jwt: String,
    fetched_at: Instant,
}

#[derive(Clone)]
struct BingWebSession {
    ig: String,
    iid: String,
    key: String,
    token: String,
    cookie: String,
    fetched_at: Instant,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum FreeProvider {
    EdgeAuth = 0,
    BingCn = 1,
    DomesticFast = 2,
    GoogleGtx = 3,
}

impl FreeProvider {
    const ALL: [FreeProvider; 4] = [
        FreeProvider::EdgeAuth,
        FreeProvider::BingCn,
        FreeProvider::DomesticFast,
        FreeProvider::GoogleGtx,
    ];

    fn from_index(idx: usize) -> Self {
        match idx % 4 {
            0 => Self::EdgeAuth,
            1 => Self::BingCn,
            2 => Self::DomesticFast,
            _ => Self::GoogleGtx,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::EdgeAuth => "Edge 极速通道",
            Self::BingCn => "必应国内节点",
            Self::DomesticFast => "国内极速通道",
            Self::GoogleGtx => "Google 通道",
        }
    }
}

/// 零本地算力占用的多源极速免 Key 在线翻译器：
/// - 复用 HTTP Keep-Alive 连接池（消除重复 DNS/TLS 握手开销）
/// - 内置 LRU 短句缓存（高频口语 0ms 命中）
/// - 主备错峰双路竞速（P50 ~90-150ms，单通道抖动超 300ms 自动并发切备源，彻底杜绝字幕卡顿）
pub struct OnlineFreeTranslator {
    client: reqwest::Client,
    direct_client: reqwest::Client,
    has_system_proxy: bool,
    edge_token: RwLock<Option<EdgeTokenCache>>,
    bing_session: RwLock<Option<BingWebSession>>,
    preferred: AtomicUsize,
    cache: TranslationLruCache,
}

impl OnlineFreeTranslator {
    pub fn new() -> Result<Arc<Self>, String> {
        let (client, has_system_proxy) = build_keepalive_http_client(true)?;
        let (direct_client, _) = build_keepalive_http_client(false)?;

        let instance = Arc::new(Self {
            client,
            direct_client,
            has_system_proxy,
            edge_token: RwLock::new(None),
            bing_session: RwLock::new(None),
            preferred: AtomicUsize::new(FreeProvider::EdgeAuth as usize),
            cache: TranslationLruCache::default(),
        });

        // 后台异步预热鉴权 Token 与 TLS 长连接，首句字幕到达时直接零握手发送
        let warm_ref = Arc::clone(&instance);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = tokio::join!(
                    warm_ref.ensure_edge_token(),
                    warm_ref.ensure_bing_cn_session()
                );
            });
        }

        Ok(instance)
    }

    /// 执行低延迟翻译并返回 `(译文, 实际命中的通道名称)`
    pub async fn translate_with_source(&self, text: &str) -> Result<(String, &'static str), String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok((String::new(), "空文本"));
        }
        if is_primarily_chinese(trimmed) {
            return Ok((clean_subtitle_text(trimmed), "原文直出"));
        }

        let cache_key = normalize_cache_key(trimmed);
        if let Some(hit) = self.cache.get(&cache_key) {
            return Ok((hit, "内存缓存"));
        }

        let primary = FreeProvider::from_index(self.preferred.load(Ordering::Relaxed));
        let secondary = if primary == FreeProvider::DomesticFast {
            FreeProvider::EdgeAuth
        } else {
            FreeProvider::DomesticFast
        };

        // 第一阶段：错峰双路竞速（主源先行，300ms 未回则并发拉起国内极速备源，谁先出合格中文用谁）
        if let Ok((zh, winner)) = self.race_hedged(trimmed, primary, secondary).await {
            self.preferred.store(winner as usize, Ordering::Relaxed);
            self.cache.put(cache_key, zh.clone());
            return Ok((zh, winner.label()));
        }

        // 第二阶段：其余通道兜底容错
        let mut last_err = String::from("在线翻译通道暂时繁忙");
        for fallback in FreeProvider::ALL {
            if fallback == primary || fallback == secondary {
                continue;
            }
            match self.call_provider_bounded(fallback, trimmed).await {
                Ok(zh) => {
                    self.preferred.store(fallback as usize, Ordering::Relaxed);
                    self.cache.put(cache_key, zh.clone());
                    return Ok((zh, fallback.label()));
                }
                Err(e) => {
                    last_err = e;
                }
            }
        }

        Err(format!("免费在线翻译请求失败，请检查网络连接（{last_err}）"))
    }

    pub async fn translate(&self, text: &str) -> Result<String, String> {
        self.translate_with_source(text).await.map(|(zh, _)| zh)
    }

    async fn race_hedged(
        &self,
        text: &str,
        primary: FreeProvider,
        secondary: FreeProvider,
    ) -> Result<(String, FreeProvider), String> {
        let fut1 = self.call_provider_bounded(primary, text);
        tokio::pin!(fut1);

        // 先给主通道 300ms 独占窗口（正常情况下 80~160ms 已返回，不浪费第二次请求）
        tokio::select! {
            res1 = &mut fut1 => {
                if let Ok(zh) = res1 {
                    return Ok((zh, primary));
                }
                // 主通道快速报错 -> 立即无缝切换备通道
                let zh2 = self.call_provider_bounded(secondary, text).await?;
                Ok((zh2, secondary))
            }
            _ = tokio::time::sleep(Duration::from_millis(HEDGING_DELAY_MS)) => {
                // 主通道超过 300ms 仍未返回 -> 保留主通道同时并发拉起备通道竞速
                let fut2 = self.call_provider_bounded(secondary, text);
                tokio::pin!(fut2);
                let mut f1_done = false;
                let mut f2_done = false;
                let mut last_err = String::new();

                while !f1_done || !f2_done {
                    tokio::select! {
                        r1 = &mut fut1, if !f1_done => {
                            f1_done = true;
                            match r1 {
                                Ok(zh) => return Ok((zh, primary)),
                                Err(e) => last_err = e,
                            }
                        }
                        r2 = &mut fut2, if !f2_done => {
                            f2_done = true;
                            match r2 {
                                Ok(zh) => return Ok((zh, secondary)),
                                Err(e) => last_err = e,
                            }
                        }
                    }
                }
                Err(last_err)
            }
        }
    }

    async fn call_provider_bounded(
        &self,
        provider: FreeProvider,
        text: &str,
    ) -> Result<String, String> {
        let res = tokio::time::timeout(
            Duration::from_millis(SINGLE_PROVIDER_TIMEOUT_MS),
            self.call_provider_inner(provider, text),
        )
        .await
        .map_err(|_| format!("{}响应超时", provider.label()))??;

        let cleaned = sanitize_zh_translation(&res);
        if cleaned.is_empty() || is_untranslated_foreign_text(&cleaned) {
            return Err(format!("{}未返回有效中文译文", provider.label()));
        }
        Ok(cleaned)
    }

    async fn call_provider_inner(
        &self,
        provider: FreeProvider,
        text: &str,
    ) -> Result<String, String> {
        match provider {
            FreeProvider::EdgeAuth => self.translate_edge_auth(text).await,
            FreeProvider::BingCn => self.translate_bing_cn(text).await,
            FreeProvider::DomesticFast => self.translate_domestic_fast(text).await,
            FreeProvider::GoogleGtx => self.translate_google_gtx(text).await,
        }
    }

    fn http_client_for_domestic(&self) -> &reqwest::Client {
        // 国内节点（cn.bing / 360 / 有道）优先走直连，避免用户开海外代理绕远路增加 150ms+ 延迟
        &self.direct_client
    }

    async fn ensure_edge_token(&self) -> Result<String, String> {
        {
            let guard = self.edge_token.read().await;
            if let Some(ref cached) = *guard {
                if cached.fetched_at.elapsed() < Duration::from_secs(480) {
                    return Ok(cached.jwt.clone());
                }
            }
        }

        let auth_url = "https://edge.microsoft.com/translate/auth";
        let resp = match self
            .client
            .get(auth_url)
            .header("User-Agent", BROWSER_UA)
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) if self.has_system_proxy => self
                .direct_client
                .get(auth_url)
                .header("User-Agent", BROWSER_UA)
                .send()
                .await
                .map_err(|e| format!("Edge 鉴权直连失败: {e}"))?,
            Err(e) => return Err(format!("Edge 鉴权失败: {e}")),
        };

        if !resp.status().is_success() {
            return Err(format!("Edge 鉴权 HTTP {}", resp.status()));
        }
        let jwt = resp
            .text()
            .await
            .map_err(|e| format!("读取 Edge Token 失败: {e}"))?
            .trim()
            .to_string();
        if jwt.is_empty() {
            return Err("Edge 返回空鉴权票据".into());
        }

        let mut w = self.edge_token.write().await;
        *w = Some(EdgeTokenCache {
            jwt: jwt.clone(),
            fetched_at: Instant::now(),
        });
        Ok(jwt)
    }

    async fn translate_edge_auth(&self, text: &str) -> Result<String, String> {
        let token = self.ensure_edge_token().await?;
        let url = "https://api-edge.cognitive.microsofttranslator.com/translate?api-version=3.0&to=zh-Hans";
        let payload = json!([{ "Text": text }]);

        let send_once = |cli: &reqwest::Client, tok: &str| {
            cli.post(url)
                .bearer_auth(tok)
                .header("User-Agent", BROWSER_UA)
                .json(&payload)
                .send()
        };

        let resp = match send_once(&self.client, &token).await {
            Ok(r) => r,
            Err(_) if self.has_system_proxy => send_once(&self.direct_client, &token)
                .await
                .map_err(|e| format!("Edge 翻译直连失败: {e}"))?,
            Err(e) => return Err(format!("Edge 翻译请求失败: {e}")),
        };

        if resp.status().as_u16() == 401 {
            let mut w = self.edge_token.write().await;
            *w = None;
            return Err("Edge Token 已过期".into());
        }
        if !resp.status().is_success() {
            return Err(format!("Edge 翻译 HTTP {}", resp.status()));
        }

        let val: Value = resp
            .json()
            .await
            .map_err(|e| format!("解析 Edge 翻译 JSON 失败: {e}"))?;
        extract_ms_translator_text(&val).ok_or_else(|| "Edge 翻译响应结构异常".into())
    }

    async fn ensure_bing_cn_session(&self) -> Result<BingWebSession, String> {
        {
            let guard = self.bing_session.read().await;
            if let Some(ref s) = *guard {
                if s.fetched_at.elapsed() < Duration::from_secs(1500) {
                    return Ok(s.clone());
                }
            }
        }

        let cli = self.http_client_for_domestic();
        let resp = cli
            .get("https://cn.bing.com/translator")
            .header("User-Agent", BROWSER_UA)
            .header("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
            .send()
            .await
            .map_err(|e| format!("访问 cn.bing.com 失败: {e}"))?;

        if !resp.status().is_success() {
            return Err(format!("cn.bing.com HTTP {}", resp.status()));
        }

        let cookies: Vec<String> = resp
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter_map(|raw| raw.split(';').next())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();

        let html = resp
            .text()
            .await
            .map_err(|e| format!("读取必应页面失败: {e}"))?;

        let session = parse_bing_translator_html(&html, cookies.join("; "))
            .ok_or_else(|| "提取必应翻译页面参数失败".to_string())?;

        let mut w = self.bing_session.write().await;
        *w = Some(session.clone());
        Ok(session)
    }

    async fn translate_bing_cn(&self, text: &str) -> Result<String, String> {
        let sess = self.ensure_bing_cn_session().await?;
        let url = format!(
            "https://cn.bing.com/ttranslatev3?isVertical=1&&IG={}&IID={}.1",
            sess.ig, sess.iid
        );
        let form = [
            ("fromLang", "auto-detect"),
            ("text", text),
            ("to", "zh-Hans"),
            ("token", sess.token.as_str()),
            ("key", sess.key.as_str()),
        ];

        let mut req = self
            .http_client_for_domestic()
            .post(&url)
            .header("User-Agent", BROWSER_UA)
            .header("Origin", "https://cn.bing.com")
            .header("Referer", "https://cn.bing.com/translator")
            .form(&form);
        if !sess.cookie.is_empty() {
            req = req.header(reqwest::header::COOKIE, &sess.cookie);
        }

        let resp = req
            .send()
            .await
            .map_err(|e| format!("必应翻译请求失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("必应翻译 HTTP {}", resp.status()));
        }
        let val: Value = resp
            .json()
            .await
            .map_err(|e| format!("解析必应翻译 JSON 失败: {e}"))?;

        if let Some(out) = extract_ms_translator_text(&val) {
            return Ok(out);
        }
        // Token 失效时清空缓存以便下次重刷
        let mut w = self.bing_session.write().await;
        *w = None;
        Err("必应会话已刷新".into())
    }

    async fn translate_domestic_fast(&self, text: &str) -> Result<String, String> {
        let has_jk = text.chars().any(is_kana_or_hangul);
        // 纯英文场景优先走国内 ~60ms 的 360 翻译 JSON 接口；日/韩等多语种或回退直接走有道移动多语种通道
        if !has_jk && text.chars().any(|c| c.is_ascii_alphabetic()) {
            if let Ok(zh) = self.translate_so360_en(text).await {
                let cleaned = sanitize_zh_translation(&zh);
                if !cleaned.is_empty() && !is_untranslated_foreign_text(&cleaned) {
                    return Ok(cleaned);
                }
            }
        }
        self.translate_youdao_mobile(text).await
    }

    async fn translate_so360_en(&self, text: &str) -> Result<String, String> {
        let form = [
            ("eng", "1"),
            ("validate", ""),
            ("ignore_trans", "0"),
            ("query", text),
        ];
        let resp = self
            .http_client_for_domestic()
            .post("https://fanyi.so.com/index/search")
            .header("User-Agent", BROWSER_UA)
            .header("Origin", "https://fanyi.so.com")
            .header("Referer", "https://fanyi.so.com/")
            .header("Pro", "fanyi")
            .form(&form)
            .send()
            .await
            .map_err(|e| format!("360 翻译请求失败: {e}"))?;

        if !resp.status().is_success() {
            return Err(format!("360 翻译 HTTP {}", resp.status()));
        }
        let val: Value = resp
            .json()
            .await
            .map_err(|e| format!("解析 360 翻译 JSON 失败: {e}"))?;
        val.get("data")
            .and_then(|d| d.get("fanyi"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "360 翻译无有效字段".into())
    }

    async fn translate_youdao_mobile(&self, text: &str) -> Result<String, String> {
        let form = [("inputtext", text), ("type", "AUTO")];
        let resp = self
            .http_client_for_domestic()
            .post("https://m.youdao.com/translate")
            .header("User-Agent", MOBILE_UA)
            .header("Origin", "https://m.youdao.com")
            .header("Referer", "https://m.youdao.com/translate")
            .form(&form)
            .send()
            .await
            .map_err(|e| format!("有道翻译请求失败: {e}"))?;

        if !resp.status().is_success() {
            return Err(format!("有道翻译 HTTP {}", resp.status()));
        }
        let html = resp
            .text()
            .await
            .map_err(|e| format!("读取有道翻译响应失败: {e}"))?;
        extract_youdao_mobile_result(&html).ok_or_else(|| "解析有道译文失败".into())
    }

    async fn translate_google_gtx(&self, text: &str) -> Result<String, String> {
        let resp = self
            .client
            .get("https://translate.googleapis.com/translate_a/single")
            .query(&[
                ("client", "gtx"),
                ("sl", "auto"),
                ("tl", "zh-CN"),
                ("dt", "t"),
                ("q", text),
            ])
            .header("User-Agent", BROWSER_UA)
            .send()
            .await
            .map_err(|e| format!("Google 翻译连接失败: {e}"))?;

        if !resp.status().is_success() {
            return Err(format!("Google 翻译 HTTP {}", resp.status()));
        }
        let val: Value = resp
            .json()
            .await
            .map_err(|e| format!("解析 Google 翻译失败: {e}"))?;
        extract_google_gtx_text(&val).ok_or_else(|| "Google 翻译响应异常".into())
    }
}

#[derive(Deserialize)]
struct OpenAiChatResp {
    choices: Vec<OpenAiChoice>,
}

#[derive(Deserialize)]
struct OpenAiChoice {
    message: Option<OpenAiMsg>,
}

#[derive(Deserialize)]
struct OpenAiMsg {
    content: Option<String>,
}

/// 自定义 OpenAI 兼容大模型翻译引擎。
pub struct CustomApiTranslator {
    client: reqwest::Client,
    endpoint_url: String,
    api_key: String,
    model: String,
    cache: TranslationLruCache,
}

impl CustomApiTranslator {
    pub fn new(cfg: &CustomApiConfig) -> Result<Arc<Self>, String> {
        let api_base = cfg.api_base.trim();
        if api_base.is_empty() {
            return Err("尚未填写「自定义 AI 翻译」的接口地址 (Base URL)，请先在设置页填写".into());
        }
        let model = cfg.model.trim();
        if model.is_empty() {
            return Err("尚未填写「自定义 AI 翻译」的模型名称 (Model)，请先在设置页填写".into());
        }
        let key = cfg.api_key.trim().to_string();
        if key.is_empty() {
            return Err("尚未填写「自定义 AI 翻译」的 API Key，请先在设置页填入密钥或切换为免 Key 极速在线翻译".into());
        }
        let endpoint_url = build_chat_completions_url(api_base);
        let (client, _) = build_keepalive_http_client(true)?;

        Ok(Arc::new(Self {
            client,
            endpoint_url,
            api_key: key,
            model: model.to_string(),
            cache: TranslationLruCache::default(),
        }))
    }

    pub async fn translate(&self, text: &str) -> Result<String, String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(String::new());
        }
        if is_primarily_chinese(trimmed) {
            return Ok(clean_subtitle_text(trimmed));
        }

        let cache_key = normalize_cache_key(trimmed);
        if let Some(hit) = self.cache.get(&cache_key) {
            return Ok(hit);
        }

        let payload = json!({
            "model": self.model,
            "messages": [
                { "role": "system", "content": CUSTOM_LLM_SYSTEM_PROMPT },
                { "role": "user", "content": format!("翻译为简体中文：{trimmed}") }
            ],
            "temperature": 0.1,
            "max_tokens": 120,
            "stream": false
        });

        let resp = tokio::time::timeout(
            Duration::from_secs(6),
            self.client
                .post(&self.endpoint_url)
                .bearer_auth(&self.api_key)
                .json(&payload)
                .send(),
        )
        .await
        .map_err(|_| "自定义 AI 翻译接口响应超时（>6s）".to_string())?
        .map_err(|e| format!("调用自定义 AI 翻译接口失败: {e}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let err_body = resp.text().await.unwrap_or_default();
            let brief: String = err_body.chars().take(120).collect();
            return Err(format!("自定义 AI 接口返回 HTTP {status}: {brief}"));
        }

        let parsed: OpenAiChatResp = resp
            .json()
            .await
            .map_err(|e| format!("解析自定义 AI 响应失败: {e}"))?;
        let raw = parsed
            .choices
            .first()
            .and_then(|c| c.message.as_ref())
            .and_then(|m| m.content.as_deref())
            .unwrap_or_default();

        let cleaned = sanitize_zh_translation(raw);
        if !cleaned.is_empty() && !is_untranslated_foreign_text(&cleaned) {
            self.cache.put(cache_key, cleaned.clone());
        }
        Ok(cleaned)
    }
}

/// 统一的多后端翻译调度器（供实时字幕、单次截图 OCR 与硬字幕追踪共享）。
pub enum UnifiedTranslator {
    OnlineFree(Arc<OnlineFreeTranslator>),
    CustomApi(Arc<CustomApiTranslator>),
    QwenLocal(Arc<QwenLlamaTranslator>),
}

impl UnifiedTranslator {
    pub async fn start(
        kind: LocalTranslatorKind,
        custom_cfg: &CustomApiConfig,
        models_root: &Path,
    ) -> Result<Arc<Self>, String> {
        match kind {
            LocalTranslatorKind::OnlineFree => {
                let engine = OnlineFreeTranslator::new()?;
                Ok(Arc::new(Self::OnlineFree(engine)))
            }
            LocalTranslatorKind::CustomApi => {
                let engine = CustomApiTranslator::new(custom_cfg)?;
                Ok(Arc::new(Self::CustomApi(engine)))
            }
            LocalTranslatorKind::Qwen25Local => {
                if !is_qwen_installed(models_root) {
                    return Err(
                        "尚未安装「Qwen2.5-1.5B」本地翻译模型，请先在「模型管理」页下载或切换为「极速在线翻译」"
                            .into(),
                    );
                }
                let engine = QwenLlamaTranslator::start(models_root).await?;
                Ok(Arc::new(Self::QwenLocal(Arc::new(engine))))
            }
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::OnlineFree(_) => "极速在线翻译",
            Self::CustomApi(_) => "AI 在线翻译",
            Self::QwenLocal(_) => "Qwen2.5",
        }
    }

    pub async fn translate(&self, text: &str) -> Result<String, String> {
        match self {
            Self::OnlineFree(t) => t.translate(text).await,
            Self::CustomApi(t) => t.translate(text).await,
            Self::QwenLocal(q) => {
                let mut res = q.translate(text, &[], None).await;
                if let Ok(ref out) = res {
                    if out.is_empty() || is_untranslated_foreign_text(out) {
                        if let Ok(retry) = q.translate_strict(text).await {
                            if !retry.is_empty() && !is_untranslated_foreign_text(&retry) {
                                res = Ok(retry);
                            }
                        }
                    }
                }
                res
            }
        }
    }

    pub fn shutdown(&self) {
        if let Self::QwenLocal(q) = self {
            q.shutdown();
        }
    }
}

pub fn build_chat_completions_url(raw_base: &str) -> String {
    let base = raw_base.trim().trim_end_matches('/');
    if base.is_empty() {
        return String::new();
    }
    if base.ends_with("/chat/completions") {
        return base.to_string();
    }
    // 常规 /v1、/v4 等版本路径直接拼 /chat/completions；若仅填根域名则自动补 /v1/chat/completions
    let tail = base.rsplit('/').next().unwrap_or("");
    if tail.starts_with('v') && tail[1..].chars().all(|c| c.is_ascii_digit()) {
        format!("{base}/chat/completions")
    } else {
        format!("{base}/v1/chat/completions")
    }
}

fn build_keepalive_http_client(respect_proxy: bool) -> Result<(reqwest::Client, bool), String> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_millis(2200))
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(6)
        .tcp_keepalive(Duration::from_secs(30));

    let mut has_proxy = false;
    if respect_proxy {
        if let Some(proxy_url) = detect_system_proxy() {
            match reqwest::Proxy::all(&proxy_url) {
                Ok(p) => {
                    debug!("检测到系统代理，已为跨境翻译通道挂载: {proxy_url}");
                    builder = builder.proxy(p);
                    has_proxy = true;
                }
                Err(e) => {
                    warn!("解析系统代理地址忽略 ({proxy_url}): {e}");
                }
            }
        }
    } else {
        builder = builder.no_proxy();
    }

    let client = builder
        .build()
        .map_err(|e| format!("初始化在线翻译通信客户端失败: {e}"))?;
    Ok((client, has_proxy))
}

fn detect_system_proxy() -> Option<String> {
    for key in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY"] {
        if let Ok(val) = std::env::var(key) {
            if let Some(norm) = normalize_proxy_string(&val) {
                return Some(norm);
            }
        }
    }

    #[cfg(windows)]
    {
        if let Some(reg_proxy) = read_windows_registry_proxy() {
            return normalize_proxy_string(&reg_proxy);
        }
    }

    None
}

fn normalize_proxy_string(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // 处理 Windows 注册表可能出现的 "http=127.0.0.1:7890;https=127.0.0.1:7890" 形式
    let candidate = if trimmed.contains('=') {
        trimmed
            .split(';')
            .find_map(|part| {
                let (k, v) = part.split_once('=')?;
                let kl = k.trim().to_ascii_lowercase();
                if kl == "https" || kl == "http" {
                    Some(v.trim())
                } else {
                    None
                }
            })
            .unwrap_or(trimmed)
    } else {
        trimmed
    };

    if candidate.is_empty() {
        return None;
    }
    if candidate.contains("://") {
        Some(candidate.to_string())
    } else {
        Some(format!("http://{candidate}"))
    }
}

#[cfg(windows)]
fn read_windows_registry_proxy() -> Option<String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
        REG_SZ,
    };

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    unsafe {
        let subkey = to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings");
        let mut hkey: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey)
            != ERROR_SUCCESS
        {
            return None;
        }

        let enable_name = to_wide("ProxyEnable");
        let mut reg_type: u32 = 0;
        let mut enabled: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let ok_enable = RegQueryValueExW(
            hkey,
            enable_name.as_ptr(),
            std::ptr::null(),
            &mut reg_type,
            &mut enabled as *mut u32 as *mut u8,
            &mut size,
        );
        if ok_enable != ERROR_SUCCESS || reg_type != REG_DWORD || enabled == 0 {
            let _ = RegCloseKey(hkey);
            return None;
        }

        let server_name = to_wide("ProxyServer");
        let mut buf = vec![0u16; 256];
        let mut byte_len = (buf.len() * 2) as u32;
        let ok_srv = RegQueryValueExW(
            hkey,
            server_name.as_ptr(),
            std::ptr::null(),
            &mut reg_type,
            buf.as_mut_ptr() as *mut u8,
            &mut byte_len,
        );
        let _ = RegCloseKey(hkey);
        if ok_srv != ERROR_SUCCESS || reg_type != REG_SZ {
            return None;
        }

        let u16_len = (byte_len as usize / 2).min(buf.len());
        let end = buf[..u16_len]
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(u16_len);
        String::from_utf16(&buf[..end]).ok()
    }
}

fn normalize_cache_key(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = false;
    for ch in s.trim().chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
            prev_ws = false;
        }
    }
    out
}

fn extract_ms_translator_text(val: &Value) -> Option<String> {
    let arr = val.as_array()?;
    let first = arr.first()?;
    let translations = first.get("translations")?.as_array()?;
    let text = translations.first()?.get("text")?.as_str()?.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

fn extract_google_gtx_text(val: &Value) -> Option<String> {
    let sentences = val.as_array()?.first()?.as_array()?;
    let mut out = String::new();
    for seg in sentences {
        if let Some(piece) = seg.as_array().and_then(|a| a.first()).and_then(Value::as_str) {
            out.push_str(piece);
        }
    }
    let trimmed = out.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn parse_bing_translator_html(html: &str, cookie: String) -> Option<BingWebSession> {
    let ig = extract_between(html, "IG:\"", "\"")?;
    let iid = extract_between(html, "data-iid=\"", "\"")
        .unwrap_or_else(|| "translator.5028".to_string());

    let helper_body = extract_between(html, "params_AbusePreventionHelper = [", "]")
        .or_else(|| extract_between(html, "params_AbusePreventionHelper=[", "]"))?;
    let mut parts = helper_body.splitn(3, ',');
    let key = parts.next()?.trim().trim_matches('"').to_string();
    let token = parts.next()?.trim().trim_matches('"').to_string();
    if ig.is_empty() || key.is_empty() || token.is_empty() {
        return None;
    }

    Some(BingWebSession {
        ig,
        iid,
        key,
        token,
        cookie,
        fetched_at: Instant::now(),
    })
}

fn extract_youdao_mobile_result(html: &str) -> Option<String> {
    let ul_body = extract_between(html, "id=\"translateResult\"", "</ul>")?;
    let li_raw = extract_between(&ul_body, "<li>", "</li>")?;
    let mut plain = String::with_capacity(li_raw.len());
    let mut in_tag = false;
    for ch in li_raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => plain.push(ch),
            _ => {}
        }
    }
    let decoded = unescape_html_entities(plain.trim());
    if decoded.is_empty() {
        None
    } else {
        Some(decoded)
    }
}

fn extract_between<'a>(haystack: &'a str, start_pat: &str, end_pat: &str) -> Option<String> {
    let start = haystack.find(start_pat)? + start_pat.len();
    let rest = &haystack[start..];
    let end = rest.find(end_pat)?;
    Some(rest[..end].to_string())
}

fn unescape_html_entities(input: &str) -> String {
    input
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_openai_compatible_urls() {
        assert_eq!(
            build_chat_completions_url("https://open.bigmodel.cn/api/paas/v4"),
            "https://open.bigmodel.cn/api/paas/v4/chat/completions"
        );
        assert_eq!(
            build_chat_completions_url("https://api.deepseek.com"),
            "https://api.deepseek.com/v1/chat/completions"
        );
        assert_eq!(
            build_chat_completions_url("https://api.siliconflow.cn/v1/"),
            "https://api.siliconflow.cn/v1/chat/completions"
        );
    }

    #[test]
    fn parses_bing_youdao_and_ms_payloads() {
        let html = r#"<div data-iid="translator.5029"></div><script>IG:"A1B2C3D4",var params_AbusePreventionHelper = [1730000000000,"tok_xyz",3600000];</script>"#;
        let sess = parse_bing_translator_html(html, "MUID=1".into()).unwrap();
        assert_eq!(sess.ig, "A1B2C3D4");
        assert_eq!(sess.iid, "translator.5029");
        assert_eq!(sess.key, "1730000000000");
        assert_eq!(sess.token, "tok_xyz");

        let yd_html = r#"<ul id="translateResult"><li>今天天气真好。</li></ul>"#;
        assert_eq!(
            extract_youdao_mobile_result(yd_html).as_deref(),
            Some("今天天气真好。")
        );

        let ms_json: Value =
            serde_json::from_str(r#"[{"translations":[{"text":"你好，世界！","to":"zh-Hans"}]}]"#)
                .unwrap();
        assert_eq!(
            extract_ms_translator_text(&ms_json).as_deref(),
            Some("你好，世界！")
        );
    }

    #[test]
    fn normalizes_windows_proxy_formats() {
        assert_eq!(
            normalize_proxy_string("127.0.0.1:7890").as_deref(),
            Some("http://127.0.0.1:7890")
        );
        assert_eq!(
            normalize_proxy_string("http=127.0.0.1:7890;https=127.0.0.1:7891").as_deref(),
            Some("http://127.0.0.1:7890")
        );
    }
}
