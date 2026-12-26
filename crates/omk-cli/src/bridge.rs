//! 폴더 하나를 브리지로 연결한다 — 코어(도구 실행)는 `omk-bridge-host` 의 `Host`, 연결은 `omk-bridge-conn`.
//!
//! 헬퍼의 `serve` 루프는 쓰지 않는다: CLI 는 PC id 파일이 다르고(`~/.openmake/device-id`), 폴더마다 프로세스가 하나씩 함께 떠야 하며
//! (Companion 은 인스턴스 잠금으로 하나만), 서버 주소를 그대로 쓴다.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use omk_bridge_conn::connection::{BridgeConnection, ConnectionOptions};
use omk_bridge_conn::status::StatusCode;
use omk_bridge_conn::transport::NetConnector;
use omk_bridge_core::core::BridgeCore;
use omk_bridge_core::exec::ConfirmFn;
use omk_bridge_core::node_path;
use omk_bridge_host::host::{Host, env_snapshot, hostname};
use tokio::sync::Notify;

use crate::browser_owner::{self, Owner};
use crate::config::Config;
use crate::context::{Context, Stop, fail};
use crate::register::{Outcome, Registration};
use crate::tty::Tty;
use crate::{confirm, out};

/// 끊기 알림이 나가고 소켓이 닫히기를 기다리는 한도.
const CLOSE_WAIT_MS: u64 = 500;

pub(crate) struct CliBridge {
    core: Arc<BridgeCore>,
    conn: BridgeConnection,
    registration: Arc<Registration>,
    /// 끝내는 중 — 상태 줄을 더 내지 않는다(Node 판은 끊고 바로 끝나 `종료` 가 보이지 않는다).
    quiet: Arc<AtomicBool>,
    closed: Arc<Notify>,
    /// 이 값이 버려질 때 놓는다 — `close` 가 Chrome 을 끈 뒤다.
    _owner: Option<Owner>,
}

impl CliBridge {
    /// 접속은 [`CliBridge::connect`] 부터다.
    pub(crate) async fn new(
        ctx: &Context,
        tty: &Arc<Tty>,
        cfg: &Config,
        folder: &str,
    ) -> Result<CliBridge, Stop> {
        if !Path::new(folder).is_dir() {
            return Err(fail(&format!("폴더가 존재하지 않습니다: {folder}")));
        }
        // 브라우저 잠금보다 먼저 정한다 — id 파일을 못 만들면 아무것도 잡지 않고 끝난다.
        let device_id = ctx.device_id_for(folder)?;
        let identity = ctx.identity()?;
        let host_id = identity.base().to_owned();
        let connector =
            NetConnector::new().map_err(|_| "TLS 설정을 만들지 못했습니다".to_owned())?;
        let owner = browser_owner(&ctx.dir);
        let host = Host::new(
            ctx.home.clone(),
            &ctx.dir,
            identity,
            owner.is_some(),
            env_snapshot(),
        );
        // 일괄 승인은 exec 샌드박스가 켜졌을 때만 — Windows 는 매번 확인한다(코어도 같은 값으로 거른다).
        let bulk = host.sandbox_enabled.then_some("이 작업");
        let tty = Arc::clone(tty);
        let ask: ConfirmFn = Box::new(move |req| {
            let tty = Arc::clone(&tty);
            Box::pin(async move { confirm::ask(&tty, req, bulk, None, None).await })
        });
        let core = host.build_core(folder, ask, Box::new(|| {}), Box::new(|_, _| {}))?;
        let core = Arc::new(core.on_exec_abandoned(Box::new(confirm::abandoned)));
        let auth = format!("Bearer {}", cfg.api_key);
        let mut o = ConnectionOptions::new(
            cfg.server_url.clone(),
            Arc::clone(&core),
            device_id,
            format!(
                "{} · {}",
                hostname().await,
                node_path::basename(core.folder_root())
            ),
            Box::new(move || Ok(vec![("Authorization".to_owned(), auth.clone())])),
            Arc::new(connector),
        );
        o.host_id = Some(host_id);
        o.allow_insecure_http = ctx.insecure_http;
        let registration = Arc::new(Registration::default());
        let quiet = Arc::new(AtomicBool::new(false));
        let closed = Arc::new(Notify::new());
        let (r, q, c) = (
            Arc::clone(&registration),
            Arc::clone(&quiet),
            Arc::clone(&closed),
        );
        o.on_status = Some(Box::new(move |s| {
            if !q.load(Ordering::SeqCst) {
                out::say(&format!("\x1b[36m[bridge]\x1b[0m {}", s.text));
            }
            r.note(s);
            if matches!(s.code, StatusCode::Closed | StatusCode::Idle) {
                c.notify_one();
            }
        }));
        Ok(CliBridge {
            core,
            conn: BridgeConnection::new(o),
            registration,
            quiet,
            closed,
            _owner: owner,
        })
    }

    pub(crate) fn connect(&self) {
        self.conn.connect();
    }

    /// 자기 소켓이 등록될 때까지(또는 충돌·인증 실패) 기다린다.
    pub(crate) async fn wait_registered(&self, limit: Duration) -> Outcome {
        self.registration.wait(limit).await
    }

    /// 연결을 끊고, 띄운 Chrome 이 끝나기를 기다린다.
    pub(crate) async fn close(&self) {
        self.quiet.store(true, Ordering::SeqCst);
        // 앞서 끊겼을 때 남은 알림을 비운다.
        let closed = self.closed.notified();
        tokio::pin!(closed);
        if closed.as_mut().enable() {
            closed.set(self.closed.notified());
        }
        self.conn.disconnect();
        let _ = tokio::time::timeout(Duration::from_millis(CLOSE_WAIT_MS), closed).await;
        self.core.dispose_browser().await;
    }
}

/// `OMK_BRIDGE_BROWSER=1` 이고 PC 의 브라우저 주인 잠금을 잡았을 때만 브라우저를 켠다(전용 프로필 `~/.openmake/browser-profile`). 못
/// 잡으면 브라우저 없이 시작한다 — 능력 목록에서 빠져 서버가 브라우저 요청을 보내지 않는다.
fn browser_owner(dir: &Path) -> Option<Owner> {
    if std::env::var("OMK_BRIDGE_BROWSER").as_deref() != Ok("1") {
        return None;
    }
    browser_owner::acquire(dir)
        .map_err(|m| out::err(&format!("\x1b[33m{m}\x1b[0m")))
        .ok()
}
