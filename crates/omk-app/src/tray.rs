//! 트레이 아이콘과 메뉴 — `omk-app-core` 가 만든 모양을 그린다. 항목의 식별자는 고른 일([`Pick`])의 JSON 이다.

use omk_app_core::identity::APP_NAME;
use omk_app_core::menu::{Item, Menu as Shape, Pick};
use tauri::image::Image;
use tauri::menu::{IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, Wry};

use crate::app::App;

const ID: &str = "main";

pub fn on_pick(app: &AppHandle, e: MenuEvent) {
    if let (Ok(p), Some(s)) = (
        serde_json::from_str::<Pick>(e.id().as_ref()),
        app.try_state::<App>(),
    ) {
        s.handle.pick(p);
    }
}

/// 주 스레드에서 부른다. 처음이면 아이콘을 만든다.
pub fn draw(app: &AppHandle, m: &Shape) -> tauri::Result<()> {
    let menu = Menu::new(app)?;
    for i in &m.items {
        menu.append(item(app, i)?.as_ref())?;
    }
    let tooltip = format!("{APP_NAME} — {}", m.tooltip);
    if let Some(t) = app.tray_by_id(ID) {
        t.set_menu(Some(menu))?;
        t.set_tooltip(Some(tooltip))?;
        // macOS 의 메뉴바 그림은 모양만 쓴다(밝기에 맞춰 OS 가 칠한다).
        #[cfg(target_os = "macos")]
        t.set_icon_templated(Some(icon(m.connected)))?;
        #[cfg(windows)]
        t.set_icon(Some(icon(m.connected)))?;
        return Ok(());
    }
    let b = TrayIconBuilder::with_id(ID)
        .tooltip(tooltip)
        .menu(&menu)
        .show_menu_on_left_click(true);
    #[cfg(target_os = "macos")]
    let b = b.icon_templated(icon(m.connected));
    #[cfg(windows)]
    let b = b.icon(icon(m.connected));
    b.build(app).map(drop)
}

#[cfg(target_os = "macos")]
fn icon(connected: bool) -> Image<'static> {
    if connected {
        tauri::include_image!("icons/tray-connected.png")
    } else {
        tauri::include_image!("icons/tray-idle.png")
    }
}

/// Windows 는 0.1.11 과 같이 앱 그림 하나다 — 연결 여부는 도움말 글과 메뉴가 말한다.
#[cfg(windows)]
fn icon(_: bool) -> Image<'static> {
    tauri::include_image!("icons/32x32.png")
}

fn item(app: &AppHandle, i: &Item) -> tauri::Result<Box<dyn IsMenuItem<Wry>>> {
    Ok(match i {
        Item::Separator => Box::new(PredefinedMenuItem::separator(app)?),
        Item::Label(t) => Box::new(MenuItem::new(app, plain(t), false, None::<&str>)?),
        Item::Button(t, p) => {
            let id = serde_json::to_string(p)?;
            Box::new(MenuItem::with_id(app, id, plain(t), true, None::<&str>)?)
        }
        Item::Submenu(t, items) => {
            let sub = Submenu::new(app, plain(t), true)?;
            for i in items {
                sub.append(item(app, i)?.as_ref())?;
            }
            Box::new(sub)
        }
    })
}

/// 메뉴 글의 `&` 는 단축 글자 표시다 — 폴더 이름의 것은 그대로 보이게 겹쳐 쓴다.
fn plain(t: &str) -> String {
    t.replace('&', "&&")
}
