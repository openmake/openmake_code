//! 업로드 사본의 수명 — 넣었으면 그 작업의 탭이 닫힐 때까지 남고, 넣지 못했거나 정리·새 기동이면 지운다(2026-12-24 보안 점검 F-5, TS
//! `browser-upload-staging.test.ts`). 가짜 CDP + 멈춘 시계. 바꿔치기는 `core_browser_tests.rs` 에서 본다.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};

use omk_bridge_core::browser::constants::BROWSER_MAX_TABS;
use omk_bridge_core::browser::run::BrowserSpec;
use omk_bridge_core::browser::upload_staging::copy_uploads;
use serde_json::{Value, json};
use support::TmpDir;
use support::browser::{Out, Sent, paused};
use support::browser_lab::{Lab, lab_replies, opts};

const MAX: u64 = 1 << 20;

struct Bed {
    lab: Lab,
    staging: String,
    /// 파일 선택 칸의 종류 — `other` 면 넣지 못한다
    kind: Arc<Mutex<&'static str>>,
}

impl Bed {
    fn new() -> Bed {
        let kind = Arc::new(Mutex::new("single"));
        let k = kind.clone();
        let lab = Lab::with_responder(|g, f| {
            let inner = lab_replies(json!({}), g.clone(), f.clone());
            Arc::new(move |s: &Sent| {
                let href = s.params["expression"] == "location.href";
                let result = match s.method.as_str() {
                    "Runtime.evaluate" if !href => json!({"value": true, "objectId": "o"}),
                    "Runtime.callFunctionOn" => json!({"value": *k.lock().unwrap()}),
                    _ => return inner(s),
                };
                vec![Out::Reply(json!({"result": result}))]
            })
        });
        *lab.gates.url.lock().unwrap() = Some("https://files.example.com/".into());
        std::fs::write(lab.tmp.join("a.txt"), "A").unwrap();
        Bed {
            staging: format!("{}-uploads", lab.profile),
            lab,
            kind,
        }
    }

    async fn upload(&self, task: &str) -> bool {
        let file = self.lab.tmp.join("a.txt");
        let mut o = opts(task, None);
        o.resolve_upload_files = Some(Arc::new(move |_, _, stage| {
            let file = file.clone();
            Box::pin(async move { copy_uploads(&stage()?, &[file], MAX) })
        }));
        let spec = BrowserSpec {
            actions: Some(json!([{"type": "uploadFile", "selector": "#f", "files": ["a.txt"]}])),
            site_policy: Some(json!({"allow": ["files.example.com"], "deny": []})),
            approved_uploads: Some(json!([{"host": "files.example.com", "files": ["a.txt"]}])),
            ..BrowserSpec::default()
        };
        self.lab.browser.run(&spec, &o).await.truthy("ok")
    }

    /// 마지막으로 Chrome 에 넘긴 파일.
    fn given(&self) -> String {
        let all = self.lab.server().log.params_of("DOM.setFileInputFiles");
        let files: &Value = &all.last().unwrap()["files"];
        files[0].as_str().unwrap().to_owned()
    }

    fn left(&self) -> Vec<String> {
        let list = std::fs::read_dir(&self.staging).into_iter().flatten();
        list.map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect()
    }
}

#[test]
fn copy_is_given_and_removed_when_its_task_ends() {
    paused().block_on(async {
        let b = Bed::new();
        assert!(b.upload("A").await);
        let a = b.given();
        let dir = &b.left()[0];
        assert_eq!(a, format!("{}/{dir}/0/a.txt", b.staging));
        assert!(b.upload("B").await);
        b.lab.browser.close_task(Some("A")).await;
        assert!(!Path::new(&a).exists());
        assert!(Path::new(&b.given()).exists(), "다른 작업의 것은 남는다");
        let mode = std::fs::metadata(&b.staging).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        b.lab.browser.dispose().await;
    });
}

#[test]
fn copy_is_removed_at_once_when_not_given() {
    paused().block_on(async {
        let b = Bed::new();
        *b.kind.lock().unwrap() = "other";
        assert!(!b.upload("A").await);
        assert_eq!(b.left(), Vec::<String>::new());
        assert!(Path::new(&b.staging).exists(), "사본을 떴다가 지웠다");
        b.lab.browser.dispose().await;
    });
}

#[test]
fn copy_of_a_task_closed_by_the_tab_cap_is_removed() {
    paused().block_on(async {
        let b = Bed::new();
        b.upload("old").await;
        let old = b.given();
        for i in 0..BROWSER_MAX_TABS {
            assert!(b.upload(&format!("t{i}")).await);
        }
        assert!(!Path::new(&old).exists());
        assert_eq!(b.left().len(), BROWSER_MAX_TABS);
        b.lab.browser.dispose().await;
    });
}

#[test]
fn dispose_removes_all_and_launch_removes_leftovers() {
    paused().block_on(async {
        let b = Bed::new();
        std::fs::create_dir_all(format!("{}/u-left", b.staging)).unwrap();
        assert!(b.upload("A").await);
        let left = b.left();
        assert!(left.len() == 1 && left[0] != "u-left", "{left:?}");
        b.lab.browser.dispose().await;
        assert!(!Path::new(&b.staging).exists());
    });
}

#[test]
fn big_file_is_copied_whole() {
    let tmp = TmpDir::new();
    let data: Vec<u8> = (0..700_001).map(|i| (i % 251) as u8).collect();
    std::fs::write(tmp.join("big.bin"), &data).unwrap();
    let dir = tmp.join("d");
    std::fs::create_dir(&dir).unwrap();
    let copy = copy_uploads(&dir, &[tmp.join("big.bin")], MAX).unwrap();
    assert!(std::fs::read(&copy[0]).unwrap() == data);
}
