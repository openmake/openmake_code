//! macOS — 알림, 열기, 옛 앱, 신호.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use mac_usernotifications::{Notification, check_bundle, close_delivered};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSRunningApplication};
use objc2_foundation::{NSFileManager, NSString, NSURL};
use omk_app_core::controller::Handle;
use omk_app_core::controller::real::LegacyApp;
use omk_app_core::identity::{Identity, LEGACY_BUNDLE_ID};
use omk_app_core::notice::Notice;
use omk_app_core::spawn;
use tauri::async_runtime;
use tokio::signal::unix::{SignalKind, signal};

/// 알림을 알림 센터에 두고 누르기를 기다리는 기간. 정하지 않으면 크레이트가 0.5초마다 OS 에 묻는다.
const KEEP: Duration = Duration::from_secs(30 * 24 * 3600);

/// 두 번째 실행은 LaunchServices 가 막는다(직접 실행한 두 번째는 호스트의 잠금이 알린다 — 0.7.2 와 같다).
pub fn only_instance(_: &Identity) -> std::io::Result<Option<()>> {
    Ok(Some(()))
}

/// 끝내라는 신호도 메뉴의 종료와 같은 길로 간다.
pub fn on_signal(handle: Handle) {
    for kind in [SignalKind::terminate(), SignalKind::interrupt()] {
        let handle = handle.clone();
        async_runtime::spawn(async move {
            if let Ok(mut s) = signal(kind) {
                s.recv().await;
                handle.quit();
            }
        });
    }
}

struct Legacy;

fn legacy() -> Vec<objc2::rc::Retained<NSRunningApplication>> {
    let id = NSString::from_str(LEGACY_BUNDLE_ID);
    NSRunningApplication::runningApplicationsWithBundleIdentifier(&id).to_vec()
}

impl LegacyApp for Legacy {
    fn running(&self) -> bool {
        !legacy().is_empty()
    }

    fn quit(&self) {
        for a in legacy() {
            a.terminate();
        }
    }
}

/// 격리 실행은 이 Mac 에서 도는 옛 앱을 건드리지 않는다.
pub fn legacy_app(id: &Identity) -> Option<Box<dyn LegacyApp>> {
    (!id.isolated).then(|| Box::new(Legacy) as Box<dyn LegacyApp>)
}

/// 알림은 번들로 떠야 쓸 수 있다 — 개발 실행에서는 조용히 건너뛴다.
fn can_notify() -> bool {
    check_bundle().is_ok()
}

pub fn request_notifications() {
    if can_notify() {
        async_runtime::spawn(async {
            // 거부해도 앱은 돈다.
            let _ = mac_usernotifications::request_auth().await;
        });
    }
}

pub fn notify(handle: Handle, n: Notice, title: String, body: String) {
    if !can_notify() {
        return;
    }
    async_runtime::spawn(async move {
        let mut x = Notification::new()
            .title(title)
            .message(body)
            .id(&n.id)
            .timeout(KEEP);
        if n.sound {
            x = x.default_sound();
        }
        let Ok(sent) = x.send().await else { return };
        if sent.response().await.is_ok_and(|r| r.is_default_action()) {
            handle.notice_clicked(n.click);
        }
    });
}

pub fn remove_notice(id: &str) {
    if can_notify() {
        async_runtime::spawn(close_delivered(id));
    }
}

/// http(s) 주소와 연결된 폴더의 절대 경로만 온다 — `-` 로 시작하는 인자가 될 수 없다.
pub fn open(target: &str) {
    let mut cmd = Command::new("/usr/bin/open");
    cmd.arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    spawn::prepare(&mut cmd);
    async_runtime::spawn_blocking(move || {
        if let Err(e) = cmd.status() {
            eprintln!("open: {}", e.kind());
        }
    });
}

/// 트레이 앱은 앞에 있지 않다 — 네이티브 창이 다른 앱 뒤에 뜨지 않게 앞으로 온다. 주 스레드에서 부른다.
pub fn activate() {
    if let Some(mtm) = MainThreadMarker::new() {
        #[allow(deprecated)]
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    }
}

/// 폴더 고르기 창. 주 스레드에서 부르고, 고르기는 비동기로 기다린다.
pub fn pick_folder(prompt: String) -> impl Future<Output = Option<PathBuf>> + Send {
    let picked = rfd::AsyncFileDialog::new().set_title(prompt).pick_folder();
    async { picked.await.map(PathBuf::from) }
}

pub fn trash(path: &Path) {
    let Some(p) = path.to_str() else { return };
    let url = NSURL::fileURLWithPath(&NSString::from_str(p));
    if NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .is_err()
    {
        eprintln!("trash: failed");
    }
}
