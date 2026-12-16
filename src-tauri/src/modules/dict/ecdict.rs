use std::path::Path;
use std::sync::{Mutex, OnceLock};

use rusqlite::{Connection, OpenFlags};

use super::types::{DictLookupResult, DictMeaning, DictSuggestion, DictWordForm};

#[derive(Debug, Clone)]
struct FreqIndexEntry {
    sw: String,
    word: String,
    brief: String,
    frq: i32,
}

/// 本地 ECDICT 全量离线词典引擎（只读 SQLite + 高频词内存二分索引，微秒级前缀联想）。
pub struct EcdictEngine {
    conn: Mutex<Connection>,
    freq_index: OnceLock<Vec<FreqIndexEntry>>,
}

#[derive(Debug, Clone)]
struct RawEcdictRow {
    word: String,
    phonetic: String,
    definition: String,
    translation: String,
    collins: i32,
    oxford: i32,
    tag: String,
    exchange: String,
}

impl EcdictEngine {
    pub fn open(db_path: &Path) -> Result<Self, String> {
        let conn = Connection::open_with_flags(
            db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| format!("打开离线词库失败 ({}): {e}", db_path.display()))?;
        let _ = conn.pragma_update(None, "mmap_size", 67_108_864_i64);
        Ok(Self {
            conn: Mutex::new(conn),
            freq_index: OnceLock::new(),
        })
    }

    #[cfg(test)]
    pub fn from_connection(conn: Connection) -> Self {
        Self {
            conn: Mutex::new(conn),
            freq_index: OnceLock::new(),
        }
    }

    fn load_freq_index(&self, conn: &Connection) -> &[FreqIndexEntry] {
        self.freq_index.get_or_init(|| {
            let mut entries = Vec::with_capacity(32_000);
            if let Ok(mut stmt) = conn.prepare(
                "SELECT sw, word, translation, frq FROM stardict WHERE frq > 0 ORDER BY sw ASC",
            ) {
                if let Ok(rows) = stmt.query_map([], |r| {
                    let sw: String = r.get(0)?;
                    let word: String = r.get(1)?;
                    let trans: Option<String> = r.get(2)?;
                    let frq: i32 = r.get(3)?;
                    Ok((sw, word, trans.unwrap_or_default(), frq))
                }) {
                    for (sw, word, trans, frq) in rows.flatten() {
                        entries.push(FreqIndexEntry {
                            sw,
                            word,
                            brief: first_brief_line(&trans),
                            frq,
                        });
                    }
                }
            }
            entries.sort_unstable_by(|a, b| a.sw.cmp(&b.sw));
            entries
        })
    }

    /// 精确查询单词（自动支持大小写无关与词形还原）。
    pub fn lookup(&self, query: &str) -> Option<DictLookupResult> {
        let cleaned = query.trim();
        if cleaned.is_empty() {
            return None;
        }
        let guard = self.conn.lock().ok()?;
        let row = query_exact_row(&guard, cleaned)?;

        // 若当前词条本身是变形词（exchange 中包含 0:lemma），尝试补全原形信息
        let lemma_word = extract_lemma_from_exchange(&row.exchange);
        let lemma_row = lemma_word
            .as_deref()
            .filter(|lw| !lw.eq_ignore_ascii_case(&row.word))
            .and_then(|lw| query_exact_row(&guard, lw));

        let mut forms = parse_exchange_forms(&row.exchange);
        if let Some(ref lr) = lemma_row {
            if !forms.iter().any(|f| f.value.eq_ignore_ascii_case(&lr.word)) {
                forms.insert(
                    0,
                    DictWordForm {
                        label: "原型".into(),
                        value: lr.word.clone(),
                    },
                );
            }
        }

        let meanings = parse_ecdict_meanings(&row.translation, &row.definition);
        let exam_tags = parse_exam_tags(&row.tag, row.collins, row.oxford);
        let phonetic = row.phonetic.trim().to_string();
        let encoded_word = url_encode_word(&row.word);

        Some(DictLookupResult {
            query: cleaned.to_string(),
            mode: "word".into(),
            status: "done".into(),
            headword: row.word,
            phonetic_uk: phonetic.clone(),
            phonetic_us: phonetic,
            audio_uk_url: format!("https://dict.youdao.com/dictvoice?audio={encoded_word}&type=1"),
            audio_us_url: format!("https://dict.youdao.com/dictvoice?audio={encoded_word}&type=2"),
            exam_tags,
            meanings,
            forms,
            examples: Vec::new(),
            sentence_translation: String::new(),
            source_label: "ECDICT 离线词库".into(),
            elapsed_ms: 0,
            error: None,
        })
    }

    /// 微秒级前缀联想补全（优先从高频词内存索引 O(log N) 二分检索，不足时回退 SQLite 缓存语句）。
    pub fn suggest(&self, prefix: &str, limit: usize) -> Vec<DictSuggestion> {
        let cleaned: String = prefix
            .trim()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect();
        if cleaned.len() < 2 || limit == 0 {
            return Vec::new();
        }
        let Ok(guard) = self.conn.lock() else {
            return Vec::new();
        };

        let index = self.load_freq_index(&guard);
        if !index.is_empty() {
            let start = index.partition_point(|e| e.sw.as_str() < cleaned.as_str());
            let mut matched: Vec<&FreqIndexEntry> = Vec::new();
            for entry in &index[start..] {
                if !entry.sw.starts_with(cleaned.as_str()) {
                    break;
                }
                matched.push(entry);
            }
            if matched.len() >= limit {
                matched.sort_unstable_by(|a, b| {
                    a.frq
                        .cmp(&b.frq)
                        .then_with(|| a.word.len().cmp(&b.word.len()))
                });
                return matched
                    .into_iter()
                    .take(limit)
                    .map(|e| DictSuggestion {
                        word: e.word.clone(),
                        brief: e.brief.clone(),
                    })
                    .collect();
            }
        }

        let upper = format!("{cleaned}\u{FFFF}");
        let mut stmt = match guard.prepare_cached(
            "SELECT word, translation FROM stardict
             WHERE sw >= ?1 AND sw < ?2
             ORDER BY (CASE WHEN frq > 0 THEN frq ELSE 999999 END) ASC, length(word) ASC
             LIMIT ?3",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };

        let rows = stmt.query_map((cleaned.as_str(), upper.as_str(), limit as i64), |r| {
            let word: String = r.get(0)?;
            let translation: Option<String> = r.get(1)?;
            Ok((word, translation.unwrap_or_default()))
        });

        let Ok(iter) = rows else {
            return Vec::new();
        };

        iter.flatten()
            .map(|(word, trans)| DictSuggestion {
                word,
                brief: first_brief_line(&trans),
            })
            .collect()
    }
}

fn query_exact_row(conn: &Connection, word: &str) -> Option<RawEcdictRow> {
    let sql_exact = "SELECT word, phonetic, definition, translation, collins, oxford, tag, exchange
                     FROM stardict WHERE word = ?1 LIMIT 1";
    if let Some(r) = run_single_row(conn, sql_exact, word) {
        return Some(r);
    }
    let lower = word.to_lowercase();
    if lower != word {
        if let Some(r) = run_single_row(conn, sql_exact, &lower) {
            return Some(r);
        }
    }
    // 使用 ECDICT 内置的 stripword (sw) 索引做大小写与连字符无关回退
    let sw: String = lower
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if !sw.is_empty() {
        let sql_sw = "SELECT word, phonetic, definition, translation, collins, oxford, tag, exchange
                      FROM stardict WHERE sw = ?1 ORDER BY length(word) ASC LIMIT 1";
        if let Some(r) = run_single_row(conn, sql_sw, &sw) {
            return Some(r);
        }
    }
    None
}

fn run_single_row(conn: &Connection, sql: &str, param: &str) -> Option<RawEcdictRow> {
    let mut stmt = conn.prepare_cached(sql).ok()?;
    stmt.query_row([param], |r| {
        Ok(RawEcdictRow {
            word: r.get::<_, String>(0)?,
            phonetic: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            definition: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            translation: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
            collins: r.get::<_, Option<i32>>(4)?.unwrap_or(0),
            oxford: r.get::<_, Option<i32>>(5)?.unwrap_or(0),
            tag: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
            exchange: r.get::<_, Option<String>>(7)?.unwrap_or_default(),
        })
    })
    .ok()
}

pub fn parse_ecdict_meanings(translation: &str, definition: &str) -> Vec<DictMeaning> {
    let source = if !translation.trim().is_empty() {
        translation
    } else {
        definition
    };
    let normalized = source.replace("\\n", "\n");
    let mut out: Vec<DictMeaning> = Vec::new();

    for raw_line in normalized.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let (pos, rest) = split_pos_prefix(line);
        if let Some(existing) = out.iter_mut().find(|m| m.pos == pos) {
            existing.definitions.push(rest.to_string());
        } else {
            out.push(DictMeaning {
                pos: pos.to_string(),
                definitions: vec![rest.to_string()],
            });
        }
    }
    out
}

fn split_pos_prefix(line: &str) -> (&str, &str) {
    // 识别如 "n. 苹果", "vt. 接受", "adj. 美丽的", "[计] 缓存"
    if let Some(dot_idx) = line.find('.') {
        if dot_idx > 0 && dot_idx <= 8 {
            let prefix = &line[..=dot_idx];
            if prefix
                .trim_end_matches('.')
                .chars()
                .all(|c| c.is_ascii_alphabetic() || c == '&' || c == '/')
            {
                let rest = line[dot_idx + 1..].trim();
                if !rest.is_empty() {
                    return (prefix, rest);
                }
            }
        }
    }
    ("", line)
}

pub fn parse_exam_tags(tag: &str, collins: i32, oxford: i32) -> Vec<String> {
    let mut tags = Vec::new();
    for tok in tag.split_whitespace() {
        let label = match tok.to_ascii_lowercase().as_str() {
            "zk" => Some("中考"),
            "gk" => Some("高考"),
            "cet4" => Some("CET4"),
            "cet6" => Some("CET6"),
            "ky" => Some("考研"),
            "toefl" => Some("TOEFL"),
            "ielts" => Some("IELTS"),
            "gre" => Some("GRE"),
            _ => None,
        };
        if let Some(l) = label {
            if !tags.iter().any(|x| x == l) {
                tags.push(l.to_string());
            }
        }
    }
    if oxford > 0 {
        tags.push("牛津3000".into());
    }
    if collins > 0 {
        tags.push(format!("柯林斯 {collins}★"));
    }
    tags
}

pub fn parse_exchange_forms(exchange: &str) -> Vec<DictWordForm> {
    let mut out = Vec::new();
    for part in exchange.split('/') {
        let Some((code, val)) = part.split_once(':') else {
            continue;
        };
        let v = val.trim();
        if v.is_empty() {
            continue;
        }
        let label = match code.trim() {
            "0" => "原型",
            "p" => "过去式",
            "d" => "过去分词",
            "i" => "现在分词",
            "3" => "第三人称单数",
            "r" => "比较级",
            "t" => "最高级",
            "s" => "复数",
            _ => continue,
        };
        out.push(DictWordForm {
            label: label.into(),
            value: v.to_string(),
        });
    }
    out
}

fn extract_lemma_from_exchange(exchange: &str) -> Option<String> {
    for part in exchange.split('/') {
        if let Some(("0", val)) = part.split_once(':') {
            let v = val.trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

fn first_brief_line(trans: &str) -> String {
    let normalized = trans.replace("\\n", "\n");
    normalized
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .chars()
        .take(36)
        .collect()
}

pub fn url_encode_word(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    for b in word.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_test_engine() -> EcdictEngine {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE stardict (
                id INTEGER PRIMARY KEY,
                word VARCHAR(64) NOT NULL UNIQUE,
                sw VARCHAR(64) NOT NULL,
                phonetic VARCHAR(64),
                definition TEXT,
                translation TEXT,
                pos VARCHAR(16),
                collins INTEGER DEFAULT 0,
                oxford INTEGER DEFAULT 0,
                tag VARCHAR(64),
                bnc INTEGER DEFAULT NULL,
                frq INTEGER DEFAULT NULL,
                exchange TEXT
            );
            INSERT INTO stardict (word, sw, phonetic, definition, translation, collins, oxford, tag, frq, exchange)
            VALUES
              ('ephemeral', 'ephemeral', 'ɪ''femərəl', 'a. lasting a very short time', 'adj. 短暂的，转瞬即逝的\\nn. 短命的事物', 2, 0, 'ielts toefl gre', 12000, 's:ephemerals'),
              ('went', 'went', 'went', '', 'v. 去（go 的过去式）', 0, 0, '', 200, '0:go/1:p'),
              ('go', 'go', 'ɡəʊ', '', 'vi. 去，走', 5, 1, 'zk gk cet4', 50, 'p:went/d:gone/i:going/3:goes');",
        )
        .unwrap();
        EcdictEngine::from_connection(conn)
    }

    #[test]
    fn looks_up_word_tags_and_forms() {
        let engine = build_test_engine();
        let res = engine.lookup("Ephemeral").unwrap();
        assert_eq!(res.headword, "ephemeral");
        assert_eq!(res.meanings.len(), 2);
        assert_eq!(res.meanings[0].pos, "adj.");
        assert!(res.exam_tags.contains(&"IELTS".to_string()));
        assert!(res.exam_tags.contains(&"柯林斯 2★".to_string()));
        assert_eq!(res.forms[0].label, "复数");
        assert_eq!(res.forms[0].value, "ephemerals");
    }

    #[test]
    fn resolves_lemma_and_prefix_suggestions() {
        let engine = build_test_engine();
        let went = engine.lookup("went").unwrap();
        assert!(went.forms.iter().any(|f| f.label == "原型" && f.value == "go"));

        let sugg = engine.suggest("eph", 5);
        assert_eq!(sugg.len(), 1);
        assert_eq!(sugg[0].word, "ephemeral");
    }
}
