//! 폴더의 파일을 웹사이트에 올리기 전에 이 기기의 사용자에게 묻는다 — TS `upload-confirm.test.ts`.
//! 종전에는 서버가 보낸 `approvedUploads` 만 맞으면 올렸다. 브라우저는 없이 코어가 브라우저에 넘기는 함수를 그대로 부른다.
#![allow(clippy::unwrap_used)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::browser::download_place::PlaceError;
use crate::closed::Closed;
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
    /// 업로드 사본을 뜨는 폴더(브라우저가 만들어 주던 자리)
    stage: String,
    asked: Asked,
    core: BridgeCore,
}

impl Drop for Lab {
    fn drop(&mut self) {
        for d in [&self.root, &self.stage] {
            let _ = std::fs::remove_dir_all(d);
        }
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
        let stage = format!("{root}-stage");
        std::fs::create_dir_all(&stage).unwrap();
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
        Lab {
            root,
            stage,
            asked,
            core,
        }
    }

    async fn upload(&self, files: Value, extra: Value) -> Result<Vec<String>, String> {
        self.upload_with(files, extra, |_| {}).await
    }

    /// `before_open` 은 마지막 확인과 파일을 여는 사이에 불린다(연결 폴더를 받는다).
    async fn upload_with(
        &self,
        files: Value,
        extra: Value,
        before_open: impl Fn(&str) + Send + Sync + 'static,
    ) -> Result<Vec<String>, String> {
        let mut m = json!({"kind": "browser", "taskId": "t-1", "actions": []});
        for (k, v) in extra.as_object().unwrap() {
            m[k] = v.clone();
        }
        let m = BridgeMsg::from_json(&m);
        let ticket = self.core.arrive(&m);
        let closed = self.core.closed().await.unwrap();
        let resolve = (self.core).resolve_upload(&self.root, &closed, MAX, &m, &ticket);
        let (stage, root) = (self.stage.clone(), self.root.clone());
        let stage = Arc::new(move || {
            before_open(&root);
            Ok(stage.clone())
        });
        resolve(files, Some("files.example.com".to_owned()), stage).await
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
    let copies = ["0/a b.txt", "1/c.txt"].map(|f| format!("{}/{f}", l.stage));
    assert_eq!(got, Ok(copies.to_vec()));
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
    let resolve = l
        .core
        .resolve_upload(&l.root, &Closed::default(), MAX, &m, &ticket);
    l.core.cancel_pending_execs();
    let stage = Arc::new(|| -> Result<String, String> { panic!("사본을 뜨지 않는다") });
    let got = block_on(resolve(json!(["c.txt"]), None, stage));
    assert!(got.is_err(), "{got:?}");
}

/// 그 자리를 숨김 파일을 가리키는 심링크로 바꾼다.
fn swap_for_secret(root: &str) {
    std::fs::write(format!("{root}/.env"), "SECRET").unwrap();
    std::fs::remove_file(format!("{root}/c.txt")).unwrap();
    std::os::unix::fs::symlink(".env", format!("{root}/c.txt")).unwrap();
}

/// 브라우저에 넘긴 뒤 원래 자리를 바꿔도 넘긴 파일은 확인한 내용 그대로다 — Chrome 은 페이지가 읽을 때에야 연다(F-5).
#[test]
fn given_file_keeps_the_checked_content_after_a_swap() {
    let l = Lab::new(|_, _| ConfirmAnswer::Yes);
    let got = block_on(l.upload(json!(["c.txt"]), json!({}))).unwrap();
    swap_for_secret(&l.root);
    assert!(got[0].ends_with("/c.txt"), "{got:?}");
    assert_eq!(std::fs::read_to_string(&got[0]).unwrap(), "c.txt");
}

/// 사본은 나만 읽고, 고친 시각은 원래 파일과 같다.
#[test]
fn copy_is_private_and_keeps_the_modified_time() {
    use std::os::unix::fs::PermissionsExt;
    let l = Lab::new(|_, _| ConfirmAnswer::Yes);
    let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let f = std::fs::File::options()
        .write(true)
        .open(l.at("c.txt"))
        .unwrap();
    f.set_modified(at).unwrap();
    let got = block_on(l.upload(json!(["c.txt"]), json!({}))).unwrap();
    let mode = |p: &str| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&got[0]), 0o600);
    assert_eq!(mode(&format!("{}/0", l.stage)), 0o700);
    let st = std::fs::metadata(&got[0]).unwrap();
    assert_eq!(st.modified().unwrap(), at);
}

#[test]
fn changed_between_the_last_check_and_open_is_not_uploaded() {
    type Change = fn(&str);
    let gone: Change = |root| std::fs::remove_file(format!("{root}/c.txt")).unwrap();
    for change in [swap_for_secret as Change, gone] {
        let l = Lab::new(|_, _| ConfirmAnswer::Yes);
        let got = block_on(l.upload_with(json!(["c.txt"]), json!({}), change));
        let want = crate::constants::UPLOAD_FILES_CHANGED_ERROR.to_owned();
        assert_eq!(got, Err(want));
    }
}

#[test]
fn grown_over_the_limit_before_open_is_not_uploaded() {
    let l = Lab::new(|_, _| ConfirmAnswer::Yes);
    let grow = |root: &str| {
        let f = std::fs::File::options()
            .write(true)
            .open(format!("{root}/c.txt"))
            .unwrap();
        f.set_len(MAX + 1).unwrap();
    };
    let got = block_on(l.upload_with(json!(["c.txt"]), json!({}), grow)).unwrap_err();
    assert!(got.contains("너무 큽니다"), "{got}");
}

/// 업로드·다운로드·화면 저장도 파일 도구와 같은 닫힌 자리를 본다.
#[cfg(unix)]
#[test]
fn browser_files_keep_out_of_closed_places() {
    let l = Lab::new(|_, _| ConfirmAnswer::Yes);
    let put = |f: &str| std::fs::write(l.at(f), "x").unwrap();
    std::fs::create_dir_all(l.at("keys")).unwrap();
    put("keys/plain");
    // 홈(= 연결 폴더)의 비밀 폴더가 폴더 안의 `keys` 를 가리킨다.
    std::os::unix::fs::symlink("keys", l.at(".ssh")).unwrap();
    let staged = || {
        std::fs::write(format!("{}/guid", l.stage), "got").unwrap();
        format!("{}/guid", l.stage)
    };
    block_on(async {
        let closed = l.core.closed().await.unwrap();
        let e = l.upload(json!(["keys/plain"]), json!({})).await;
        assert!(e.unwrap_err().contains("자격증명"));
        assert_eq!(l.kinds(), []);

        let save = l.core.save_file(&l.root, &closed);
        let e = save("keys/plain".into(), b"y".to_vec()).await;
        assert!(e.unwrap_err().contains("자격증명"));
        assert_eq!(std::fs::read(l.at("keys/plain")).unwrap(), b"x");
        assert!(save("shot.png".into(), b"y".to_vec()).await.is_ok());

        for (base, name) in [("keys", "new"), (".ssh", "new"), ("", ".npmrc")] {
            let base = l.at(base);
            let place = (l.core).place_download(base.trim_end_matches('/'), &closed);
            let r = place(name.into(), staged()).await;
            assert!(matches!(r, Err(PlaceError::Rejected(_))), "{base} {r:?}");
            assert!(!std::path::Path::new(&l.stage).join("guid").exists());
        }
        assert!(!std::path::Path::new(&l.at("keys/new")).exists());
        let place = l.core.place_download(&l.root, &closed);
        assert_eq!(place("ok.txt".into(), staged()).await, Ok("ok.txt".into()));
    });
}
