//! 연기 시험의 손과 눈 — 표준 입력 한 줄에 하나. `pick <Pick JSON>` 은 트레이 메뉴와 같은 길로 고르고, `eval <번호> <창> <JS>` 는 그
//! 창에서 돌려 결과를 `eval <번호> <JSON>` 으로 찍는다(창이 없으면 `none`). `close <창>` 은 제목 줄의 닫기와 같은 물음을 낸다.
//! `folder <경로>` 는 OS 의 폴더 고르기 창에서 대화할 폴더를 고른 것과 같다(그 창은 자동으로 누를 수 없다). `size <창> <폭> <높이>` 와 `theme <창> <light|dark>` 는
//! 사람이 창을 끌고 OS 의 밝기를 바꾼 것과 같다. `state` 는 지금 있는 창과 주 스레드가 도는지를 찍는다 — 창이 안 뜬 것과 떴는데 못 읽은 것을 가른다. 화면이 부르는 명령·권한·CSP 는 배포 빌드 그대로다. 격리 실행에서만 듣는다.

use std::io::BufRead;

use omk_app_core::identity::ISOLATED_HOME_ENV;
use tauri::{AppHandle, LogicalSize, Manager, Theme};

use crate::app::App;

pub fn listen(app: AppHandle) {
    if std::env::var_os(ISOLATED_HOME_ENV).is_none() {
        return;
    }
    // 배포 파일에 이 글이 있으면 릴리스가 멈춘다(`tools/release.mjs`).
    println!("omk-app smoke build");
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            match line.split_once(' ') {
                Some(("pick", json)) => match serde_json::from_str(json) {
                    Ok(p) => app.state::<App>().handle.pick(p),
                    Err(e) => println!("bad {e}"),
                },
                Some(("eval", rest)) => {
                    let mut p = rest.splitn(3, ' ');
                    let mut next = || p.next().unwrap_or_default();
                    eval(&app, next().to_owned(), next(), next());
                }
                Some(("close", label)) => {
                    if let Some(Err(e)) = app.get_webview_window(label).map(|w| w.close()) {
                        println!("close {label}: {e}");
                    }
                }
                Some(("folder", path)) => app.state::<App>().handle.chat_folder(path.to_owned()),
                Some(("size", rest)) => size(&app, rest),
                Some(("theme", rest)) => theme(&app, rest),
                None if line == "state" => state(&app),
                _ => println!("bad {line}"),
            }
        }
    });
}

fn size(app: &AppHandle, rest: &str) {
    let mut p = rest.split(' ');
    let w = p.next().and_then(|l| app.get_webview_window(l));
    let mut side = || p.next().and_then(|n| n.parse::<f64>().ok());
    match (w, side(), side()) {
        (Some(w), Some(wide), Some(high)) => {
            println!("size {:?}", w.set_size(LogicalSize::new(wide, high)));
        }
        _ => println!("bad size {rest}"),
    }
}

fn theme(app: &AppHandle, rest: &str) {
    let (label, name) = rest.split_once(' ').unwrap_or_default();
    let look = match name {
        "light" => Theme::Light,
        _ => Theme::Dark,
    };
    match app.get_webview_window(label) {
        Some(w) => println!("theme {:?}", w.set_theme(Some(look))),
        None => println!("bad theme {rest}"),
    }
}

fn eval(app: &AppHandle, id: String, label: &str, js: &str) {
    let to = id.clone();
    let Some(w) = app.get_webview_window(label) else {
        println!("eval {id} none");
        return;
    };
    if w.eval_with_callback(js, move |r| println!("eval {to} {r}"))
        .is_err()
    {
        println!("eval {id} failed");
    }
}

/// 창 목록은 바로 찍고, 보이는지는 주 스레드가 찍는다 — 둘째 줄이 없으면 주 스레드가 멈춰 있다.
fn state(app: &AppHandle) {
    let labels: Vec<String> = app.webview_windows().into_keys().collect();
    println!("state windows={labels:?}");
    let on_main = app.clone();
    let asked = app.run_on_main_thread(move || {
        for (label, w) in on_main.webview_windows() {
            println!(
                "state {label} visible={:?} focused={:?} url={:?}",
                w.is_visible(),
                w.is_focused(),
                w.url().map(|u| u.to_string())
            );
        }
        println!("state main thread runs");
    });
    if let Err(e) = asked {
        println!("state main thread: {e}");
    }
}
