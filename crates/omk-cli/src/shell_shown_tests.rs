//! 확인 창에 보인 것만 읽어 되살린 명령이 셸이 받은 글과 바이트까지 같은가.
#![allow(clippy::unwrap_used)]

use omk_bridge_core::exec::{ConfirmKind, ConfirmRequest};
use omk_bridge_core::pending_exec::Gone;
use tokio::sync::oneshot;

use crate::change_shown_tests::{Dice, meant};
use crate::confirm::whole;

/// 창의 글이 뜻하는 명령. 줄 번호와 줄 수가 맞지 않으면 `None`.
fn read(window: &str) -> Option<String> {
    let (_, body) = window.split_once("\n  ")?;
    // 가두지 못할 때의 안내 한 줄은 명령이 아니다.
    let body = match body.strip_prefix("\x1b[31m격리 없이") {
        Some(notice) => notice.split_once("\n  ")?.1,
        None => body,
    };
    let Some(rest) = body.strip_prefix("여러 줄 명령 (") else {
        return (!body.contains('\n')).then(|| meant(body))?;
    };
    let (count, rows) = rest.split_once("줄):\n")?;
    let rows: Vec<&str> = rows.split('\n').collect();
    if count.parse() != Ok(rows.len()) {
        return None;
    }
    let line = |(i, row): (usize, &&str)| {
        let (n, text) = row.split_once(" │ ")?;
        (n.trim().parse() == Ok(i + 1)).then(|| meant(text))?
    };
    let lines: Option<Vec<String>> = rows.iter().enumerate().map(line).collect();
    Some(lines?.join("\n"))
}

#[test]
fn any_command_is_read_back_from_its_window() {
    let mut dice = Dice(0x2545_f491_4f6c_dd1d);
    for n in 0..5000 {
        let command = dice.text(30);
        let req = ConfirmRequest {
            command: command.clone(),
            task_id: None,
            base: "/w".into(),
            kind: ConfirmKind::Exec,
            confined: true,
            long: false,
            settled: oneshot::channel().1,
            gone: Gone::never(),
        };
        let window = whole(&req, None, None);
        assert_eq!(read(&window).as_ref(), Some(&command), "{n}: {window:?}");
    }
}

/// 진짜 도구로 진짜 bash 까지 — bash 가 받은 글은 `BASH_EXECUTION_STRING` 에 그대로 있다.
#[test]
#[cfg(unix)]
fn what_is_shown_is_what_the_shell_gets() {
    use std::sync::{Arc, Mutex};

    use omk_agent::{Access, ChangePolicy, Tools};
    use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions};
    use omk_bridge_core::exec::{ConfirmAnswer, ExecHost};
    use omk_bridge_core::platform::Platform;
    use serde_json::json;

    use crate::change_shown_tests::Folder;

    let root = std::env::temp_dir().join(format!("omk-shell-shown-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let folder = Folder(root);
    let home = folder.0.to_str().unwrap().to_owned();
    let window: Arc<Mutex<Option<String>>> = Arc::default();
    let seen = window.clone();
    let host = ExecHost {
        confirm: Box::new(move |req| {
            *seen.lock().unwrap() = Some(whole(&req, None, None));
            Box::pin(async { ConfirmAnswer::Yes })
        }),
        env: vec![
            ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
            ("HOME".to_owned(), home.clone()),
        ],
        home: home.clone(),
        platform: Platform::Linux,
        sandbox_enabled: false,
        sandbox_profile_dir: home.clone(),
        auto_approve_all: false,
        on_auto_approve_change: None,
        exec_timeout_ms: 20_000,
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let core = BridgeCore::new(BridgeCoreOptions {
            folder: home,
            fs_timeout_ms: 5000,
            on_task_end: None,
        })
        .unwrap()
        .with_exec_host(host);
        let refuse = ChangePolicy::Refuse(String::new());
        let tools = Tools::new(core, 5000, refuse).await.unwrap();
        let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
        let tails = [
            "",
            " ",
            " &",
            " \\\n",
            "\n\n",
            "\ncat <<E\n\t a  \nE",
            " # 끝\t",
        ];
        for _ in 0..60 {
            let (text, tail) = (dice.text(20), tails[dice.below(tails.len())]);
            let command = format!("printf %s \"$BASH_EXECUTION_STRING\" > got; : '{text}'{tail}");
            let args = json!({"command": command}).to_string();
            let r = tools.call(Access::Full, "exec", &args).await;
            let got = std::fs::read(folder.0.join("got"));
            let got = String::from_utf8(got.unwrap_or_default()).unwrap();
            assert_eq!(got, command, "{r:?}");
            let window = window.lock().unwrap().take().unwrap();
            assert_eq!(read(&window), Some(got), "{window:?}");
            std::fs::remove_file(folder.0.join("got")).unwrap();
        }
    });
}
