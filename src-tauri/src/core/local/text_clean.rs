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
    if is_likely_asr_hallucination(&cleaned) {
        return String::new();
    }
    cleaned
}

/// 识别典型的 ASR 静音/伴奏幻觉（仅整句命中时过滤，绝不误伤正常长句）：
/// 1) 常见字幕制作/订阅模板幻觉；
/// 2) 极短纯语气噪声单字/单音节（在伴奏或鼓点上极易误出）；
/// 3) 同一个词或短音节连续复读 >= 4 次的解码死循环。
pub fn is_likely_asr_hallucination(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    let norm: String = trimmed
        .chars()
        .filter(|&c| {
            c.is_alphanumeric()
                || c.is_whitespace()
                || ('\u{4E00}'..='\u{9FFF}').contains(&c)
                || is_kana_or_hangul(c)
        })
        .collect::<String>()
        .to_lowercase();
    let compact = norm.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.is_empty() {
        return true;
    }

    // 1. 常见片尾/字幕组/订阅幻觉整句黑名单
    const EXACT_HALLUCINATIONS: &[&str] = &[
        "thank you for watching",
        "thanks for watching",
        "thank you for listening",
        "thanks for listening",
        "please subscribe",
        "subscribe to my channel",
        "like and subscribe",
        "don't forget to subscribe",
        "dont forget to subscribe",
        "subtitles by",
        "translated by",
        "transcribed by",
        "captioning provided by",
        "amara org",
        "mbc",
        "mbc news",
        "uh",
        "um",
        "hmm",
        "hm",
        "ah",
        "mhm",
        "mm",
        "呃",
        "嗯",
        "啊",
        "哦",
        "唔",
        "感谢收看",
        "谢谢收看",
        "感谢观看",
        "谢谢观看",
        "请不吝点赞",
        "订阅我的频道",
        "字幕由",
        "ご視聴ありがとうございました",
        "ご視聴ありがとうございます",
        "チャンネル登録お願いします",
        "チャンネル登録よろしくお願いします",
        "시청해 주셔서 감사합니다",
        "구독과 좋아요",
    ];
    if EXACT_HALLUCINATIONS.iter().any(|&h| compact == h) {
        return true;
    }
    if compact.starts_with("subtitles by ")
        || compact.starts_with("translated by ")
        || compact.starts_with("captioning by ")
        || compact.starts_with("字幕由")
    {
        return true;
    }

    // 2. 复读幻觉检测（例如 "la la la la" / "oh oh oh oh" / "的 的 的 的" / "ああああ"）
    let words: Vec<&str> = compact.split_whitespace().collect();
    if words.len() >= 4 {
        let mut run = 1usize;
        for pair in words.windows(2) {
            if pair[0] == pair[1] {
                run += 1;
                if run >= 4 {
                    return true;
                }
            } else {
                run = 1;
            }
        }
    }
    let no_space_chars: Vec<char> = compact.chars().filter(|c| !c.is_whitespace()).collect();
    if no_space_chars.len() >= 4 {
        let mut run = 1usize;
        for pair in no_space_chars.windows(2) {
            if pair[0] == pair[1] {
                run += 1;
                if run >= 4 {
                    return true;
                }
            } else {
                run = 1;
            }
        }
    }

    false
}

/// 在模型已给出「疑似伴奏/非人声」（如 SenseVoice `<|BGM|>` 或 Whisper `no_speech_prob` 偏高）时，
/// 额外拦截高频单短词音乐幻觉（正常清晰对白里这些词会被保留，仅在伴奏/低置信度语境下拦截）。
pub fn is_soft_bgm_hallucination(text: &str) -> bool {
    if is_likely_asr_hallucination(text) {
        return true;
    }
    let norm: String = text
        .trim()
        .chars()
        .filter(|&c| {
            c.is_alphanumeric()
                || c.is_whitespace()
                || ('\u{4E00}'..='\u{9FFF}').contains(&c)
                || is_kana_or_hangul(c)
        })
        .collect::<String>()
        .to_lowercase();
    let compact = norm.split_whitespace().collect::<Vec<_>>().join(" ");
    matches!(
        compact.as_str(),
        "you"
            | "thank you"
            | "thanks"
            | "yeah"
            | "yes"
            | "oh"
            | "hey"
            | "the"
            | "a"
            | "i"
            | "la"
            | "na"
            | "bye"
            | "bye bye"
            | "so"
            | "okay"
            | "ok"
            | "谢谢"
            | "谢谢你"
            | "好的"
            | "是的"
            | "好"
            | "的"
            | "了"
            | "吧"
            | "吗"
            | "呢"
            | "ありがとう"
            | "ありがとうございます"
            | "はい"
            | "감사합니다"
    )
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

    #[test]
    fn filters_music_and_repetition_hallucinations_without_dropping_real_speech() {
        assert_eq!(clean_subtitle_text("Thanks for watching!"), "");
        assert_eq!(clean_subtitle_text("la la la la"), "");
        assert_eq!(clean_subtitle_text("啊啊啊啊"), "");
        assert_eq!(clean_subtitle_text("嗯"), "");
        assert_eq!(clean_subtitle_text("Thank you."), "Thank you.");
        assert!(is_soft_bgm_hallucination("Thank you."));
        assert!(is_soft_bgm_hallucination("You."));
        assert!(!is_soft_bgm_hallucination("Let's check the realtime subtitle output."));
    }
}
