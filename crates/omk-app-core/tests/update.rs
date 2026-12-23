//! 새 판을 묻고 받는 길을 실제 응답으로 본다 — 없는 배포, 받은 파일의 대조, 끊긴 응답, 다른 곳으로 보내는 응답.
#![allow(clippy::unwrap_used)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;

use omk_app_core::update::{Choice, Os, UpdateBlock, check, fetch};

const FILE: &str = "OpenMake-Code-9.0.0-arm64.dmg";
/// `new app` 의 sha256.
const SHA: &str = "3e251d279782d6b3aff8badc87bbb7c56ab11550d8441c03ae951d1c9d759274";

/// 어느 길이든 같은 답을 하는 서버. 받은 요청(머리글 포함)을 돌려준다.
fn serve(reply: String) -> (String, std::thread::JoinHandle<String>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let t = std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        let mut lines = BufReader::new(s.try_clone().unwrap()).lines();
        let mut got = String::new();
        for line in lines.by_ref().map_while(Result::ok) {
            if line.is_empty() {
                break;
            }
            got += &format!("{line}\n");
        }
        (&s).write_all(reply.as_bytes()).unwrap();
        got
    });
    (url, t)
}

fn reply(status: &str, body: &str) -> String {
    let n = body.len();
    format!("HTTP/1.1 {status}\r\ncontent-length: {n}\r\nconnection: close\r\n\r\n{body}")
}

fn block(sha256: &str) -> UpdateBlock {
    UpdateBlock {
        version: "9.0.0".into(),
        file: FILE.into(),
        sha256: sha256.into(),
    }
}

fn temp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("omk-app-get-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[tokio::test]
async fn the_manifest_is_asked_without_a_key() {
    let body = format!(
        r#"{{"success":true,"data":{{"version":"9.9.9","macos":{{"version":"9.0.0","file":"{FILE}","sha256":"{SHA}"}}}}}}"#
    );
    let (url, t) = serve(reply("200 OK", &body));
    assert_eq!(
        check(&url, "0.8.0", Os::Mac).await,
        Ok(Choice::Update(block(SHA)))
    );
    let asked = t.join().unwrap().to_lowercase();
    assert!(
        asked.starts_with("get /api/desktop/latest http/1.1\n"),
        "{asked}"
    );
    assert!(!asked.contains("authorization") && !asked.contains("x-api-key"));
    // 배포가 없는 서버.
    let (url, _t) = serve(reply("404 Not Found", "{}"));
    assert_eq!(check(&url, "0.8.0", Os::Mac).await, Ok(Choice::None));
    let (url, _t) = serve(reply("500 Internal Server Error", "{}"));
    assert!(check(&url, "0.8.0", Os::Mac).await.is_err());
}

#[tokio::test]
async fn only_a_file_that_matches_is_kept() {
    let dir = temp("sha");
    let (url, t) = serve(reply("200 OK", "new app"));
    let staged = fetch(&url, &block(SHA), &dir).await.unwrap();
    assert!(staged.verify().is_ok());
    let got = staged.path;
    assert!(
        t.join()
            .unwrap()
            .starts_with(&format!("GET /api/desktop/download/{FILE} "))
    );
    assert_eq!(std::fs::read_to_string(&got).unwrap(), "new app");
    assert!(got.ends_with(FILE) && got.starts_with(&dir));
    std::fs::remove_dir_all(got.parent().unwrap()).unwrap();
    // 다른 내용, 도중에 끊긴 응답, 다른 곳으로 보내는 응답 — 아무것도 남기지 않는다.
    let cut = "HTTP/1.1 200 OK\r\ncontent-length: 99\r\n\r\nnew app".to_owned();
    let away = "HTTP/1.1 302 Found\r\nlocation: http://127.0.0.1:1/x\r\ncontent-length: 0\r\n\r\n";
    for r in [reply("200 OK", "other app"), cut, away.to_owned()] {
        let (url, _t) = serve(r.clone());
        assert!(fetch(&url, &block(SHA), &dir).await.is_err(), "{r}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "{r}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
