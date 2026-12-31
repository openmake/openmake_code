//! `omk-app-core` 의 화면 쪽([`Shell`]). 조율 스레드에서 불리고, 창·메뉴 일은 Tauri 가 주 스레드로 넘긴다. 창은 부를 때 만들고 닫으면 없앤다 —
//! 쉬는 동안 웹뷰 프로세스가 없다. 대화 창만 숨긴다: 도는 대화는 이어지고, 적던 글도 남는다.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use omk_app_core::controller::{Handle, Part, Shell};
use omk_app_core::identity::APP_NAME;
use omk_app_core::key;
use omk_app_core::menu::Menu;
use omk_app_core::notice::Notice;
use tauri::webview::NewWindowResponse;
use tauri::{
    AppHandle, Manager, State, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
};

use crate::app::App;
use crate::{os, tray};

const SETTINGS: &str = "settings";
const DIALOG: &str = "dialog";
const TASKS: &str = "tasks";
const CHAT: &str = "chat";
const CONNECT: &str = "connect";

pub struct TrayShell {
    app: AppHandle,
    /// 마지막으로 그린 메뉴 — 같으면 다시 그리지 않는다.
    drawn: Mutex<Option<Menu>>,
}

impl TrayShell {
    pub fn new(app: AppHandle) -> TrayShell {
        TrayShell {
            app,
            drawn: Mutex::new(None),
        }
    }

    fn state(&self) -> State<'_, App> {
        self.app.state::<App>()
    }

    /// 창을 앞으로 — 없으면 만든다. 새로 만들었으면 돌려준다.
    fn open(&self, w: &Window) -> tauri::Result<Option<WebviewWindow>> {
        if let Some(open) = self.app.get_webview_window(w.label) {
            // 확인 창은 이미 맨 위에 있다. 다음 물음으로 넘어갈 때 초점을 또 가져오면 다른 앱에 치던 글자가 이 창으로 들어온다.
            if w.label != DIALOG {
                open.show()?;
                open.unminimize()?;
                open.set_focus()?;
            }
            return Ok(None);
        }
        let page = WebviewUrl::App(format!("{}.html", w.label).into());
        let b = WebviewWindowBuilder::new(&self.app, w.label, page)
            .title(&w.title)
            .inner_size(w.size.0, w.size.1)
            .min_inner_size(w.min.0, w.min.1)
            // 화면이 작으면 그 안에 맞춘다 — 지시 칸이 화면 밖으로 나가지 않는다.
            .prevent_overflow()
            .center()
            .focused(true)
            .always_on_top(w.label == DIALOG)
            .minimizable(w.label != DIALOG)
            .maximizable(matches!(w.label, TASKS | CHAT))
            // 실행 파일에 묻은 화면 말고는 어디로도 가지 않는다.
            .on_navigation(is_ours)
            .on_new_window(|_, _| NewWindowResponse::Deny);
        #[cfg(windows)]
        let b = b
            .browser_accelerator_keys(false)
            .additional_browser_args(NO_NETWORK);
        let made = b.build()?;
        made.set_focus()?;
        Ok(Some(made))
    }

    /// 창이 있으면 다시 가져가라고 알린다. Tauri 의 이벤트(`listen`)로 하지 않는다 — 그 등록의 답은 작업 스레드에서 나간다(`commands::handler`).
    fn redraw(&self, label: &str) {
        if let Some(w) = self.app.get_webview_window(label) {
            report(label, w.eval("dispatchEvent(new Event('redraw'))"));
        }
    }

    /// 확인 창을 없애고, 없어질 때까지 기다린다. `destroy` 는 주 스레드에 맡기기만 하므로 그 사이에 다음 물음이 오면 `open` 이 사라지는 창을
    /// 찾아 거기에 그리고, 물음은 아무에게도 보이지 않는다. 조율 스레드에서 부른다 — 주 스레드에서 기다리면 창이 없어지지 않는다.
    fn close_dialog(&self) {
        let Some(w) = self.app.get_webview_window(DIALOG) else {
            return;
        };
        report("dialog", w.destroy());
        let end = Instant::now() + Duration::from_secs(2);
        while self.app.get_webview_window(DIALOG).is_some() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

/// WebView2 는 이동을 취소해도 그 주소로 요청 하나를 먼저 보낸다(연기 시험에서 봤다). 화면은 망을 쓸 일이 없으니 이름 찾기를 통째로 끈다 —
/// 실행 파일에 묻은 화면과 명령 통로는 망을 거치지 않는다. 앞 인자는 wry 의 기본값이다(이 함수를 쓰면 빠지므로 다시 적는다).
#[cfg(windows)]
const NO_NETWORK: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --host-resolver-rules=\"MAP * ~NOTFOUND\"";

fn is_ours(u: &Url) -> bool {
    match u.scheme() {
        "tauri" => u.host_str() == Some("localhost"),
        // WebView2 는 사용자 방식을 http 로 보인다.
        "http" => cfg!(windows) && u.host_str() == Some("tauri.localhost"),
        _ => false,
    }
}

struct Window {
    label: &'static str,
    title: String,
    size: (f64, f64),
    min: (f64, f64),
}

fn report(what: &str, r: tauri::Result<()>) {
    if let Err(e) = r {
        eprintln!("{what}: {e}");
    }
}

impl Shell for TrayShell {
    fn menu(&self, m: Menu) {
        let mut drawn = self.drawn.lock().unwrap_or_else(PoisonError::into_inner);
        if drawn.as_ref() == Some(&m) {
            return;
        }
        *drawn = Some(m.clone());
        #[cfg(feature = "smoke")]
        println!("menu {m:?}");
        let app = self.app.clone();
        let r = self
            .app
            .run_on_main_thread(move || report("menu", tray::draw(&app, &m)));
        report("menu", r);
    }

    fn dialog(&self, open: bool) {
        #[cfg(feature = "smoke")]
        println!("dialog open={open}");
        if !open {
            self.close_dialog();
            return;
        }
        let state = self.state();
        let made = self.open(&Window {
            label: DIALOG,
            // 무엇을 묻는지는 화면이 가져갈 때 정해진다(`dialog_current`).
            title: APP_NAME.to_owned(),
            size: (560.0, 520.0),
            min: (420.0, 240.0),
        });
        #[cfg(feature = "smoke")]
        println!("dialog made={:?}", made.as_ref().map(Option::is_some));
        match made {
            // `on_screen` 은 화면이 다음 것을 가져갈 때까지 앞 창의 번호다 — 그 사이의 닫기는 앞 창을 닫던 손이라 버려진다.
            Ok(None) => self.redraw(DIALOG),
            Ok(Some(w)) => {
                // 화면의 물음에는 이 스레드가 답하므로, 새 화면이 번호를 적는 것은 언제나 이 뒤다.
                state.on_screen.store(0, Ordering::SeqCst);
                let app = self.app.clone();
                w.on_window_event(move |e| {
                    if let WindowEvent::CloseRequested { api, .. } = e {
                        // 닫기는 거부다. 다음 창이 있으면 이어서 보이고, 없으면 조율 스레드가 닫는다.
                        api.prevent_close();
                        let s = app.state::<App>();
                        let id = s.on_screen.load(Ordering::SeqCst);
                        s.handle.dialog_closed((id != 0).then_some(id));
                    }
                });
            }
            Err(e) => {
                // 보일 수 없으면 허용할 수도 없다.
                eprintln!("dialog: {e}");
                state.handle.dialog_closed(None);
            }
        }
    }

    fn show_settings(&self) {
        let r = self.open(&Window {
            label: SETTINGS,
            title: self.state().strings.get(key!("settings.title")).to_owned(),
            size: (460.0, 620.0),
            min: (400.0, 360.0),
        });
        report("settings", r.map(drop));
    }

    fn show_tasks(&self) {
        let r = self.open(&Window {
            label: TASKS,
            title: self
                .state()
                .strings
                .get(key!("tasks.window.title"))
                .to_owned(),
            size: (960.0, 620.0),
            min: (760.0, 480.0),
        });
        if let Ok(Some(w)) = &r {
            let app = self.app.clone();
            w.on_window_event(move |e| {
                if matches!(e, WindowEvent::Destroyed) {
                    app.state::<App>().handle.tasks_visible(false);
                }
            });
        }
        report("tasks", r.map(drop));
        self.state().handle.tasks_visible(true);
    }

    fn settings_changed(&self) {
        self.redraw(SETTINGS);
    }

    fn tasks_changed(&self) {
        self.redraw(TASKS);
    }

    fn show_chat(&self) {
        let state = self.state();
        let r = self.open(&Window {
            label: CHAT,
            title: state.strings.get(key!("chat.window.title")).to_owned(),
            size: (1280.0, 800.0),
            min: (900.0, 600.0),
        });
        if let Ok(Some(w)) = &r {
            let app = self.app.clone();
            w.on_window_event(move |e| {
                if let WindowEvent::CloseRequested { api, .. } = e {
                    api.prevent_close();
                    if let Some(w) = app.get_webview_window(CHAT) {
                        report("chat", w.hide());
                    }
                    app.state::<App>().handle.chat_visible(false);
                }
            });
        }
        let shown = r.is_ok();
        report("chat", r.map(drop));
        state.handle.chat_visible(shown);
    }

    fn changed(&self, _parts: &[Part]) {
        // 책상 화면은 어느 갈래든 대화 창을 한 번 다시 그린다.
        self.redraw(CHAT);
    }

    /// 닫으면 없앤다 — 적던 키가 숨은 화면에 남지 않는다.
    fn show_connect(&self) {
        let state = self.state();
        let r = self.open(&Window {
            label: CONNECT,
            title: state.strings.get(key!("connect.window.title")).to_owned(),
            size: (480.0, 600.0),
            min: (400.0, 360.0),
        });
        if let Ok(Some(w)) = &r {
            let app = self.app.clone();
            w.on_window_event(move |e| {
                if matches!(e, WindowEvent::Destroyed) {
                    app.state::<App>().handle.connect_visible(false);
                }
            });
        }
        let shown = r.is_ok();
        report("connect", r.map(drop));
        state.handle.connect_visible(shown);
    }

    fn raise_dialog(&self) {
        if let Some(w) = self.app.get_webview_window(DIALOG) {
            report("dialog", w.set_focus());
        }
    }

    fn connect_changed(&self) {
        self.redraw(CONNECT);
    }

    fn connect_saved(&self) {
        if let Some(w) = self.app.get_webview_window(CONNECT) {
            report("connect", w.destroy());
        }
    }

    fn request_notifications(&self) {
        os::request_notifications();
    }

    fn notify(&self, n: &Notice, title: String, body: String) {
        #[cfg(feature = "smoke")]
        println!("notify {}", n.id);
        os::notify(self.state().handle.clone(), n.clone(), title, body);
    }

    fn remove_notice(&self, id: &str) {
        os::remove_notice(id);
    }

    fn open_url(&self, url: &str) {
        os::open(url);
    }

    fn open_folder(&self, path: &str) {
        os::open(path);
    }

    fn pick_folder(&self, prompt: String) {
        self.pick(prompt, Handle::folder);
    }

    fn pick_chat_folder(&self, prompt: String) {
        self.pick(prompt, Handle::chat_folder);
    }

    fn trash(&self, path: &Path) {
        os::trash(path);
    }

    fn exit(&self) {
        self.app.exit(0);
    }
}

impl TrayShell {
    /// OS 의 폴더 고르기 창 — 고른 것을 `to` 로 보낸다.
    fn pick(&self, prompt: String, to: fn(&Handle, String)) {
        let handle = self.state().handle.clone();
        // 창은 주 스레드에서 만들고, 고르기를 기다리는 것은 비동기다.
        let r = self.app.run_on_main_thread(move || {
            os::activate();
            let picked = rfd::AsyncFileDialog::new().set_title(prompt).pick_folder();
            tauri::async_runtime::spawn(async move {
                if let Some(f) = picked.await
                    && let Some(p) = f.path().to_str()
                {
                    to(&handle, p.to_owned());
                }
            });
        });
        report("folder", r);
    }
}
