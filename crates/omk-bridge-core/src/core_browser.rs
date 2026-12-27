//! 코어의 브라우저 가지(TS `core.ts` 의 `browser` 요청·`task_end` 탭 닫기·제어권, PR-1.6 D-83). 사이트 정책 판정·제어권·중지는
//! `LocalBrowser` 가 맡고, 여기서는 저장 함수 셋을 write 와 같은 가드(`safe_from` + `assert_git_path_allowed`)와 관문(`FsGate`)으로 준다.

use std::sync::Arc;

use serde_json::Value;

use super::BridgeCore;
use crate::browser::chrome::can_launch;
use crate::browser::download_place::{PlaceError, place_download};
use crate::browser::downloads::PlaceDownload;
use crate::browser::host::BrowserEnv;
use crate::browser::local_browser::LocalBrowser;
use crate::browser::result::Json;
use crate::browser::run::{BrowserRunOptions, ResolveUploadFiles, SaveFile};
use crate::browser::upload_files::resolve_upload_files;
use crate::browser::upload_staging::{Stage, copy_uploads};
use crate::closed::Closed;
use crate::constants::UPLOAD_FILES_CHANGED_ERROR;
use crate::exec::{Asking, ExecAbandonedFn, ExecState};
use crate::msg::{BridgeMsg, BridgeResult};
use crate::pending_exec::Ticket;
use crate::scoped_file::{FileScope, write_scoped};
use crate::timed_fs::FsGate;

pub(super) const NO_BROWSER_ERROR: &str =
    "이 디바이스는 브라우저를 쓸 수 없습니다(전용 프로필 미설정 또는 Chrome 없음)";

fn json_value(j: &Json) -> Value {
    match j {
        Json::Value(v) => v.clone(),
        Json::Obj(o) => o.to_value(),
        Json::Arr(a) => Value::Array(a.iter().map(json_value).collect()),
    }
}

impl BridgeCore {
    /// 전용 프로필 브라우저를 얹는다 — Chrome 을 찾았을 때만(TS 생성자와 같은 조건 + 파이프로 이을 수 있는 OS). 프로필마다 인스턴스 하나라 여러 연결 폴더의
    /// 코어가 같은 브라우저를 쓴다. `BridgeCoreOptions` 는 그대로 두고 얹는다(`with_exec_host` 와 같은 방식).
    pub fn with_browser_profile(mut self, profile_dir: String, env: BrowserEnv) -> BridgeCore {
        if can_launch(&env) {
            self.browser = Some(LocalBrowser::for_profile(&profile_dir, env));
        }
        self
    }

    /// 제어권 전환 — 넘겨받을 때는 실행 중인 요청도 멈춘다. 브라우저가 없으면 아무것도 하지 않는다.
    pub fn set_browser_user_control(&self, on: bool) {
        if let Some(b) = &self.browser {
            b.set_user_control(on);
        }
    }

    pub fn browser_user_control(&self) -> bool {
        self.browser.as_ref().is_some_and(|b| b.is_user_control())
    }

    /// 실행 중인 모든 브라우저 요청을 멈춘다(진행 중인 대기를 끊고, 다음 액션부터 실행하지 않는다).
    pub fn stop_browser(&self) {
        if let Some(b) = &self.browser {
            b.request_stop(None);
        }
    }

    /// 호스트 종료 정리(PR-1.7 D-100) — 이 프로세스가 띄운 Chrome 을 끄고 인스턴스를 표에서 뺀다
    /// ([`LocalBrowser::dispose`]). 인스턴스 표가 `static` 이라 `Drop` 이 돌지 않는다 — 호스트가 끝낼 때 불러야 한다. 브라우저가
    /// 없으면 아무것도 하지 않는다.
    pub async fn dispose_browser(&self) {
        if let Some(b) = &self.browser {
            b.dispose().await;
        }
    }

    /// 작업이 끝났다 — 그 작업의 탭 닫기를 띄우고 기다리지 않는다(TS `void closeTask`).
    pub(super) fn close_browser_task(&self, task: Option<&str>) {
        if let Some(b) = &self.browser {
            let (b, task) = (b.clone(), task.map(str::to_owned));
            tokio::spawn(async move { b.close_task(task.as_deref()).await });
        }
    }

    /// browser 요청 — 결과는 서버 샌드박스 러너와 같은 JSON 을 stdout 에 싣는다(서버의 browser 도구가 그대로 읽는다).
    /// 넘겨받아 실행하지 않았으면 `userControl`, 정책으로 막았으면 `policyBlock` 을 결과 맨 위에도 싣는다(서버 감사 기록).
    pub(super) async fn handle_browser(
        &self,
        m: &BridgeMsg,
        base: String,
        closed: Closed,
        ticket: &Ticket,
    ) -> Result<BridgeResult, String> {
        let Some(browser) = &self.browser else {
            return Err(NO_BROWSER_ERROR.to_owned());
        };
        let opts = BrowserRunOptions {
            task_id: m.task_id.clone(),
            save_file: self.save_file(&base, &closed),
            place_download: Some(self.place_download(&base, &closed)),
            resolve_upload_files: Some(self.resolve_upload(
                &base,
                &closed,
                browser.upload_max_file_bytes(),
                m,
                ticket,
            )),
        };
        let r = browser.run(&m.browser, &opts).await;
        let ok = r.truthy("ok");
        Ok(BridgeResult {
            ok: true,
            stdout: Some(r.to_json_string()),
            exit_code: Some(if ok { 0 } else { 1 }),
            user_control: r.truthy("userControl").then_some(true),
            policy_block: r.get("policyBlock").map(|b| Box::new(json_value(b))),
            ..BridgeResult::default()
        })
    }

    /// 스크린샷 저장 — 폴더 안 심링크로 `.git/config` 를 가리켜 두면 덮어쓰므로 write 와 같은 git 가드를 지난다(리뷰 F7).
    fn save_file(&self, base: &str, closed: &Closed) -> SaveFile {
        let (gate, git, base) = (self.gate.clone(), self.git_guard(), base.to_owned());
        let (root, closed) = (self.folder_root.clone(), closed.clone());
        Arc::new(move |name: String, data: Vec<u8>| {
            let (gate, git) = (gate.clone(), git.clone());
            let (root, base, closed) = (root.clone(), base.clone(), closed.clone());
            Box::pin(async move {
                gate.run("screenshot", move || {
                    let scope = FileScope {
                        root: &root,
                        base: &base,
                        closed: &closed,
                    };
                    write_scoped(scope, Some(&name), &data, &git, false)
                })
                .await
            })
        })
    }

    /// 다운로드도 같은 가드 — Chrome 은 폴더 밖 대기 폴더에 guid 이름으로 받고, 완료 뒤 이 함수가 이름을 판정해 옮긴다(덮어쓰지 않는다).
    fn place_download(&self, base: &str, closed: &Closed) -> PlaceDownload {
        let (gate, git, base) = (self.gate.clone(), self.git_guard(), base.to_owned());
        let closed = closed.clone();
        Arc::new(move |name: String, staged: String| {
            let (gate, git, base) = (gate.clone(), git.clone(), base.clone());
            let closed = closed.clone();
            Box::pin(async move {
                let placed = gate
                    .run("download", move || {
                        Ok(place_download(&base, &git, &closed, &name, &staged))
                    })
                    .await;
                placed.unwrap_or_else(|e| Err(PlaceError::Failed(e)))
            })
        })
    }

    /// 업로드는 실행 폴더 안의 파일만(폴더 밖·숨김·크기·개수 거절), 그리고 사용자가 이 기기에서 허용한 것만.
    fn resolve_upload(
        &self,
        base: &str,
        closed: &Closed,
        max_bytes: u64,
        m: &BridgeMsg,
        ticket: &Ticket,
    ) -> ResolveUploadFiles {
        let ask = Arc::new(UploadAsk {
            gate: self.gate.clone(),
            state: self.exec.clone(),
            on_abandoned: self.on_exec_abandoned.clone(),
            msg: m.clone(),
            ticket: ticket.clone(),
            base: base.to_owned(),
            closed: closed.clone(),
            max_bytes,
        });
        Arc::new(move |files, host, stage| {
            let ask = ask.clone();
            Box::pin(async move { ask.approved(files, host, stage).await })
        })
    }
}

/// 업로드 확인 하나에 드는 것 — 브라우저 쪽 함수가 코어를 빌리지 않게 따로 쥔다.
struct UploadAsk {
    gate: FsGate,
    state: Option<Arc<ExecState>>,
    on_abandoned: Option<Arc<ExecAbandonedFn>>,
    msg: BridgeMsg,
    ticket: Ticket,
    base: String,
    closed: Closed,
    max_bytes: u64,
}

impl UploadAsk {
    async fn resolve(&self, files: &Value) -> Result<Vec<String>, String> {
        let (base, files, max) = (self.base.clone(), files.clone(), self.max_bytes);
        let closed = self.closed.clone();
        let job = move || resolve_upload_files(&base, Some(&files), max, &closed);
        self.gate.run("uploadFile", job).await
    }

    /// 올릴 수 있는 파일인지 검사하고, 사이트와 파일을 보이며 묻는다. 서버가 보낸 `approvedUploads` 만 믿으면 서버가 장악됐을 때 폴더의
    /// 파일이 아무 사이트로나 나간다. 묻는 동안 파일이 바뀌었으면 올리지 않는다.
    /// 돌려주는 것은 `stage` 폴더에 뜬 사본이다 — Chrome 은 나중에 경로로 다시 열기 때문이다(F-5).
    async fn approved(
        &self,
        files: Value,
        host: Option<String>,
        stage: Stage,
    ) -> Result<Vec<String>, String> {
        let paths = self.resolve(&files).await?;
        let asking = Asking {
            msg: &self.msg,
            base: &self.base,
            ticket: &self.ticket,
            on_abandoned: self.on_abandoned.as_deref(),
            long: false,
        };
        ExecState::approve_upload(self.state.as_deref(), host.as_deref(), &paths, &asking).await?;
        if self.resolve(&files).await? != paths {
            return Err(UPLOAD_FILES_CHANGED_ERROR.to_owned());
        }
        let max = self.max_bytes;
        let job = move || copy_uploads(&stage()?, &paths, max);
        self.gate.run("uploadFile", job).await
    }
}

#[cfg(all(test, unix))]
#[path = "core_browser_tests.rs"]
mod tests;
