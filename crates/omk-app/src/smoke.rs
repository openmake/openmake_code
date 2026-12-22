//! 연기 시험의 손과 눈 — 표준 입력 한 줄에 하나. `pick <Pick JSON>` 은 트레이 메뉴와 같은 길로 고르고, `eval <번호> <창> <JS>` 는 그
//! 창에서 돌려 결과를 `eval <번호> <JSON>` 으로 찍는다(창이 없으면 null). 화면이 부르는 명령·권한·CSP 는 배포 빌드 그대로다. 격리 실행에서만 듣는다.

use std::io::BufRead;

use omk_app_core::identity::ISOLATED_HOME_ENV;
use tauri::{AppHandle, Manager};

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
                _ => println!("bad {line}"),
            }
        }
    });
}

fn eval(app: &AppHandle, id: String, label: &str, js: &str) {
    let to = id.clone();
    let sent = app
        .get_webview_window(label)
        .map(|w| w.eval_with_callback(js, move |r| println!("eval {to} {r}")));
    if !matches!(sent, Some(Ok(()))) {
        println!("eval {id} null");
    }
}
