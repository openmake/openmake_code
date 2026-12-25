//! 증거에 실을 글 가리기 — 식별자는 이 PC 의 열쇠로 해시하고, 모델 id 는 비밀이나 경로처럼 보이면 싣지 않는다.

use omk_bridge_conn::device_id::keyed_hash;

/// 모델 id 의 상한(bytes).
const NAME_MAX: usize = 128;
const HIDDEN: &str = "[REDACTED]";
/// 이 PC 의 파일인 모델 — 해시도 싣지 않는다. PC 마다 달라 서버가 쓸 곳이 없다.
const LOCAL: &str = "local";
/// 모델 파일의 끝과, 모델을 두는 폴더의 흔한 이름(소문자) — 이런 것이 든 `/` 는 `제공자/모델` 이 아니라 이 PC 의 경로다.
const FILE_ENDS: [&str; 7] = [
    ".gguf",
    ".ggml",
    ".safetensors",
    ".bin",
    ".pt",
    ".pth",
    ".onnx",
];
const FOLDERS: [&str; 7] = [
    "models",
    "model",
    "weights",
    "checkpoints",
    "downloads",
    "users",
    "home",
];
/// 이만큼 이어진 영숫자에 글자와 숫자가 섞여 있으면 꼴을 모르는 열쇠로 본다.
const RUN_MAX: usize = 32;
/// 널리 쓰는 열쇠의 앞머리(소문자).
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

/// 어디인지 다 적은 이 PC 의 경로인가 — 마지막 조각도 사용자의 이름일 수 있다. `d:/m` 이나 `제공자:/m` 처럼 `:` 뒤에서 시작하기도 한다.
fn local_path(text: &str) -> bool {
    let starts = |part: &str| part.starts_with(['/', '\\', '~', '.']);
    text.split(':').any(starts)
}

/// `://` 뒤의 마지막 조각 — 호스트, 사용자와 비밀번호, 앞의 경로, `?` 와 `#` 뒤는 버린다. 호스트뿐이거나 `/` 를 `%2F` 로 적었으면 `None`.
fn url_end(rest: &str) -> Option<&str> {
    let path = rest.split(['?', '#']).next()?;
    let (_, last) = path.trim_end_matches('/').rsplit_once('/')?;
    (!last.contains('%')).then_some(last)
}

/// 이 PC 의 상대 경로면 마지막 조각만 — `models/x.gguf` 는 `x.gguf` 다. `Qwen/Qwen3` 이나 `openrouter/a/b` 의 `/` 는 경로가 아니고,
/// `models/<이름>` 은 제공자가 쓰는 id 다(`models/gemini-1.5-pro`).
fn last_piece(part: &str) -> &str {
    let whole = part.trim_end_matches(['/', '\\']);
    let low = whole.to_ascii_lowercase();
    let first = low.split('/').next().unwrap_or_default();
    let theirs = first == "models" && low.matches('/').count() == 1;
    let here = whole.contains('\\')
        || FOLDERS.contains(&first) && !theirs
        || FILE_ENDS.iter().any(|e| low.ends_with(e));
    match whole.rfind(['/', '\\']) {
        Some(i) if here => &whole[i + 1..],
        _ => part,
    }
}

/// 서버에 알릴 모델 id — 증거와 지침 요청이 같은 것을 쓴다.
pub fn model_name(id: &str) -> String {
    let id: String = id.chars().filter(|c| !c.is_control()).collect();
    let id = match id.split_once("://") {
        Some((scheme, _)) if scheme.to_ascii_lowercase().ends_with("file") => {
            return LOCAL.to_owned();
        }
        Some((_, rest)) => url_end(rest).unwrap_or(HIDDEN),
        None => &id,
    };
    if local_path(id) {
        LOCAL.to_owned()
    } else if known_secret(id) || long_run(id) {
        HIDDEN.to_owned()
    } else {
        // `제공자:모델:꼬리표` 의 조각마다 본다.
        let mut id = id.split(':').map(last_piece).collect::<Vec<_>>().join(":");
        id.truncate(id.floor_char_boundary(NAME_MAX));
        id
    }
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
}

#[cfg(test)]
mod tests {
    use super::{HIDDEN, LOCAL, Mask, model_name};

    #[test]
    fn model_names_pass_and_secrets_and_paths_do_not() {
        for ok in [
            "Qwen/Qwen3-32B-Instruct",
            "hasa:big-model-2026-01-01-thinking-high",
            "local-llm:m",
            "task-12345678",
            "model@20260101",
            "openrouter/qwen/qwen3-32b:free",
            "accounts/x/models/llama-v3.1",
            "org/Llama-3-GGUF",
            "models/gemini-1.5-pro",
            "hasa:models/gemini-1.5-pro",
        ] {
            assert_eq!(model_name(ok), ok);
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
            "https://example.com",
            "http://localhost:8000/",
            "https://example.com/home%2Fsomeone%2Fm",
            "https://example.com/sk-SYNTHETIC-0123",
            "db://u:p@localhost",
            "m-0123456789abcdef0123456789abcdef",
        ] {
            assert_eq!(model_name(bad), HIDDEN, "{bad}");
        }
        for path in [
            "/home/someone/m",
            "/home/someone/0123456789abcdef0123456789abcdef",
            "~/m",
            "./m",
            "C:\\Users\\someone",
            "\\\\host\\share\\m",
            "../m.gguf",
            "d:/m",
            "vllm:/home/someone/m",
            "file:///home/someone/m",
            "vllm:FILE://host/someone/m",
            "http://localhost:8000/~someone",
        ] {
            assert_eq!(model_name(path), LOCAL, "{path}");
        }
        for (path, sent) in [
            ("models/x.gguf", "x.gguf"),
            ("someone-secret/work/x.Q4_K_M.GGUF", "x.Q4_K_M.GGUF"),
            ("models\\someone\\x", "x"),
            ("Models/someone/Qwen3-MLX/", "Qwen3-MLX"),
            ("local-llm:models/x.gguf:q4", "local-llm:x.gguf:q4"),
            ("http://someone-pc:8000/m", "m"),
            ("vllm:https://u:p@example.com/a/m:q4/?key=1#x", "m:q4"),
        ] {
            assert_eq!(model_name(path), sent, "{path}");
        }
        assert_eq!(model_name("a\u{1b}\nb"), "ab");
        assert!(model_name(&"가".repeat(100)).len() <= 128);
    }

    #[test]
    fn hashes_differ_by_kind_and_by_key() {
        let (a, b) = (Mask::new("a".into()), Mask::new("b".into()));
        assert_eq!(a.id("repo", "/x"), a.id("repo", "/x"));
        assert_ne!(a.id("repo", "/x"), a.id("path", "/x"));
        assert_ne!(a.id("repo", "/x"), b.id("repo", "/x"));
    }
}
