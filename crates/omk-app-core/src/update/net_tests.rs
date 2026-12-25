//! 새 판을 묻고 받는 길을 실제 응답으로 본다 — 없는 배포, 받은 파일의 대조, 끊긴 응답, 다른 곳으로 보내는 응답.
#![allow(clippy::unwrap_used)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;

use super::{Choice, Os, UpdateBlock, check, check_with, fetch};
use crate::key;
use crate::l10n::Text;
use crate::signature::tests::{pair, sign};
use crate::staging::Staged;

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
        os: Os::Mac,
        size: None,
        signatures: vec![],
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
        check_with(&url, "0.8.0", Os::Mac, &[]).await,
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
    assert_eq!(
        check_with(&url, "0.8.0", Os::Mac, &[]).await,
        Ok(Choice::None)
    );
    let (url, _t) = serve(reply("500 Internal Server Error", "{}"));
    assert!(check_with(&url, "0.8.0", Os::Mac, &[]).await.is_err());
    // 주소가 틀려 다른 페이지가 왔으면 작든 크든 같은 말이다 — 설치 파일이 알린 크기보다 크다는 말이 아니다.
    for len in [10, 1024 * 1024 + 1] {
        let (url, _t) = serve(reply("200 OK", &"<".repeat(len)));
        assert_eq!(
            check_with(&url, "0.8.0", Os::Mac, &[]).await,
            Err(Text::key(key!("tasks.err.decode"))),
            "{len}"
        );
    }
}

#[tokio::test]
async fn only_a_file_that_matches_is_kept() {
    let dir = temp("sha");
    let (url, t) = serve(reply("200 OK", "new app"));
    let staged = fetch(&url, &block(SHA), &dir, &[]).await.unwrap();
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
        assert!(fetch(&url, &block(SHA), &dir, &[]).await.is_err(), "{r}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "{r}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

fn unsigned<T>() -> Result<T, Text> {
    Err(Text::key(key!("update.signature")))
}

fn refused(version: &str) -> Result<Choice, Text> {
    Ok(Choice::Refused(version.to_owned()))
}

/// 그 블록을 `version` 판이라고 내주는 서버.
fn manifest(b: &UpdateBlock, version: &str) -> String {
    let data = serde_json::json!({"data": {"macos": {
        "version": version, "file": b.file, "sha256": b.sha256, "size": b.size, "signatures": b.signatures,
    }}});
    serve(reply("200 OK", &data.to_string())).0
}

/// 제품이 부르는 길은 묻은 공개 키로 본다.
#[tokio::test]
async fn the_product_refuses_an_update_without_our_signature() {
    let mut other = block(SHA);
    other.size = Some(7);
    sign(&mut other, &pair(1).0);
    for b in [block(SHA), other] {
        let url = manifest(&b, "9.0.0");
        assert_eq!(check(&url, "0.9.0", Os::Mac).await, refused("9.0.0"));
    }
}

#[tokio::test]
async fn with_a_key_only_a_signed_new_version_is_offered() {
    let ((k, public), (other, _)) = (pair(1), pair(2));
    let mut good = block(SHA);
    good.size = Some(7);
    let mut wrong = good.clone();
    sign(&mut good, &k);
    sign(&mut wrong, &other);
    let keys = [public.as_str()];
    let ask = async |url: String, current| check_with(&url, current, Os::Mac, &keys).await;
    let v = "9.0.0";
    assert_eq!(
        ask(manifest(&good, v), "0.8.0").await,
        Ok(Choice::Update(good.clone()))
    );
    assert_eq!(ask(manifest(&wrong, v), "0.8.0").await, refused(v));
    assert_eq!(ask(manifest(&block(SHA), v), "0.8.0").await, refused(v));
    // 서명한 판의 숫자만 올려 새 판이라고 한다.
    assert_eq!(ask(manifest(&good, "9.0.1"), v).await, refused("9.0.1"));
    // 확인되지 않은 글이라 메뉴에 보일 만큼만 남긴다.
    let long = format!("9{}", ".1".repeat(250));
    let cut = refused(&long[..20]);
    assert_eq!(ask(manifest(&wrong, &long), v).await, cut);
    // 새 판이 아니면 서명과 상관없이 그대로 최신이다.
    assert_eq!(ask(manifest(&wrong, v), v).await, Ok(Choice::Latest));
}

#[tokio::test]
async fn with_a_key_only_the_signed_file_is_kept() {
    let (k, public) = pair(1);
    let keys = [public.as_str()];
    let dir = temp("sig");
    // 서명이 없으면 묻지도 않는다(그 주소에는 아무것도 없다).
    let none = fetch("http://127.0.0.1:1", &block(SHA), &dir, &keys).await;
    assert_eq!(none, unsigned::<Staged>());
    assert!(!dir.exists());
    // 알린 것보다 크면 다 받지 않고 그치고, 작으면 받은 뒤에 버린다. 까닭은 둘 다 파일이 다르다는 것이다.
    for (size, why) in [
        (7, None),
        (6, Some(key!("update.tooLarge"))),
        (8, Some(key!("update.checksum"))),
    ] {
        let mut b = block(SHA);
        b.size = Some(size);
        sign(&mut b, &k);
        let (url, _t) = serve(reply("200 OK", "new app"));
        let got = fetch(&url, &b, &dir, &keys).await;
        assert_eq!(got.as_ref().err(), why.map(Text::key).as_ref(), "{size}");
        if let Ok(s) = got {
            s.discard();
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
