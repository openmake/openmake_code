//! 기동과 종료 — 조율 스레드를 띄우고, 어느 길로 끝나든(메뉴·신호·로그아웃) 호스트가 정리될 때까지 기다린다.

use std::sync::atomic::AtomicU64;
use std::sync::{Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use omk_app_core::controller::real::Real;
use omk_app_core::controller::{self, Handle, Hooks, Setup, UPDATE_DELAY, UPDATE_EVERY};
use omk_app_core::identity::Identity;
use omk_app_core::keys::{self, KeyCache};
use omk_app_core::l10n::{Lang, Strings};
use omk_app_core::model::STOP_LIMIT;
use omk_app_core::settings::os_settings;
use omk_app_core::update::Releases;
use tauri::{AppHandle, Manager, RunEvent, WindowEvent};

use crate::shell::TrayShell;
use crate::{commands, os, tray};

/// Tauri 가 들고 있는 상태.
pub struct App {
    pub handle: Handle,
    pub strings: Strings,
    /// 확인 창이 지금 보이는 것의 번호(0 = 아직 가져가지 않음) — 제목 줄의 닫기가 무엇을 닫는지 안다.
    pub on_screen: AtomicU64,
    control: Mutex<Option<JoinHandle<()>>>,
}

type Failure = Box<dyn std::error::Error>;

pub fn run() -> Result<(), Failure> {
    let identity = Identity::from_env().ok_or("홈 폴더를 알 수 없습니다")?;
    let Some(_one) = os::only_instance(&identity)? else {
        return Ok(());
    };
    let strings = Strings::new(Lang::pick(sys_locale::get_locales()));
    let app = tauri::Builder::default()
        .invoke_handler(commands::handler(tauri::generate_handler![
            commands::strings,
            commands::settings_check_server,
            commands::settings_open_api_access,
            commands::tasks_refresh,
            commands::tasks_select,
            commands::tasks_open_web,
            commands::tasks_open_settings,
            commands::chat_sessions_find,
            commands::chat_sessions_more,
            commands::chat_sessions_open,
            commands::chat_sessions_delete,
            commands::chat_sessions_delete_all,
            commands::chat_stop,
            commands::chat_new,
            commands::chat_pick_folder,
            commands::chat_open_connect,
            commands::chat_open_settings,
            commands::chat_guide,
            commands::chat_show_dialog,
            commands::connect_find,
            commands::connect_guide,
            commands::connect_use,
            commands::connect_forget,
        ]))
        .on_menu_event(tray::on_pick)
        .on_window_event(|w, e| on_focus(w.app_handle(), e))
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            start(app.handle(), identity, strings)
        })
        .build(tauri::generate_context!())?;
    app.run(|app, event| match event {
        // 창을 모두 닫아도 트레이에 남는다. 종료는 조율 스레드만 시킨다.
        RunEvent::ExitRequested {
            code: None, api, ..
        } => api.prevent_exit(),
        RunEvent::Exit => finish(app),
        _ => {}
    });
    Ok(())
}

fn start(app: &AppHandle, identity: Identity, strings: Strings) -> Result<(), Failure> {
    let version = app.package_info().version.to_string();
    let setup = Setup {
        settings: os_settings(&identity),
        keys: KeyCache::new(keys::store(&identity)),
        strings: strings.clone(),
        version: version.clone(),
        hooks: Hooks::from_env(),
        update_delay: UPDATE_DELAY,
        update_every: UPDATE_EVERY,
    };
    let backend = Real {
        legacy: os::legacy_app(&identity),
        models: Real::models(&identity),
        releases: releases(),
        identity,
        version,
    };
    let (handle, control) = controller::start(setup, TrayShell::new(app.clone()), backend)?;
    app.manage(App {
        handle: handle.clone(),
        strings,
        on_screen: AtomicU64::new(0),
        control: Mutex::new(Some(control)),
    });
    os::on_signal(handle.clone());
    #[cfg(feature = "smoke")]
    crate::smoke::listen(app.clone());
    handle.launch();
    Ok(())
}

/// 서버를 쓰지 않을 때 새 판을 받는 곳. 연기 시험의 빌드만 가짜 릴리스를 받는다.
fn releases() -> Releases {
    #[cfg(feature = "smoke")]
    if let Ok(base) = std::env::var("OMK_SMOKE_RELEASES") {
        return Releases::at(&base);
    }
    Releases::public()
}

/// 이 앱의 창 가운데 하나라도 앞에 있는지 알린다 — 보고 있으면 알림을 내지 않는다. 한 창에서 다른 창으로 옮기면 앞의 것이 먼저 초점을 잃는다.
fn on_focus(app: &AppHandle, e: &WindowEvent) {
    let on = match e {
        WindowEvent::Focused(true) => true,
        WindowEvent::Focused(false) | WindowEvent::Destroyed => app
            .webview_windows()
            .values()
            .any(|w| w.is_focused().unwrap_or(false)),
        _ => return,
    };
    if let Some(s) = app.try_state::<App>() {
        s.handle.focused(on);
    }
}

/// 앱 루프가 끝난다. 조율 스레드가 시킨 종료면 이미 정리됐고, OS 가 끝내는 것(로그아웃·⌘Q)이면 여기서 정리를 기다린다 — 먼저 끝나면
/// Chrome 과 명령의 자식이 남는다.
fn finish(app: &AppHandle) {
    let Some(state) = app.try_state::<App>() else {
        return;
    };
    let control = state
        .control
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    let Some(control) = control else { return };
    state.handle.quit();
    let end = Instant::now() + STOP_LIMIT + Duration::from_secs(1);
    while !control.is_finished() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
}
