//! 개발 서버가 시작하며 찍는 글에서 브라우저로 열 주소를 찾는다.
//!
//! 터미널 제어 글을 걷은 뒤 `http://`·`https://` 로 시작하는 주소만 본다. `localhost:3000` 처럼
//! 스킴이 없는 글은 추측하지 않고, 사용자 정보가 든 주소는 내지 않는다.

/// 찾은 주소의 개수 상한 — 이 PC 의 것과 바깥의 것을 따로 센다. 설치 기록의 바깥 주소가 앞에 쌓여도 이 PC 의 것을 찾는다.
const FOUND_MAX: usize = 32;

/// 주소 하나의 바이트 상한 — 넘으면 버린다.
const URL_MAX_BYTES: usize = 2_048;

/// 서버 출력에서 찾은 주소 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundUrl {
    /// 열 주소 — 모든 주소에 붙은 것(`0.0.0.0`, `[::]`)은 호스트를 `localhost` 로 바꾼 것.
    pub url: String,
    /// 이 PC 에서만 열리는 주소인가.
    pub loopback: bool,
}

/// 색 코드를 걷고 `http://`·`https://` 로 시작하는 주소를 찾는다 — 나온 차례, 같은 것은 한 번.
pub fn find_urls(output: &str) -> Vec<FoundUrl> {
    let mut found: Vec<FoundUrl> = Vec::new();
    scan(output, &mut |url, _exposed| {
        let same = found.iter().filter(|f| f.loopback == url.loopback).count();
        if same < FOUND_MAX && !found.contains(&url) {
            found.push(url);
        }
        found.iter().filter(|f| f.loopback).count() < FOUND_MAX
    });
    found
}

/// 같은 망에서도 열릴 수 있는 주소가 있는가 — 모든 주소에 붙은 것(`0.0.0.0`, `[::]`)과 사설망의 주소만이다. 개발 서버는 문서의 주소도 찍는다.
pub fn is_exposed(output: &str) -> bool {
    let mut exposed = false;
    scan(output, &mut |_url, here| {
        exposed |= here;
        !exposed
    });
    exposed
}

/// 걷은 글에서 주소 후보를 차례로 `visit` 에 넘긴다 — `visit` 이 거짓을 돌려주면 멈춘다.
/// 둘째 인자는 그 주소가 같은 망에서도 열릴 수 있는가다. 자르는 자리는 모두 ASCII 글자의
/// 경계이거나 글자 단위로 센 자리라, 여러 바이트 글자가 섞여도 패닉하지 않는다.
fn scan(output: &str, visit: &mut dyn FnMut(FoundUrl, bool) -> bool) {
    let text = strip_controls(output);
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        if !rest.starts_with("http://") && !rest.starts_with("https://") {
            at += rest.chars().next().map_or(1, char::len_utf8);
            continue;
        }
        let end = rest
            .char_indices()
            .find(|(_, c)| is_end(*c))
            .map_or(rest.len(), |(i, _)| i);
        at += end;
        if let Some((url, exposed)) = parse(trim_end(&rest[..end]))
            && !visit(url, exposed)
        {
            break;
        }
    }
}

/// 주소가 끝나는 글자인가.
fn is_end(c: char) -> bool {
    c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '<' | '>' | '`')
}

/// 터미널 제어 글(CSI·OSC·그 밖의 `ESC` + 글자 하나)을 걷는다.
fn strip_controls(output: &str) -> String {
    let mut out = String::with_capacity(output.len());
    let mut chars = output.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.next() {
            None => break,
            Some('[') => {
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                let mut escaped = false;
                for c in chars.by_ref() {
                    if c == '\u{7}' || (escaped && c == '\\') {
                        break;
                    }
                    escaped = c == '\u{1b}';
                }
            }
            Some(_) => {}
        }
    }
    out
}

/// 끝의 문장 부호와, 짝이 남는 닫는 괄호를 뗀다.
fn trim_end(candidate: &str) -> &str {
    let (mut open_paren, mut close_paren, mut open_bracket, mut close_bracket) = (0, 0, 0, 0);
    for c in candidate.chars() {
        match c {
            '(' => open_paren += 1,
            ')' => close_paren += 1,
            '[' => open_bracket += 1,
            ']' => close_bracket += 1,
            _ => {}
        }
    }
    let mut end = candidate.len();
    while let Some(c) = candidate[..end].chars().next_back() {
        match c {
            '.' | ',' | ';' | ':' | '!' | '?' => {}
            ')' if open_paren < close_paren => close_paren -= 1,
            ']' if open_bracket < close_bracket => close_bracket -= 1,
            _ => break,
        }
        end -= c.len_utf8();
    }
    &candidate[..end]
}

/// 주소 하나를 가른다 — 버릴 주소면 `None`. 둘째 값은 같은 망에서도 열리는가다.
fn parse(candidate: &str) -> Option<(FoundUrl, bool)> {
    if candidate.len() > URL_MAX_BYTES {
        return None;
    }
    let authority_at = candidate.find("://")? + 3;
    let rest = &candidate[authority_at..];
    let authority_len = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_len];
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let (host, host_end) = host_of(authority, authority_at);
    if host.is_empty() {
        return None;
    }
    if host.eq_ignore_ascii_case("localhost") || host == "[::1]" || is_loopback_ipv4(host) {
        return Some((
            FoundUrl {
                url: candidate.to_owned(),
                loopback: true,
            },
            false,
        ));
    }
    if host == "0.0.0.0" || host == "[::]" {
        let url = format!(
            "{}localhost{}",
            &candidate[..authority_at],
            &candidate[host_end..]
        );
        return Some((
            FoundUrl {
                url,
                loopback: true,
            },
            true,
        ));
    }
    Some((
        FoundUrl {
            url: candidate.to_owned(),
            loopback: false,
        },
        is_private(host),
    ))
}

/// 사설망이나 링크 로컬의 주소인가.
fn is_private(host: &str) -> bool {
    if let Some(v6) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        // 링크 로컬에는 `%en0` 이 붙을 수 있다.
        let v6 = v6.split('%').next().unwrap_or_default();
        return v6.parse::<std::net::Ipv6Addr>().is_ok_and(|a| {
            a.is_unique_local()
                || a.is_unicast_link_local()
                || a.to_ipv4_mapped()
                    .is_some_and(|a| a.is_private() || a.is_link_local())
        });
    }
    host.parse::<std::net::Ipv4Addr>()
        .is_ok_and(|a| a.is_private() || a.is_link_local())
}

/// 호스트와, 주소 안에서 호스트가 끝나는 자리. 대괄호 뒤에 포트가 아닌 글이 붙었으면 전부를
/// 호스트로 본다 — `[::]evil.example` 을 `localhostevil.example` 로 바꾸어 이 PC 의 주소라고 하지 않는다.
fn host_of(authority: &str, authority_at: usize) -> (&str, usize) {
    if authority.starts_with('[') {
        let host_len = authority
            .find(']')
            .map_or(authority.len(), |close| close + 1);
        let after = &authority[host_len..];
        if after.is_empty() || after.strip_prefix(':').is_some_and(is_port) {
            return (&authority[..host_len], authority_at + host_len);
        }
        return (authority, authority_at + authority.len());
    }
    match authority.rfind(':') {
        Some(colon) if is_port(&authority[colon + 1..]) => {
            (&authority[..colon], authority_at + colon)
        }
        _ => (authority, authority_at + authority.len()),
    }
}

/// 포트 꼴(숫자뿐)인가.
fn is_port(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// 숫자 넷으로 된 IPv4 이고 첫째가 127 인가.
fn is_loopback_ipv4(host: &str) -> bool {
    let mut parts = host.split('.');
    let mut first_is_127 = false;
    for index in 0..4 {
        let Some(part) = parts.next() else {
            return false;
        };
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let value = part.bytes().fold(0u16, |v, b| v * 10 + u16::from(b - b'0'));
        if value > 255 {
            return false;
        }
        if index == 0 {
            first_is_127 = value == 127;
        }
    }
    parts.next().is_none() && first_is_127
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// 기대하는 주소와 `loopback`.
    type Expected = &'static [(&'static str, bool)];

    fn shown(output: &str) -> Vec<(String, bool)> {
        find_urls(output)
            .into_iter()
            .map(|f| (f.url, f.loopback))
            .collect()
    }

    fn check(line: usize, output: &str, expected: &[(&str, bool)], exposed: bool) {
        let expected: Vec<(String, bool)> = expected
            .iter()
            .map(|(url, loopback)| ((*url).to_owned(), *loopback))
            .collect();
        assert_eq!(shown(output), expected, "{line}째 줄");
        assert_eq!(is_exposed(output), exposed, "{line}째 줄의 is_exposed");
    }

    #[test]
    fn the_address_python_prints_is_found() {
        check(
            0,
            "Serving HTTP on 127.0.0.1 port 18731 (http://127.0.0.1:18731/) ...",
            &[("http://127.0.0.1:18731/", true)],
            false,
        );
    }

    #[test]
    fn the_all_addresses_address_python_prints_is_rewritten() {
        check(
            0,
            "Serving HTTP on :: port 18732 (http://[::]:18732/) ...",
            &[("http://localhost:18732/", true)],
            true,
        );
    }

    #[test]
    fn known_server_output_shapes_are_found() {
        let cases: [(&str, Expected, bool); 13] = [
            (
                "  ➜  Local:   http://localhost:5173/",
                &[("http://localhost:5173/", true)],
                false,
            ),
            (
                "  \x1b[32m➜\x1b[39m  \x1b[1mLocal\x1b[22m:   \x1b[36mhttp://localhost:\x1b[1m5173\x1b[22m/\x1b[39m",
                &[("http://localhost:5173/", true)],
                false,
            ),
            (
                "  ➜  Local:   http://localhost:5173/\n  ➜  Network: http://192.168.0.12:5173/",
                &[
                    ("http://localhost:5173/", true),
                    ("http://192.168.0.12:5173/", false),
                ],
                true,
            ),
            ("  ➜  Network: use --host to expose", &[], false),
            (
                "   - Local:        http://localhost:3000\n   - Network:      http://192.168.0.12:3000",
                &[
                    ("http://localhost:3000", true),
                    ("http://192.168.0.12:3000", false),
                ],
                true,
            ),
            (
                "Starting development server at http://127.0.0.1:8000/",
                &[("http://127.0.0.1:8000/", true)],
                false,
            ),
            (
                " * Running on all addresses (0.0.0.0)\n * Running on http://127.0.0.1:5000\n * Running on http://192.168.0.12:5000",
                &[
                    ("http://127.0.0.1:5000", true),
                    ("http://192.168.0.12:5000", false),
                ],
                true,
            ),
            (
                "INFO:     Uvicorn running on http://127.0.0.1:8000 (Press CTRL+C to quit)",
                &[("http://127.0.0.1:8000", true)],
                false,
            ),
            (
                "INFO:     Uvicorn running on http://0.0.0.0:8000 (Press CTRL+C to quit)",
                &[("http://localhost:8000", true)],
                true,
            ),
            (
                "<i> [webpack-dev-server] Loopback: http://localhost:8080/\n<i> [webpack-dev-server] On Your Network (IPv6): http://[fe80::1]:8080/",
                &[
                    ("http://localhost:8080/", true),
                    ("http://[fe80::1]:8080/", false),
                ],
                true,
            ),
            (
                "* Listening on http://[::1]:3000",
                &[("http://[::1]:3000", true)],
                false,
            ),
            ("Server listening on port 3000", &[], false),
            ("Listening on 0.0.0.0:3000", &[], false),
        ];
        for (index, (output, expected, exposed)) in cases.into_iter().enumerate() {
            check(index + 1, output, expected, exposed);
        }
    }

    #[test]
    fn boundary_cases_are_handled() {
        let cases: [(usize, &str, Expected, bool); 14] = [
            (
                14,
                "ready: http://localhost:3000.",
                &[("http://localhost:3000", true)],
                false,
            ),
            (
                15,
                "see (http://localhost:3000/a(b))",
                &[("http://localhost:3000/a(b)", true)],
                false,
            ),
            (
                16,
                "Open <http://localhost:4321/> in your browser",
                &[("http://localhost:4321/", true)],
                false,
            ),
            (
                17,
                "{\"url\": \"http://localhost:3000/api\", \"ok\": true}",
                &[("http://localhost:3000/api", true)],
                false,
            ),
            (18, "proxy http://user:pw@localhost:8080/ ready", &[], false),
            (
                19,
                "http://localhost:3000\nhttp://localhost:3000",
                &[("http://localhost:3000", true)],
                false,
            ),
            (
                20,
                "https://localhost:8443/app?x=1#top",
                &[("https://localhost:8443/app?x=1#top", true)],
                false,
            ),
            (
                21,
                "http://LOCALHOST:3000/",
                &[("http://LOCALHOST:3000/", true)],
                false,
            ),
            (
                22,
                "http://localhost.example.com:3000/",
                &[("http://localhost.example.com:3000/", false)],
                false,
            ),
            (
                23,
                "\x1b]8;;http://evil.example/\x1b\\http://localhost:3000/\x1b]8;;\x1b\\",
                &[("http://localhost:3000/", true)],
                false,
            ),
            (24, "http://", &[], false),
            (24, "http:///x", &[], false),
            (27, "", &[], false),
            (
                28,
                "http://127.evil.example:8080/",
                &[("http://127.evil.example:8080/", false)],
                false,
            ),
        ];
        for (line, output, expected, exposed) in cases {
            check(line, output, expected, exposed);
        }
    }

    #[test]
    fn an_address_longer_than_the_limit_is_dropped() {
        let output = format!("http://localhost/{}", "a".repeat(2_100));
        assert!(find_urls(&output).is_empty());
        assert!(!is_exposed(&output));
    }

    #[test]
    fn only_the_first_thirty_two_addresses_are_kept() {
        let output = (0..40)
            .map(|i| format!("http://localhost:{}/", 3000 + i))
            .collect::<Vec<_>>()
            .join("\n");
        let found = find_urls(&output);
        assert_eq!(found.len(), 32);
        assert_eq!(
            found.first().map(|f| f.url.as_str()),
            Some("http://localhost:3000/")
        );
        assert_eq!(
            found.last().map(|f| f.url.as_str()),
            Some("http://localhost:3031/")
        );
    }

    #[test]
    fn text_after_a_bracketed_host_is_not_this_machine() {
        for url in ["http://[::]evil.example/", "http://[::1]evil.example:80/"] {
            assert_eq!(shown(url), [(url.to_owned(), false)]);
            assert!(!is_exposed(url), "{url}");
        }
    }

    /// 개발 서버가 찍는 문서의 주소를 같은 망의 주소라고 하지 않는다.
    #[test]
    fn only_addresses_of_the_local_network_are_exposed() {
        for (url, exposed) in [
            ("https://vite.dev/guide", false),
            ("http://8.8.8.8/", false),
            ("http://[2001:db8::1]:80/", false),
            ("http://10.0.0.5:3000", true),
            ("http://172.16.0.1/", true),
            ("http://172.32.0.1/", false),
            ("http://169.254.1.1/", true),
            ("http://[fd00::1]:3000/", true),
            ("http://[fe80::1%en0]:3000/", true),
            ("http://[::ffff:192.168.0.2]/", true),
            ("http://0.0.0.0:3000/", true),
            ("http://[::]:3000/", true),
        ] {
            assert_eq!(is_exposed(url), exposed, "{url}");
        }
    }

    #[test]
    fn addresses_of_others_do_not_use_up_ours() {
        let mut output = (0..40)
            .map(|i| format!("https://docs.example/{i}\n"))
            .collect::<String>();
        output.push_str("http://localhost:3000/");
        let found = shown(&output);
        assert_eq!(found.len(), 33);
        assert_eq!(
            found.last(),
            Some(&("http://localhost:3000/".to_owned(), true))
        );
    }

    #[test]
    fn an_exposed_address_after_the_limit_is_still_seen() {
        let mut output = (0..40)
            .map(|i| format!("http://localhost:{}/\n", 3000 + i))
            .collect::<String>();
        assert!(!is_exposed(&output));
        output.push_str("http://192.168.0.12:3000/");
        assert!(is_exposed(&output));
    }

    #[test]
    fn a_link_ends_at_the_last_escape_or_the_bell() {
        for end in ["\x1b\x1b\\", "\x1b\x07", "\x07"] {
            let output = format!("\x1b]8;;http://evil.example/{end}http://localhost:3000/");
            assert_eq!(
                shown(&output),
                [("http://localhost:3000/".to_owned(), true)],
                "{end:?}"
            );
        }
    }

    #[test]
    fn unfinished_control_sequences_do_not_panic() {
        assert!(find_urls("서버 \x1b").is_empty());
        assert!(find_urls("\x1b]8;;http://evil.example/").is_empty());
        check(
            0,
            "➜ 서버 http://localhost:3000/",
            &[("http://localhost:3000/", true)],
            false,
        );
    }
}
