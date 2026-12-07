use std::collections::VecDeque;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use serde_json::{json, Value};

use crate::core::local::online_translator::{
    build_chat_completions_url, OnlineFreeTranslator, UnifiedTranslator,
};
use crate::core::local::text_clean::is_primarily_chinese;
use crate::core::settings::{CustomApiConfig, LocalTranslatorKind};

use super::ecdict::url_encode_word;
use super::types::{DictExample, DictLookupResult, DictMeaning, DictWordForm};

const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0";
const DICT_CACHE_CAP: usize = 128;

/// 判断输入是否适合走词典单词/短语模式（否则自动回落为整句翻译模式）。
pub fn is_word_like_query(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.contains('\n') {
        return false;
    }
    if s.chars().count() > 48 {
        return false;
    }
    if s.chars().any(|c| matches!(c, '.' | '?' | '!' | '。' | '？' | '！' | ',' | '，' | ';' | '；')) {
        return false;
    }
    if is_primarily_chinese(s) {
        return s.chars().count() <= 4;
    }
    let words: Vec<&str> = s.split_whitespace().collect();
    !words.is_empty() && words.len() <= 3
}

/// 去除单词首尾附带的引号、括号或标点（常见于双击/划词）。
pub fn clean_word_query(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains('\n') || trimmed.split_whitespace().count() > 3 {
        return trimmed.to_string();
    }
    trimmed
        .trim_matches(|c: char| {
            matches!(
                c,
                '"' | '\'' | '`' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | '.' | ';' | ':' | '!' | '?' | '“' | '”' | '‘' | '’' | '（' | '）' | '【' | '】' | '《' | '》'
            )
        })
        .trim()
        .to_string()
}

#[derive(Default)]
struct DictLruCache {
    entries: StdMutex<VecDeque<(String, DictLookupResult)>>,
}

impl DictLruCache {
    fn get(&self, key: &str) -> Option<DictLookupResult> {
        let mut guard = self.entries.lock().ok()?;
        if let Some(idx) = guard.iter().position(|(k, _)| k == key) {
            let pair = guard.remove(idx)?;
            let val = pair.1.clone();
            guard.push_back(pair);
            return Some(val);
        }
        None
    }

    fn put(&self, key: String, val: DictLookupResult) {
        if let Ok(mut guard) = self.entries.lock() {
            if let Some(idx) = guard.iter().position(|(k, _)| k == &key) {
                guard.remove(idx);
            }
            if guard.len() >= DICT_CACHE_CAP {
                guard.pop_front();
            }
            guard.push_back((key, val));
        }
    }
}

pub struct OnlineDictClient {
    direct_client: reqwest::Client,
    client: reqwest::Client,
    cache: DictLruCache,
}

impl OnlineDictClient {
    pub fn new() -> Result<Arc<Self>, String> {
        let direct_client = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_millis(2500))
            .timeout(Duration::from_millis(4500))
            .pool_idle_timeout(Duration::from_secs(90))
            .build()
            .map_err(|e| format!("初始化词典直连客户端失败: {e}"))?;

        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_millis(2500))
            .timeout(Duration::from_millis(4500))
            .pool_idle_timeout(Duration::from_secs(90))
            .build()
            .map_err(|e| format!("初始化词典客户端失败: {e}"))?;

        Ok(Arc::new(Self {
            direct_client,
            client,
            cache: DictLruCache::default(),
        }))
    }

    pub async fn lookup_word(&self, query: &str) -> Result<DictLookupResult, String> {
        let key = query.trim().to_lowercase();
        if let Some(hit) = self.cache.get(&key) {
            return Ok(hit);
        }

        // 1. 优先国内直连有道结构化词典接口（支持英汉/汉英、音标、考纲、词态与双语例句）
        if let Ok(res) = self.query_youdao(query).await {
            self.cache.put(key, res.clone());
            return Ok(res);
        }

        // 2. 英文单词兜底走 Free Dictionary API
        if !is_primarily_chinese(query) {
            if let Ok(res) = self.query_free_dict_api(query).await {
                self.cache.put(key, res.clone());
                return Ok(res);
            }
        }

        Err("未查询到该词条的在线释义，请检查拼写或网络连接".into())
    }

    async fn query_youdao(&self, query: &str) -> Result<DictLookupResult, String> {
        let resp = self
            .direct_client
            .get("https://dict.youdao.com/jsonapi")
            .query(&[("q", query), ("doctype", "json"), ("le", "en")])
            .header("User-Agent", BROWSER_UA)
            .send()
            .await
            .map_err(|e| format!("请求有道词典失败: {e}"))?;

        if !resp.status().is_success() {
            return Err(format!("有道词典 HTTP {}", resp.status()));
        }
        let val: Value = resp
            .json()
            .await
            .map_err(|e| format!("解析有道词典 JSON 失败: {e}"))?;

        parse_youdao_json(query, &val).ok_or_else(|| "有道词典无匹配词条".into())
    }

    async fn query_free_dict_api(&self, query: &str) -> Result<DictLookupResult, String> {
        let encoded = url_encode_word(query);
        let url = format!("https://api.dictionaryapi.dev/api/v2/entries/en/{encoded}");
        let resp = self
            .client
            .get(&url)
            .header("User-Agent", BROWSER_UA)
            .send()
            .await
            .map_err(|e| format!("请求 Free Dictionary 失败: {e}"))?;

        if !resp.status().is_success() {
            return Err(format!("Free Dictionary HTTP {}", resp.status()));
        }
        let val: Value = resp
            .json()
            .await
            .map_err(|e| format!("解析 Free Dictionary JSON 失败: {e}"))?;

        parse_free_dict_json(query, &val).ok_or_else(|| "Free Dictionary 无匹配词条".into())
    }
}

/// 长句或无词条命中时，直接复用 LiteKit 现有的统一翻译引擎。
pub async fn translate_sentence_fallback(
    text: &str,
    kind: LocalTranslatorKind,
    custom_api: &CustomApiConfig,
    models_root: &std::path::Path,
) -> Result<(String, String), String> {
    match kind {
        LocalTranslatorKind::OnlineFree => {
            let engine = OnlineFreeTranslator::new()?;
            let (zh, provider) = engine.translate_with_source(text).await?;
            Ok((zh, format!("在线翻译 · {provider}")))
        }
        _ => {
            let engine = UnifiedTranslator::start(kind, custom_api, models_root).await?;
            let label = engine.label().to_string();
            let res = engine.translate(text).await;
            engine.shutdown();
            let translated = res?;
            Ok((translated, label))
        }
    }
}

/// 按需调用用户配置的自定义 AI 接口进行单词语境拆解 / 词根助记（不自动消耗 Token）。
pub async fn explain_word_with_custom_ai(
    word: &str,
    cfg: &CustomApiConfig,
) -> Result<String, String> {
    let api_base = cfg.api_base.trim();
    let model = cfg.model.trim();
    let api_key = cfg.api_key.trim();
    if api_base.is_empty() || model.is_empty() || api_key.is_empty() {
        return Err("请先在「设置」页完整填写自定义 AI 翻译接口（地址、模型与 API Key）".into());
    }

    let endpoint = build_chat_completions_url(api_base);
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(18))
        .build()
        .map_err(|e| format!("初始化 AI 请求客户端失败: {e}"))?;

    let payload = json!({
        "model": model,
        "messages": [
            {
                "role": "system",
                "content": "你是精炼的英汉词典助手。用简洁的中文分三点解析用户查询的词或短语：1) 核心含义与常见语境；2) 词根词缀或记忆技巧（如适用）；3) 2句地道实用例句（附中文）。总字数控制在 220 字以内，不要寒暄。"
            },
            {
                "role": "user",
                "content": format!("请解析：{word}")
            }
        ],
        "temperature": 0.3,
        "max_tokens": 360,
        "stream": false
    });

    let resp = client
        .post(&endpoint)
        .bearer_auth(api_key)
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("请求 AI 详解失败: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        let brief: String = body.chars().take(120).collect();
        return Err(format!("AI 接口返回 HTTP {status}: {brief}"));
    }

    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("解析 AI 详解响应失败: {e}"))?;
    let text = val
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "AI 未返回有效解析内容".to_string())?;
    Ok(text)
}

pub fn parse_youdao_json(query: &str, val: &Value) -> Option<DictLookupResult> {
    let mut headword = query.trim().to_string();
    let mut phonetic_uk = String::new();
    let mut phonetic_us = String::new();
    let mut exam_tags: Vec<String> = Vec::new();
    let mut meanings: Vec<DictMeaning> = Vec::new();
    let mut forms: Vec<DictWordForm> = Vec::new();
    let mut examples: Vec<DictExample> = Vec::new();

    // 1. 英汉词典主块 `ec`
    if let Some(ec) = val.get("ec") {
        if let Some(exams) = ec.get("exam_type").and_then(Value::as_array) {
            for e in exams.iter().filter_map(Value::as_str) {
                let t = e.trim();
                if !t.is_empty() && !exam_tags.iter().any(|x| x == t) {
                    exam_tags.push(t.to_string());
                }
            }
        }
        if let Some(w) = ec
            .get("word")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
        {
            if let Some(rp) = w.get("return-phrase").and_then(|v| v.get("l")).and_then(|v| v.get("i")).and_then(Value::as_str) {
                if !rp.trim().is_empty() {
                    headword = rp.trim().to_string();
                }
            }
            if let Some(uk) = w.get("ukphone").and_then(Value::as_str) {
                phonetic_uk = uk.trim().to_string();
            }
            if let Some(us) = w.get("usphone").and_then(Value::as_str) {
                phonetic_us = us.trim().to_string();
            }
            if phonetic_uk.is_empty() && phonetic_us.is_empty() {
                if let Some(p) = w.get("phone").and_then(Value::as_str) {
                    phonetic_uk = p.trim().to_string();
                    phonetic_us = p.trim().to_string();
                }
            }

            if let Some(trs) = w.get("trs").and_then(Value::as_array) {
                for item in trs {
                    let text = item
                        .get("tr")
                        .and_then(Value::as_array)
                        .and_then(|a| a.first())
                        .and_then(|v| v.get("l"))
                        .and_then(|v| v.get("i"))
                        .and_then(Value::as_array)
                        .and_then(|a| a.first())
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    if text.is_empty() {
                        continue;
                    }
                    push_pos_meaning(&mut meanings, text);
                }
            }

            if let Some(wfs) = w.get("wfs").and_then(Value::as_array) {
                for wf_item in wfs {
                    if let Some(wf) = wf_item.get("wf") {
                        let name = wf.get("name").and_then(Value::as_str).unwrap_or("").trim();
                        let value = wf.get("value").and_then(Value::as_str).unwrap_or("").trim();
                        if !name.is_empty() && !value.is_empty() {
                            forms.push(DictWordForm {
                                label: name.to_string(),
                                value: value.to_string(),
                            });
                        }
                    }
                }
            }
        }
    }

    // 2. 汉英词典块 `ce`（当用户输入中文查英文时）
    if meanings.is_empty() {
        if let Some(ce_word) = val
            .get("ce")
            .and_then(|c| c.get("word"))
            .and_then(Value::as_array)
            .and_then(|a| a.first())
        {
            if let Some(trs) = ce_word.get("trs").and_then(Value::as_array) {
                let mut defs = Vec::new();
                for item in trs {
                    if let Some(arr) = item
                        .get("tr")
                        .and_then(Value::as_array)
                        .and_then(|a| a.first())
                        .and_then(|v| v.get("l"))
                        .and_then(|v| v.get("i"))
                        .and_then(Value::as_array)
                    {
                        let joined: String = arr
                            .iter()
                            .filter_map(|node| {
                                node.as_str()
                                    .or_else(|| node.get("#text").and_then(Value::as_str))
                            })
                            .collect::<Vec<_>>()
                            .join(" ")
                            .trim()
                            .to_string();
                        if !joined.is_empty() {
                            defs.push(joined);
                        }
                    }
                }
                if !defs.is_empty() {
                    meanings.push(DictMeaning {
                        pos: "英译".into(),
                        definitions: defs,
                    });
                }
            }
        }
    }

    // 3. 网络释义兜底 `web_trans`
    if meanings.is_empty() {
        if let Some(wt) = val
            .get("web_trans")
            .and_then(|w| w.get("web-translation"))
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|f| f.get("trans"))
            .and_then(Value::as_array)
        {
            let defs: Vec<String> = wt
                .iter()
                .filter_map(|t| t.get("value").and_then(Value::as_str))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .take(4)
                .collect();
            if !defs.is_empty() {
                meanings.push(DictMeaning {
                    pos: "释义".into(),
                    definitions: defs,
                });
            }
        }
    }

    // 4. 双语例句 `blng_sents_part`
    if let Some(pairs) = val
        .get("blng_sents_part")
        .and_then(|b| b.get("sentence-pair"))
        .and_then(Value::as_array)
    {
        for p in pairs.iter().take(3) {
            let en = p
                .get("sentence")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let zh = p
                .get("sentence-translation")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if !en.is_empty() && !zh.is_empty() {
                examples.push(DictExample {
                    en: en.to_string(),
                    zh: zh.to_string(),
                });
            }
        }
    }

    if meanings.is_empty() && examples.is_empty() {
        return None;
    }

    let encoded = url_encode_word(&headword);
    let is_cn = is_primarily_chinese(&headword);
    Some(DictLookupResult {
        query: query.trim().to_string(),
        mode: "word".into(),
        status: "done".into(),
        headword,
        phonetic_uk,
        phonetic_us,
        audio_uk_url: if is_cn {
            String::new()
        } else {
            format!("https://dict.youdao.com/dictvoice?audio={encoded}&type=1")
        },
        audio_us_url: if is_cn {
            String::new()
        } else {
            format!("https://dict.youdao.com/dictvoice?audio={encoded}&type=2")
        },
        exam_tags,
        meanings,
        forms,
        examples,
        sentence_translation: String::new(),
        source_label: "在线词典".into(),
        elapsed_ms: 0,
        error: None,
    })
}

fn parse_free_dict_json(query: &str, val: &Value) -> Option<DictLookupResult> {
    let entry = val.as_array()?.first()?;
    let headword = entry
        .get("word")
        .and_then(Value::as_str)
        .unwrap_or(query.trim())
        .to_string();

    let mut phonetic = entry
        .get("phonetic")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .trim_matches('/')
        .to_string();
    let mut audio_url = String::new();
    if let Some(phonetics) = entry.get("phonetics").and_then(Value::as_array) {
        for p in phonetics {
            if phonetic.is_empty() {
                if let Some(t) = p.get("text").and_then(Value::as_str) {
                    phonetic = t.trim().trim_matches('/').to_string();
                }
            }
            if audio_url.is_empty() {
                if let Some(a) = p.get("audio").and_then(Value::as_str) {
                    if a.starts_with("http") {
                        audio_url = a.to_string();
                    }
                }
            }
        }
    }

    let mut meanings = Vec::new();
    let mut examples = Vec::new();
    if let Some(ms) = entry.get("meanings").and_then(Value::as_array) {
        for m in ms {
            let pos = m
                .get("partOfSpeech")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let mut defs = Vec::new();
            if let Some(ds) = m.get("definitions").and_then(Value::as_array) {
                for d in ds.iter().take(3) {
                    if let Some(def_text) = d.get("definition").and_then(Value::as_str) {
                        defs.push(def_text.trim().to_string());
                    }
                    if examples.len() < 3 {
                        if let Some(ex) = d.get("example").and_then(Value::as_str) {
                            examples.push(DictExample {
                                en: ex.trim().to_string(),
                                zh: String::new(),
                            });
                        }
                    }
                }
            }
            if !defs.is_empty() {
                meanings.push(DictMeaning {
                    pos,
                    definitions: defs,
                });
            }
        }
    }

    if meanings.is_empty() {
        return None;
    }

    let encoded = url_encode_word(&headword);
    Some(DictLookupResult {
        query: query.trim().to_string(),
        mode: "word".into(),
        status: "done".into(),
        headword,
        phonetic_uk: phonetic.clone(),
        phonetic_us: phonetic,
        audio_uk_url: if audio_url.is_empty() {
            format!("https://dict.youdao.com/dictvoice?audio={encoded}&type=1")
        } else {
            audio_url.clone()
        },
        audio_us_url: if audio_url.is_empty() {
            format!("https://dict.youdao.com/dictvoice?audio={encoded}&type=2")
        } else {
            audio_url
        },
        exam_tags: Vec::new(),
        meanings,
        forms: Vec::new(),
        examples,
        sentence_translation: String::new(),
        source_label: "Free Dictionary".into(),
        elapsed_ms: 0,
        error: None,
    })
}

fn push_pos_meaning(out: &mut Vec<DictMeaning>, line: &str) {
    let (pos, rest) = if let Some(dot) = line.find('.') {
        if dot > 0 && dot <= 8 {
            let p = &line[..=dot];
            if p.trim_end_matches('.')
                .chars()
                .all(|c| c.is_ascii_alphabetic() || c == '&' || c == '/')
            {
                let r = line[dot + 1..].trim();
                if !r.is_empty() {
                    (p, r)
                } else {
                    ("", line)
                }
            } else {
                ("", line)
            }
        } else {
            ("", line)
        }
    } else {
        ("", line)
    };

    if let Some(existing) = out.iter_mut().find(|m| m.pos == pos) {
        existing.definitions.push(rest.to_string());
    } else {
        out.push(DictMeaning {
            pos: pos.to_string(),
            definitions: vec![rest.to_string()],
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_words_and_sentences() {
        assert!(is_word_like_query("ephemeral"));
        assert!(is_word_like_query("look up"));
        assert!(is_word_like_query("词典"));
        assert!(!is_word_like_query("This is a full sentence."));
        assert!(!is_word_like_query("one two three four words"));
        assert!(!is_word_like_query("这是一句很长的中文句子"));
    }

    #[test]
    fn parses_youdao_word_payload() {
        let sample = json!({
            "ec": {
                "exam_type": ["CET6", "IELTS"],
                "word": [{
                    "return-phrase": { "l": { "i": "ephemeral" } },
                    "ukphone": "ɪ'femərəl",
                    "usphone": "ɪ'femərəl",
                    "trs": [
                        { "tr": [{ "l": { "i": ["adj. 短暂的，转瞬即逝的"] } }] }
                    ],
                    "wfs": [
                        { "wf": { "name": "复数", "value": "ephemerals" } }
                    ]
                }]
            },
            "blng_sents_part": {
                "sentence-pair": [
                    {
                        "sentence": "Fame in the world of rock and pop is largely ephemeral.",
                        "sentence-translation": "摇滚和流行音乐界的名声大多是转瞬即逝的。"
                    }
                ]
            }
        });
        let res = parse_youdao_json("ephemeral", &sample).unwrap();
        assert_eq!(res.headword, "ephemeral");
        assert_eq!(res.phonetic_us, "ɪ'femərəl");
        assert_eq!(res.exam_tags, vec!["CET6", "IELTS"]);
        assert_eq!(res.meanings[0].pos, "adj.");
        assert_eq!(res.forms[0].value, "ephemerals");
        assert_eq!(res.examples.len(), 1);
    }
}
