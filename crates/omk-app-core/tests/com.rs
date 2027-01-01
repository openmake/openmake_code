//! 탐색기 창이 불러온 DLL 이 창과 함께 내려가지 않는지 — 창은 만들기만 하고 띄우지 않는다.
#![cfg(windows)]
#![allow(clippy::unwrap_used)]

use std::thread::{ThreadId, current, sleep, spawn};
use std::time::Duration;

use omk_app_core::com::with_com_kept;
use winsafe::co::{CLSCTX, CLSID, COINIT};
use winsafe::{CoCreateInstance, CoInitializeEx, HINSTANCE, IFileOpenDialog, IUnknown};

/// 폴더 고르기 창이 든 DLL. 이 시험은 창을 만들 때만 불러온다.
const DLL: &str = "comdlg32.dll";

fn is_loaded() -> bool {
    HINSTANCE::GetModuleHandle(Some(DLL)).is_ok()
}

/// 폴더 고르기가 하는 것에서 띄우기만 뺀 것 — COM 을 켜고, 창을 만들고, 버리고, 끈다.
fn dialog() -> ThreadId {
    let _com = CoInitializeEx(COINIT::APARTMENTTHREADED | COINIT::DISABLE_OLE1DDE).unwrap();
    let made: IFileOpenDialog = CoCreateInstance(
        &CLSID::FileOpenDialog,
        None::<&IUnknown>,
        CLSCTX::INPROC_SERVER,
    )
    .unwrap();
    assert!(is_loaded());
    drop(made);
    current().id()
}

/// 한 프로세스에서 불러온 DLL 을 보므로 시험은 하나다.
#[test]
fn what_a_dialog_loaded_stays_after_it_closes() {
    assert!(!is_loaded());
    spawn(dialog).join().unwrap();
    assert!(
        !is_loaded(),
        "COM 을 끄면 내려간다는 것이 이 시험의 바탕이다"
    );

    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let mut seen = vec![];
    for _ in 0..3 {
        let id = rt.block_on(with_com_kept(dialog)).unwrap();
        // 스레드가 끝날 것이면 끝날 만큼.
        sleep(Duration::from_millis(200));
        assert!(is_loaded());
        assert!(!seen.contains(&id));
        seen.push(id);
    }

    // 하나가 떠 있어도 다음 것은 기다리지 않는다.
    let (close, closed) = std::sync::mpsc::channel::<()>();
    let open = with_com_kept(move || closed.recv().is_ok());
    assert!(rt.block_on(with_com_kept(dialog)).is_some());
    close.send(()).unwrap();
    assert_eq!(rt.block_on(open), Some(true));

    // 일이 죽어도 부른 쪽은 답을 받는다.
    assert_eq!(rt.block_on(with_com_kept(|| panic!("일부러"))), None::<()>);
}
