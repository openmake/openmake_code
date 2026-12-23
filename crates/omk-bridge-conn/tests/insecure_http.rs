//! 암호화 없는 원격 서버 주소에는 소켓도 헤더도 만들지 않는다 — TS `insecure-http.test.ts`.
//! 종전에는 `http://` 원격 주소에도 API key 를 실어 붙었다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use omk_bridge_conn::connection::BridgeConnection;
use omk_bridge_conn::endpoints::{PLAIN_REMOTE_REFUSED_ERROR, is_plain_remote_bridge};
use support::fake::{ServerOpts, record_into};
use support::scenario::{env, options, run, settle};

const REMOTE: [&str; 7] = [
    "http://example.com",
    "HTTP://example.com",
    " http://192.0.2.10:52416",
    "ws://example.com",
    "WS://example.com",
    "http://localhost.example.com",
    "http://127.0.0.1@example.com",
];
const FINE: [&str; 6] = [
    "https://example.com",
    "wss://example.com",
    "http://localhost:52416",
    "ws://localhost:1",
    "http://127.0.0.1:1",
    "ws://[::1]:1",
];

/// (헤더를 만든 횟수, 상태 (코드, 글), 재연결 예약 수).
fn connect(url: &str, allow: bool) -> (usize, Vec<(String, String)>, usize) {
    let mut got = None;
    run(async {
        let e = env(ServerOpts::default());
        let mut o = options(&e);
        o.server_url = url.to_owned();
        o.allow_insecure_http = allow;
        let made = Arc::new(AtomicUsize::new(0));
        let m = Arc::clone(&made);
        o.headers = Box::new(move || {
            m.fetch_add(1, Ordering::SeqCst);
            Err("그만".to_owned())
        });
        let rec = record_into(&mut o);
        let conn = BridgeConnection::new(o);
        conn.connect();
        settle().await;
        let seen = rec.read(|r| {
            let all = r.statuses.iter();
            let all = all.map(|s| (s.code.as_str().to_owned(), s.text.clone()));
            (all.collect(), r.delays.len())
        });
        got = Some((made.load(Ordering::SeqCst), seen.0, seen.1));
    });
    got.unwrap()
}

#[test]
fn plain_remote_is_refused_before_headers() {
    for url in REMOTE {
        assert!(is_plain_remote_bridge(url), "{url}");
        let why = PLAIN_REMOTE_REFUSED_ERROR.to_owned();
        let want = (0, vec![("auth_error".to_owned(), why)], 0);
        assert_eq!(connect(url, false), want, "{url}");
    }
}

#[test]
fn encrypted_local_or_allowed_addresses_go_on() {
    for (url, allow) in FINE
        .map(|u| (u, false))
        .into_iter()
        .chain([(REMOTE[0], true)])
    {
        assert_eq!(is_plain_remote_bridge(url), allow, "{url}");
        assert_eq!(connect(url, allow).0, 1, "{url}");
    }
}
