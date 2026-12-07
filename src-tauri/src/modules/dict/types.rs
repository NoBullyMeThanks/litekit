use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DictMeaning {
    pub pos: String,
    pub definitions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DictExample {
    pub en: String,
    pub zh: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DictWordForm {
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DictSuggestion {
    pub word: String,
    pub brief: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DictLookupResult {
    pub query: String,
    /// "word" | "sentence"
    pub mode: String,
    /// "idle" | "loading" | "done" | "error"
    pub status: String,
    pub headword: String,
    pub phonetic_uk: String,
    pub phonetic_us: String,
    pub audio_uk_url: String,
    pub audio_us_url: String,
    pub exam_tags: Vec<String>,
    pub meanings: Vec<DictMeaning>,
    pub forms: Vec<DictWordForm>,
    pub examples: Vec<DictExample>,
    pub sentence_translation: String,
    pub source_label: String,
    pub elapsed_ms: u64,
    pub error: Option<String>,
}

impl DictLookupResult {
    pub fn idle() -> Self {
        Self {
            query: String::new(),
            mode: "word".into(),
            status: "idle".into(),
            headword: String::new(),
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
            elapsed_ms: 0,
            error: None,
        }
    }

    pub fn loading(query: &str, mode: &str) -> Self {
        Self {
            query: query.to_string(),
            mode: mode.to_string(),
            status: "loading".into(),
            headword: query.to_string(),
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
            elapsed_ms: 0,
            error: None,
        }
    }
}
