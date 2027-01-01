//! Windows — 알림, 열기, 한 번만 띄우기, 신호.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};

use omk_app_core::com::with_com_kept;
use omk_app_core::controller::Handle;
use omk_app_core::controller::real::LegacyApp;
use omk_app_core::identity::{BUNDLE_ID, Identity};
use omk_app_core::notice::Notice;
use tauri::async_runtime;
use tauri_winrt_notification::{Sound, Toast};

/// 이미 떠 있으면 `None` — 두 번째는 조용히 끝난다(0.1.11 과 같다). 돌려준 파일을 쥔 동안 잠겨 있다.
pub fn only_instance(id: &Identity) -> std::io::Result<Option<File>> {
    let dir = id.support_dir();
    std::fs::create_dir_all(&dir)?;
    let f = File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(dir.join("app.lock"))?;
    match f.try_lock() {
        Ok(()) => Ok(Some(f)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

pub fn on_signal(handle: Handle) {
    async_runtime::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            handle.quit();
        }
    });
}

/// 이전할 옛 앱이 없다 — 같은 저장 자리를 쓰는 Electron 앱은 설치 프로그램이 바꾼다.
pub fn legacy_app(_: &Identity) -> Option<Box<dyn LegacyApp>> {
    None
}

pub fn request_notifications() {}

/// 알림의 주인은 설치 프로그램이 시작 메뉴 바로가기에 적는 앱 식별자다. 설치하지 않은 실행에서는 보이지 않을 수 있다.
pub fn notify(handle: Handle, n: Notice, title: String, body: String) {
    let click = n.click;
    let shown = Toast::new(BUNDLE_ID)
        .title(&title)
        .text1(&body)
        .sound(n.sound.then_some(Sound::Default))
        .on_activated(move |_| {
            handle.notice_clicked(click.clone());
            Ok(())
        })
        .show();
    if shown.is_err() {
        eprintln!("notify: failed");
    }
}

/// 이 크레이트는 띄운 알림을 거두지 못한다 — 알림 센터에 남는다.
pub fn remove_notice(_: &str) {}

/// http(s) 주소와 연결된 폴더의 절대 경로만 온다.
pub fn open(target: &str) {
    let target = target.to_owned();
    async_runtime::spawn_blocking(move || {
        if let Err(e) = open::that_detached(target) {
            eprintln!("open: {}", e.kind());
        }
    });
}

pub fn activate() {}

/// 폴더 고르기 창. 제 스레드에서 떠서 부른 쪽을 막지 않는다.
pub fn pick_folder(prompt: String) -> impl Future<Output = Option<PathBuf>> + Send {
    let picked = with_com_kept(|| rfd::FileDialog::new().set_title(prompt).pick_folder());
    async { picked.await.flatten() }
}

pub fn trash(_: &Path) {}
