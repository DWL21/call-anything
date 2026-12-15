// A pause can start recognition without giving the assistant the floor.
#[derive(Debug, PartialEq, Eq)]
pub enum Boundary {
    Quiet,
    Unfinished,
    Complete,
}

pub fn classify(transcript: &str, action: &str) -> Boundary {
    let words = transcript
        .trim()
        .trim_end_matches(|c: char| !c.is_alphanumeric());
    let normalized: String = words.chars().filter(|c| c.is_alphanumeric()).collect();
    if action == "silence"
        || normalized.is_empty()
        || matches!(
            normalized.as_str(),
            "잠깐"
                | "잠시만"
                | "잠깐만"
                | "잠시만요"
                | "잠깐만요"
                | "기다려줘"
                | "기다려주세요"
                | "생각좀할게요"
        )
        || normalized
            .chars()
            .all(|c| matches!(c, '어' | '음' | '으' | '흠' | '아'))
    {
        return Boundary::Quiet;
    }
    // Keep a complete short answer (e.g. a count, a place or yes/no) valid.
    let last = words.split_whitespace().next_back().unwrap_or_default();
    let connective = matches!(
        last,
        "그리고"
            | "그런데"
            | "근데"
            | "그니까"
            | "그러니까"
            | "아니그게"
            | "그러면"
            | "아니면"
            | "그래서"
            | "예를들면"
    ) || [
        "하려고",
        "하려는데",
        "하다가",
        "하고나서",
        "하고서",
        "명이랑",
        "개랑",
        "잔이랑",
        "잔하고",
        "인분이랑",
        "개하고",
        "개에다가",
    ]
    .iter()
    .any(|end| normalized.ends_with(end));
    if connective || action == "continue" {
        Boundary::Unfinished
    } else {
        Boundary::Complete
    }
}

// A short pause separates words without retransmitting seconds of silence.
pub fn join(previous: Option<Vec<u8>>, audio: Vec<u8>) -> Vec<u8> {
    const LIMIT: usize = 30 * 32_000;
    const GAP: usize = 4 * 640;
    let Some(mut prev) = previous else {
        return audio;
    };
    if prev.len() + GAP + audio.len() > LIMIT {
        return audio;
    }
    prev.resize(prev.len() + GAP, 0);
    prev.extend(audio);
    prev
}

#[test]
fn korean_turns() {
    use Boundary::*;
    for s in ["김치찌개 두 개랑…", "그리고,", "그런데", "커피 한 잔이랑"] {
        assert_eq!(classify(s, "edit"), Unfinished);
    }
    assert_eq!(classify("서울에서 부산까지", "continue"), Unfinished);
    for s in ["어, 음…", "잠시만요.", "음..."] {
        assert_eq!(classify(s, "reply"), Quiet);
    }
    for s in [
        "아니",
        "네",
        "두 개",
        "포장이요.",
        "알려 줄래?",
        "김치찌개 두 개랑 된장찌개 한 개요.",
    ] {
        assert_eq!(classify(s, "reply"), Complete)
    }
}
#[test]
fn preserves_audio_across_hesitation() {
    let combined = join(Some(vec![1; 640]), vec![2; 640]);
    assert!(combined.starts_with(&[1; 640]) && combined.ends_with(&[2; 640]));
    assert_eq!(join(Some(vec![1; 30 * 32_000]), vec![3; 640]), vec![3; 640]);
}
