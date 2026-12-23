//! 폴더의 파일을 웹사이트에 올리기 전에 이 기기의 사용자에게 묻는다 — TS `upload-confirm.test.ts`.
//! 종전에는 서버가 보낸 `approvedUploads` 만 맞으면 올렸다. 브라우저는 없이 코어가 브라우저에 넘기는 함수를 그대로 부른다.
#![allow(clippy::unwrap_used)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::core::{BridgeCore, BridgeCoreOptions};
use crate::exec::{ConfirmAnswer, ConfirmKind, ExecHost};
use crate::msg::BridgeMsg;
use crate::platform::Platform;

static SEQ: AtomicUsize = AtomicUsize::new(0);
const MAX: u64 = 1 << 20;
const REFUSED: &str = "사용자가 파일 업로드를 거부했습니다";

type Asked = Arc<Mutex<Vec<(ConfirmKind, String, Option<String>, String)>>>;

struct Lab {
    root: String,
    asked: Asked,
    core: BridgeCore,
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Lab {
    fn new(answer: impl Fn(ConfirmKind, &str) -> ConfirmAnswer + Send + Sync + 'static) -> Lab {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let raw = std::env::temp_dir().join(format!("omk-upload-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&raw).unwrap();
        let root = crate::realpath::native(raw).unwrap();
        for f in ["a b.txt", "c.txt"] {
            std::fs::write(format!("{root}/{f}"), f).unwrap();
        }
        let asked = Asked::default();
        let (seen, dir) = (asked.clone(), root.clone());
        let host = ExecHost {
            confirm: Box::new(move |r| {
                let got = answer(r.kind, &dir);
                seen.lock()
                    .unwrap()
                    .push((r.kind, r.command, r.task_id, r.base));
                Box::pin(async move { got })
            }),
            env: vec![("PATH".into(), "/usr/bin:/bin".into())],
            home: root.clone(),
            platform: Platform::Darwin,
            // 켜져 있어야 일괄 승인을 받는다. 준비(prepare)하지 않으므로 명령은 실행되지 않는다(fail-closed).
            sandbox_enabled: true,
            sandbox_profile_dir: String::new(),
            auto_approve_all: false,
            on_auto_approve_change: None,
            exec_timeout_ms: 5_000,
        };
        let opts = BridgeCoreOptions {
            folder: root.clone(),
            fs_timeout_ms: 15_000,
            on_task_end: None,
        };
        let core = BridgeCore::new(opts).unwrap().with_exec_host(host);
        Lab { root, asked, core }
    }

    async fn upload(&self, files: Value, extra: Value) -> Result<Vec<String>, String> {
        let mut m = json!({"kind": "browser", "taskId": "t-1", "actions": []});
        for (k, v) in extra.as_object().unwrap() {
            m[k] = v.clone();
        }
        let m = BridgeMsg::from_json(&m);
        let ticket = self.core.arrive(&m);
        let resolve = self.core.resolve_upload(&self.root, MAX, &m, &ticket);
        resolve(files, Some("files.example.com".to_owned())).await
    }

    fn at(&self, f: &str) -> String {
        format!("{}/{f}", self.root)
    }

    fn kinds(&self) -> Vec<ConfirmKind> {
        self.asked.lock().unwrap().iter().map(|a| a.0).collect()
    }
}

fn block_on<T>(f: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(f)
}

#[test]
fn shows_site_and_real_paths_and_passes_only_those() {
    let l = Lab::new(|_, _| ConfirmAnswer::Yes);
    let got = block_on(l.upload(json!(["a b.txt", "./c.txt"]), json!({})));
    let (ab, c) = (l.at("a b.txt"), l.at("c.txt"));
    assert_eq!(got, Ok(vec![ab.clone(), c.clone()]));
    let text = format!("# 이 파일을 웹사이트에 올립니다 — files.example.com\n\"{ab}\"\n{c}");
    let want = (ConfirmKind::Upload, text, None, l.root.clone());
    assert_eq!(*l.asked.lock().unwrap(), [want]);
}

#[test]
fn refusal_stops_and_bad_files_are_not_asked() {
    let l = Lab::new(|_, _| ConfirmAnswer::No);
    let got = block_on(l.upload(json!(["c.txt"]), json!({})));
    assert_eq!(got, Err(REFUSED.to_owned()));
    let bad = block_on(l.upload(json!(["../x"]), json!({}))).unwrap_err();
    assert!(bad.contains("폴더 밖"), "{bad}");
    assert_eq!(l.kinds(), [ConfirmKind::Upload]);
}

/// 셸 명령에 준 일괄 승인은 업로드에 쓰이지 않는다.
#[test]
fn bulk_approval_does_not_cover_uploads() {
    let l = Lab::new(|kind, _| match kind {
        ConfirmKind::Upload => ConfirmAnswer::No,
        _ => ConfirmAnswer::All,
    });
    block_on(async {
        let exec = json!({"kind": "exec", "command": "echo hi", "taskId": "t-1"});
        l.core.handle_exec(&BridgeMsg::from_json(&exec)).await;
        assert_eq!(l.core.auto_approved_count(), 1);
        let got = l.upload(json!(["c.txt"]), json!({})).await;
        assert_eq!(got, Err(REFUSED.to_owned()));
    });
    assert_eq!(l.kinds(), [ConfirmKind::Exec, ConfirmKind::Upload]);
}

#[test]
fn expired_or_swapped_while_asking_is_not_uploaded() {
    let l = Lab::new(|_, _| ConfirmAnswer::Yes);
    let got = block_on(l.upload(json!(["c.txt"]), json!({"expiresAt": 1000})));
    assert_eq!(got, Err("만료된 요청이라 실행하지 않았습니다".to_owned()));
    let l = Lab::new(|_, root| {
        std::fs::remove_file(format!("{root}/c.txt")).unwrap();
        std::os::unix::fs::symlink("a b.txt", format!("{root}/c.txt")).unwrap();
        ConfirmAnswer::Yes
    });
    let got = block_on(l.upload(json!(["c.txt"]), json!({})));
    assert_eq!(
        got,
        Err(crate::constants::UPLOAD_FILES_CHANGED_ERROR.to_owned())
    );
}

/// 연결이 끊기거나 작업이 끝나면(`cancel_pending_execs`·`task_end`) 나중에 허용해도 올리지 않는다.
#[test]
fn cancelled_while_asking_is_not_uploaded() {
    let l = Lab::new(|_, _| ConfirmAnswer::Yes);
    let m = BridgeMsg::from_json(&json!({"kind": "browser", "taskId": "t-1", "actions": []}));
    let ticket = l.core.arrive(&m);
    let resolve = l.core.resolve_upload(&l.root, MAX, &m, &ticket);
    l.core.cancel_pending_execs();
    let got = block_on(resolve(json!(["c.txt"]), None));
    assert!(got.is_err(), "{got:?}");
}
