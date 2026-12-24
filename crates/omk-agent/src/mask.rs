//! 증거에 실을 글 가리기 — 식별자는 이 PC 의 열쇠로 해시하고, 이름은 짧게 자르되 비밀이나 경로처럼 보이면 싣지 않는다.

use omk_bridge_conn::device_id::keyed_hash;

/// 이름 하나의 상한(bytes).
const NAME_MAX: usize = 128;
const HIDDEN: &str = "[REDACTED]";
/// 이만큼 이어진 영숫자에 글자와 숫자가 섞여 있으면 꼴을 모르는 열쇠로 본다.
const RUN_MAX: usize = 32;
/// 열쇠의 앞머리(소문자) — 서버의 가림 규칙(`utils/redact.ts`)이 아는 것과 널리 쓰는 것.
const KEY_HEADS: [&str; 22] = [
    "omk_live_",
    "omk_test_",
    "sk-",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "xoxa-",
    "xoxb-",
    "xoxp-",
    "xoxr-",
    "xoxs-",
    "akia",
    "aiza",
    "eyj",
    "hf_",
    "bearer ",
    "basic ",
    "-----begin",
];
/// 앞머리 뒤에 이만큼은 이어져야 열쇠다.
const KEY_TAIL_MIN: usize = 6;

/// 알려진 꼴의 열쇠, 주소, 이메일이 들었는가.
pub(crate) fn known_secret(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    let key = |head: &str| {
        low.match_indices(head).any(|(i, _)| {
            let starts = !low[..i].ends_with(|c: char| c.is_ascii_alphanumeric());
            let tail = low[i + head.len()..].bytes();
            let tail = tail.take_while(|b| b.is_ascii_graphic() || *b == b' ');
            starts && tail.count() >= KEY_TAIL_MIN
        })
    };
    let mail = |word: &str| {
        word.split_once('@')
            .is_some_and(|(who, host)| !who.is_empty() && host.contains('.'))
    };
    low.contains("://") || low.split_whitespace().any(mail) || KEY_HEADS.iter().any(|h| key(h))
}

fn long_run(text: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric()).any(|run| {
        let has = |f: fn(&u8) -> bool| run.as_bytes().iter().any(f);
        run.len() >= RUN_MAX && has(u8::is_ascii_digit) && has(u8::is_ascii_alphabetic)
    })
}

/// 이 PC 의 경로인가 — `Qwen/Qwen3` 같은 모델 이름의 `/` 는 경로가 아니다.
fn local_path(text: &str) -> bool {
    let drive = matches!(text.as_bytes(), [d, b':', b'/', ..] if d.is_ascii_alphabetic());
    text.starts_with(['/', '~']) || text.contains('\\') || drive
}

/// 가리는 법 한 벌. 열쇠를 담으므로 Debug 를 두지 않는다.
pub struct Mask {
    key: String,
}

impl Mask {
    /// `key` 는 이 PC 밖으로 나가지 않는 난수다 — 그래서 받은 쪽이 흔한 경로를 대입해 풀 수 없다.
    pub fn new(key: String) -> Mask {
        Mask { key }
    }

    /// 식별자의 해시. 종류가 다르면 같은 글자라도 다르다.
    pub fn id(&self, kind: &str, value: &str) -> String {
        keyed_hash(&self.key, &format!("{kind}\0{value}"))
    }

    /// 그대로 실어도 되는 이름(모델 id)만 그대로 둔다.
    pub(crate) fn name(&self, text: &str) -> String {
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        if known_secret(&text) || long_run(&text) {
            HIDDEN.to_owned()
        } else if local_path(&text) {
            format!("path:{}", self.id("path", &text))
        } else {
            text[..text.floor_char_boundary(NAME_MAX)].to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{HIDDEN, Mask};

    #[test]
    fn names_pass_and_secrets_and_paths_do_not() {
        let m = Mask::new("k".into());
        for ok in [
            "Qwen/Qwen3-32B-Instruct",
            "hasa:big-model-2026-01-01-thinking-high",
            "local-llm:m",
            "task-12345678",
            "model@20260101",
        ] {
            assert_eq!(m.name(ok), ok);
        }
        for bad in [
            "omk_live_SYNTHETIC",
            "x sk-SYNTHETIC-0123",
            "ghp_SYNTHETIC0123",
            "AKIASYNTHETIC0123",
            "eyJSYNTHETIC.a.b",
            "Bearer SYNTHETIC",
            "-----BEGIN PRIVATE KEY-----",
            "name@example.com",
            "https://example.com/m",
            "db://u:p@localhost",
            "m-0123456789abcdef0123456789abcdef",
        ] {
            assert_eq!(m.name(bad), HIDDEN, "{bad}");
        }
        for path in ["/home/someone/m", "~/m", "C:\\Users\\someone", "d:/m"] {
            let n = m.name(path);
            assert!(n.starts_with("path:") && !n.contains("someone"), "{n}");
        }
        assert_eq!(m.name("a\u{1b}\nb"), "ab");
        assert!(m.name(&"가".repeat(100)).len() <= 128);
    }

    #[test]
    fn hashes_differ_by_kind_and_by_key() {
        let (a, b) = (Mask::new("a".into()), Mask::new("b".into()));
        assert_eq!(a.id("repo", "/x"), a.id("repo", "/x"));
        assert_ne!(a.id("repo", "/x"), a.id("path", "/x"));
        assert_ne!(a.id("repo", "/x"), b.id("repo", "/x"));
    }
}
