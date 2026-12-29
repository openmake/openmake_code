//! 공개 릴리스에서 묻고 받는 길 — 파일 하나를 고르는 것, 서명, 돌려보낸 곳. 릴리스는 이 PC 의 가짜 서버다.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use url::Url;

use super::super::{Choice, Os, UpdateBlock};
use super::{REDIRECTS, Releases, is_https, pick};
use crate::identity::UPDATE_PUBLIC_KEYS;
use crate::key;
use crate::l10n::Text;
use crate::signature::tests::{pair, sign};

const DMG: &str = "OpenMake-Code-9.0.0-arm64.dmg";
const EXE: &str = "OpenMake-Companion-Setup-9.0.0.exe";
/// `new app` 의 sha256.
const SHA: &str = "3e251d279782d6b3aff8badc87bbb7c56ab11550d8441c03ae951d1c9d759274";
const LIST: &str = "/releases/latest/download/SIGNATURES.json";

enum Page {
    Body(String),
    /// 여기로 돌려보낸다.
    To(String),
}

struct Site {
    url: String,
    pages: Arc<Mutex<BTreeMap<String, Page>>>,
    /// 받은 요청들(머리글 포함, 소문자).
    asked: Arc<Mutex<Vec<String>>>,
}

impl Site {
    fn new() -> Site {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let site = Site {
            url: format!("http://{}", l.local_addr().unwrap()),
            pages: Arc::default(),
            asked: Arc::default(),
        };
        let (pages, asked) = (Arc::clone(&site.pages), Arc::clone(&site.asked));
        std::thread::spawn(move || {
            for s in l.incoming().map_while(Result::ok) {
                let lines = BufReader::new(s.try_clone().unwrap()).lines();
                let got: Vec<String> = lines
                    .map_while(Result::ok)
                    .take_while(|l| !l.is_empty())
                    .collect();
                let Some(path) = got.first().and_then(|l| l.split(' ').nth(1)) else {
                    continue;
                };
                let reply = match pages.lock().unwrap().get(path) {
                    Some(Page::Body(b)) => {
                        format!("200 OK\r\ncontent-length: {}\r\n\r\n{b}", b.len())
                    }
                    Some(Page::To(to)) => {
                        format!("302 Found\r\nlocation: {to}\r\ncontent-length: 0\r\n\r\n")
                    }
                    None => "404 Not Found\r\ncontent-length: 0\r\n\r\n".to_owned(),
                };
                asked.lock().unwrap().push(got.join("\n").to_lowercase());
                let _ = (&s).write_all(format!("HTTP/1.1 {reply}").as_bytes());
            }
        });
        site
    }

    fn put(&self, path: &str, body: &str) {
        let body = Page::Body(body.to_owned());
        self.pages.lock().unwrap().insert(path.to_owned(), body);
    }

    fn send(&self, path: &str, to: &str) {
        let to = Page::To(to.to_owned());
        self.pages.lock().unwrap().insert(path.to_owned(), to);
    }

    fn count(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
}

fn block(os: Os, file: &str, seed: u8) -> UpdateBlock {
    let mut b = UpdateBlock {
        os,
        version: "9.0.0".into(),
        file: file.into(),
        sha256: SHA.into(),
        size: Some(7),
        signatures: vec![],
    };
    sign(&mut b, &pair(seed).0);
    b
}

fn entry(b: &UpdateBlock) -> Value {
    json!({"version": b.version, "os": b.os.block(), "sha256": b.sha256, "size": b.size, "signatures": b.signatures})
}

/// 릴리스가 싣는 것과 같은 꼴 — 앱 둘, CLI, 고지 파일.
fn list() -> Value {
    let cli = entry(&block(Os::Mac, "openmake-code-9.0.0-macos-arm64", 1));
    json!({
        DMG: entry(&block(Os::Mac, DMG, 1)),
        "openmake-code-9.0.0-macos-arm64": cli,
        "THIRD_PARTY_LICENSES-macos-arm64.txt": cli,
        EXE: entry(&block(Os::Windows, EXE, 1)),
    })
}

fn temp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("omk-app-rel-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[test]
fn only_the_app_of_this_os_is_picked() {
    let names = |v: &Value, os| pick(v, os).map(|b| b.map(|b| b.file));
    assert_eq!(names(&list(), Os::Mac), Ok(Some(DMG.to_owned())));
    assert_eq!(names(&list(), Os::Windows), Ok(Some(EXE.to_owned())));
    // 앱이 없는 릴리스.
    let mut none = list();
    none.as_object_mut().unwrap().remove(DMG);
    assert_eq!(names(&none, Os::Mac), Ok(None));
    // 앱이 둘이면 어느 것인지 정하지 않는다.
    let mut two = list();
    two["OpenMake-Code-9.0.1-arm64.dmg"] = two[DMG].clone();
    assert_eq!(names(&two, Os::Mac), Err(()));
    // 다른 OS 의 값이거나 읽을 수 없는 값.
    for (k, v) in [
        ("os", json!("windows")),
        ("version", json!("9.0.0-rc.1")),
        ("sha256", json!("ab")),
    ] {
        let mut bad = list();
        bad[DMG][k] = v;
        assert_eq!(names(&bad, Os::Mac), Err(()), "{k}");
    }
    assert_eq!(names(&json!([]), Os::Mac), Err(()));
}

#[tokio::test]
async fn only_a_signed_new_version_is_offered() {
    let site = Site::new();
    let r = Releases::at(&site.url);
    let public = pair(1).1;
    let keys = [public.as_str()];
    let ask = async |current| r.check_with(current, Os::Mac, &keys).await;
    // 릴리스가 없다.
    assert_eq!(ask("0.8.0").await, Ok(Choice::None));
    site.put(LIST, &list().to_string());
    let b = block(Os::Mac, DMG, 1);
    assert_eq!(ask("0.8.0").await, Ok(Choice::Update(b)));
    assert_eq!(ask("9.0.0").await, Ok(Choice::Latest));
    assert_eq!(ask("9.1.0").await, Ok(Choice::Latest));
    let refused = Ok(Choice::Refused("9.0.0".into()));
    // 묻은 키가 없는 빌드와, 다른 키로 서명한 릴리스.
    assert_eq!(r.check_with("0.8.0", Os::Mac, &[]).await, refused);
    assert_eq!(r.check("0.8.0", Os::Mac).await, refused);
    // 서명된 CLI 를 앱의 이름으로 내민다 — 이름도 서명 안에 있다.
    let mut cli = list();
    cli[DMG] = cli["openmake-code-9.0.0-macos-arm64"].clone();
    site.put(LIST, &cli.to_string());
    assert_eq!(ask("0.8.0").await, refused);
    site.put(LIST, "<html>");
    assert_eq!(ask("0.8.0").await, Err(Text::key(key!("tasks.err.decode"))));
    let asked = site.asked.lock().unwrap();
    assert!(
        asked
            .iter()
            .all(|a| !a.contains("authorization") && !a.contains("cookie"))
    );
}

#[tokio::test]
async fn the_file_comes_from_the_signed_version_and_must_match() {
    let site = Site::new();
    let r = Releases::at(&site.url);
    let public = pair(1).1;
    let keys = [public.as_str()];
    let dir = temp("file");
    let b = block(Os::Mac, DMG, 1);
    // 서명이 맞지 않으면 묻지도 않는다.
    for (b, keys) in [(&block(Os::Mac, DMG, 2), &keys[..]), (&b, &[])] {
        let got = r.fetch(b, &dir, keys).await;
        assert_eq!(got, Err(Text::key(key!("update.signature"))));
    }
    assert_eq!(site.count(), 0);
    let at = format!("/releases/download/v9.0.0/{DMG}");
    // GitHub 처럼 물음표 뒤의 값이 붙은 다른 주소로 돌려보낸다.
    site.send(&at, "/asset/1?sig=a%2Fb&x=1");
    site.put("/asset/1?sig=a%2Fb&x=1", "new app");
    let staged = r.fetch(&b, &dir, &keys).await.unwrap();
    assert!(staged.verify().is_ok() && staged.path.ends_with(DMG));
    staged.discard();
    for (body, why) in [
        ("old app", key!("update.checksum")),
        ("new", key!("update.checksum")),
        ("new app and more", key!("update.tooLarge")),
    ] {
        site.put("/asset/1?sig=a%2Fb&x=1", body);
        assert_eq!(
            r.fetch(&b, &dir, &keys).await,
            Err(Text::key(why)),
            "{body}"
        );
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_release_is_followed_only_so_far_and_only_over_https() {
    let site = Site::new();
    let mut r = Releases::at(&site.url);
    let moved = Err(Text::key(key!("update.github.moved")));
    let last = format!("/{REDIRECTS}");
    site.put(&last, &list().to_string());
    site.send(LIST, "/1");
    for i in 1..REDIRECTS {
        site.send(&format!("/{i}"), &format!("/{}", i + 1));
    }
    // 세 번까지는 간다.
    assert!(matches!(
        r.check("0.8.0", Os::Mac).await,
        Ok(Choice::Refused(_))
    ));
    assert_eq!(site.count(), REDIRECTS + 1);
    // 네 번째는 가지 않는다.
    site.send(&last, "/4");
    site.put("/4", &list().to_string());
    assert_eq!(r.check("0.8.0", Os::Mac).await, moved);
    assert_eq!(site.count(), 2 * (REDIRECTS + 1));
    // 암호화하지 않는 곳, 웹이 아닌 곳, 자리를 읽을 수 없는 곳.
    for to in ["http://example.com/x", "file:///etc/hosts", "https://"] {
        site.send(LIST, to);
        assert_eq!(r.check("0.8.0", Os::Mac).await, moved, "{to}");
    }
    // 제품의 규칙은 이 PC 의 http 도 받지 않는다 — 처음 주소부터 묻지 않는다.
    let n = site.count();
    r.follow = Releases::public().follow;
    let bad = Err(Text::key(key!("update.badBackend")));
    assert_eq!(r.check("0.8.0", Os::Mac).await, bad);
    assert_eq!(site.count(), n);
}

#[test]
fn the_product_asks_only_our_releases() {
    let r = Releases::public();
    assert_eq!(r.base, "https://github.com/openmake/openmake_code");
    assert_eq!(r.follow.times, 3);
    let may = |u: &str| (r.follow.may)(&Url::parse(u).unwrap());
    assert!(may("https://example.com/a?b=c") && is_https(&Url::parse(&r.base).unwrap()));
    assert!(!may("http://example.com/") && !may("http://127.0.0.1/") && !may("file:///x"));
    assert!(!UPDATE_PUBLIC_KEYS.is_empty(), "서명 없이는 받지 않는다");
}
