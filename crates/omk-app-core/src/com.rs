//! Windows 의 탐색기 창을 띄우는 스레드.
//!
//! 탐색기의 창은 이 PC 에 깔린 확장(DLL)을 이 프로세스로 불러오고, 확장은 제 스레드를 만든다. 창을 띄운 스레드가 COM 을 끄면 그 DLL 이 곧바로
//! 내려가므로, 창마다 스레드를 하나 두고 앱이 끝날 때까지 COM 을 켠 채로 둔다. 남은 스레드는 창 메시지를 돌리며 쉰다 — 돌리지 않으면 확장이
//! 남긴 창이나 호출이 기다리다 멈춘다. 앱은 이 스레드들을 기다리지 않고 끝난다.

use std::future::Future;
use std::sync::mpsc;

use tokio::sync::oneshot;
use webview2_com::{Error, wait_with_pump};
use winsafe::co::COINIT;

/// `f` 를 새 스레드에서 한다. `f` 안에서 켜고 끄는 COM 은 수를 하나 올렸다 내릴 뿐이다. 부르자마자 시작하며, 하지 못했으면 `None` 이다.
pub fn with_com_kept<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> impl Future<Output = Option<T>> + Send {
    let (tx, rx) = oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("omk-explorer".to_owned())
        .spawn(move || {
            let kept = winsafe::CoInitializeEx(COINIT::APARTMENTTHREADED | COINIT::DISABLE_OLE1DDE);
            let _ = tx.send(f());
            if kept.is_ok() {
                rest();
            }
        });
    if let Err(e) = spawned {
        eprintln!("explorer thread: {}", e.kind());
    }
    async { rx.await.ok() }
}

/// 돌아오지 않는다.
fn rest() {
    loop {
        // 아무것도 오지 않는다 — 메시지만 돌린다.
        let (_never, rx) = mpsc::channel::<()>();
        // 누가 이 스레드에 끝내라고 해도 남는다.
        if !matches!(wait_with_pump(rx), Err(Error::TaskCanceled)) {
            break;
        }
    }
    loop {
        std::thread::park();
    }
}
