/// 检测字符是否属于日语假名（平假名、片假名、半角片假名）或韩语谚文。
pub fn is_kana_or_hangul(ch: char) -> bool {
    matches!(
        ch,
        '\u{3040}'..='\u{309F}' // 平假名
            | '\u{30A0}'..='\u{30FF}' // 片假名
            | '\u{31F0}'..='\u{31FF}' // 片假名语音扩展
            | '\u{FF66}'..='\u{FF9F}' // 半角片假名
            | '\u{AC00}'..='\u{D7AF}' // 韩文音节
            | '\u{1100}'..='\u{11FF}' // 韩文字母
            | '\u{3130}'..='\u{318F}' // 韩文兼容字母
    )
}

/// 判断文本是否本身已为纯中文（含汉字且不含拉丁字母、日语假名或韩语谚文），无需二次翻译。
pub fn is_primarily_chinese(s: &str) -> bool {
    let mut cjk = 0usize;
    let mut foreign = 0usize;
    for ch in s.chars() {
        if is_kana_or_hangul(ch) || ch.is_ascii_alphabetic() {
            foreign += 1;
        } else if ('\u{4E00}'..='\u{9FFF}').contains(&ch) {
            cjk += 1;
        } else if ch.is_alphabetic() {
            // 西里尔字母、阿拉伯字母、带音标拉丁字母等其他外语文字
            foreign += 1;
        }
    }
    cjk > 0 && foreign == 0
}

/// 清理 ASR 特殊标签（如 `<|...|>`、`[BLANK_AUDIO]`、`[Music]`、`(music)`）、Unicode Emoji、音效符号与多余空白。
pub fn clean_subtitle_text(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    // 1. 清理类似 <|en|><|transcribe|> 的特殊控制标记
    while let Some(start) = s.find("<|") {
        if let Some(end_rel) = s[start..].find("|>") {
            let end = start + end_rel + 2;
            s.replace_range(start..end, "");
        } else {
            break;
        }
    }
    // 2. 清理 Whisper 常见的方括号/圆括号非语音音效标签（如 [BLANK_AUDIO]、[Music]、(Applause)）
    s = strip_bracketed_non_speech(&s);

    // 3. 剥离所有 Emoji、音符、鼓掌等象形符号；若清理后无任何有效文字/数字（仅剩标点）则返回空串
    let cleaned = strip_emojis_and_symbols(&s);
    if !cleaned.chars().any(|c| c.is_alphanumeric()) {
        return String::new();
    }
    cleaned
}

fn strip_bracketed_non_speech(input: &str) -> String {
    let mut out = input.to_string();
    for (open, close) in [('[', ']'), ('(', ')')] {
        loop {
            let Some(start) = out.find(open) else { break };
            let Some(rel_end) = out[start + 1..].find(close) else {
                break;
            };
            let end = start + 1 + rel_end + 1;
            let inner = out[start + 1..start + 1 + rel_end].trim().to_ascii_lowercase();
            let is_non_speech = matches!(
                inner.as_str(),
                "blank_audio"
                    | "music"
                    | "music playing"
                    | "applause"
                    | "laughter"
                    | "laughing"
                    | "silence"
                    | "inaudible"
                    | "cheering"
                    | "sigh"
                    | "cough"
                    | "noise"
                    | "sound"
                    | "bgm"
            ) || inner.contains("music")
                || inner.contains("applause")
                || inner.contains("blank_audio");
            if is_non_speech {
                out.replace_range(start..end, " ");
            } else {
                break;
            }
        }
    }
    out
}

pub fn strip_emojis_and_symbols(input: &str) -> String {
    let filtered: String = input
        .chars()
        .filter(|&ch| !is_emoji_or_noise_symbol(ch))
        .collect();
    let mut out = String::with_capacity(filtered.len());
    let mut prev_space = false;
    for ch in filtered.trim().chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out
}

fn is_emoji_or_noise_symbol(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x200D
            | 0x20E3
            | 0x231A..=0x231B
            | 0x23E9..=0x23FA
            | 0x2600..=0x27BF
            | 0xFE0E..=0xFE0F
            | 0x1F000..=0x1FAFF
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_asr_tags_and_emojis() {
        assert_eq!(
            clean_subtitle_text("<|en|><|HAPPY|> 😊 Hello world! [Music] 🎼👏 你好！"),
            "Hello world! 你好！"
        );
        assert_eq!(
            clean_subtitle_text("<|ja|><|NEUTRAL|><|Speech|><|withitn|>今日はいい天気ですね。"),
            "今日はいい天気ですね。"
        );
        assert_eq!(clean_subtitle_text("<|en|><|BGM|> [BLANK_AUDIO] ... ♪ "), "");
    }

    #[test]
    fn distinguishes_japanese_and_korean_from_pure_chinese() {
        assert!(is_primarily_chinese("今天天气真不错！"));
        assert!(!is_primarily_chinese("今日はいい天気ですね。"));
        assert!(!is_primarily_chinese("안녕하세요 반갑습니다"));
        assert!(!is_primarily_chinese("Hello world"));
    }
}
