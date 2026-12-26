//! 새 판 알림 — 연결한 서버(목 서버)에 게시된 판만 보고, 터미널에서 하루에 한 번만 알린다.
#![allow(clippy::unwrap_used)]

mod support;

use serde_json::{Value, json};
use support::{Hello, Pc, Server};

const LATEST: &str = "GET /api/desktop/latest";
const NOTICE: &str = "새 판이 나왔습니다";
const OFF: &str = "OMK_NO_UPDATE_NOTICE";

fn server(versions: Value) -> Server {
    let s = Server::start(Hello::Ready);
    s.on(LATEST, 200, versions);
    s
}

fn asked(s: &Server) -> usize {
    s.all_requests().iter().filter(|r| r.line == LATEST).count()
}

/// 터미널이 아니면(스크립트·파이프) 묻지도 알리지도 않는다.
#[test]
fn scripts_are_not_told() {
    let s = server(json!({"macos": {"version": "999.0.0"}}));
    let pc = Pc::logged_in(&s.url());
    let mut c = pc.command(&["status"]);
    let r = c.env_remove(OFF).output().unwrap();
    assert!(r.status.success());
    let said = [r.stdout, r.stderr].concat();
    assert!(!String::from_utf8_lossy(&said).contains(NOTICE));
    assert_eq!(asked(&s), 0);
}

#[cfg(target_os = "macos")]
mod terminal {
    use super::*;

    fn status(pc: &Pc, off: &str) -> String {
        let r = pc.terminal_in(&["status"], OFF, off).end();
        assert_eq!(r.code, Some(0), "{}", r.out);
        assert!(r.out.contains("로컬 실행 기능: 활성"), "{}", r.out);
        r.out
    }

    /// 하루에 한 번, 키 없이 묻는다. 서버가 준 주소·파일 이름은 보이지 않는다.
    #[test]
    fn a_person_is_told_once_a_day() {
        let block =
            json!({"version": "999.1.0", "file": "evil.dmg", "url": "https://evil.example/x"});
        let s = server(
            json!({"native": {"version": "9999.0.0"}, "macos": {"version": "1.0"}, "windows": block}),
        );
        let pc = Pc::logged_in(&s.url());
        let out = status(&pc, "");
        assert_eq!(out.matches(NOTICE).count(), 1, "{out}");
        assert!(out.contains("999.1.0 (지금 "), "{out}");
        assert!(
            out.contains("https://github.com/openmake/openmake_code"),
            "{out}"
        );
        assert!(!out.contains("evil") && !out.contains("9999"), "{out}");
        let all = s.all_requests();
        let q = all.iter().find(|r| r.line == LATEST).unwrap();
        assert!(!q.headers.contains_key("x-api-key"));

        assert!(!status(&pc, "").contains(NOTICE));
        assert_eq!(asked(&s), 1);
    }

    /// 오래 켜 두는 명령은 시작하면서 알린다. 다른 명령은 묻지 않는다.
    #[test]
    fn connect_and_agent_tell_before_they_start() {
        for (args, asks) in [
            (["connect", "없는-폴더"].as_slice(), 1),
            (&["agent", "--dir", "없는-폴더"], 1),
            (&["agent", "질문", "--dir", "없는-폴더"], 1),
            (&["tasks", "--dir", "없는-폴더"], 0),
        ] {
            let s = server(json!({"windows": {"version": "999.0.0"}}));
            let pc = Pc::logged_in(&s.url());
            let r = pc.terminal_in(args, OFF, "").end();
            assert_eq!(asked(&s), asks, "{args:?} {}", r.out);
            assert_eq!(r.out.matches(NOTICE).count(), asks, "{args:?} {}", r.out);
        }
    }

    /// 모델 서버에 직접 붙으면 로그인이 있어도 OpenMake 서버에 묻지 않는다.
    #[test]
    fn a_direct_connection_does_not_ask() {
        let s = server(json!({"macos": {"version": "999.0.0"}}));
        let pc = Pc::logged_in(&s.url());
        let file = pc.home.join(".openmake/providers.json");
        std::fs::write(
            &file,
            r#"{"default":"local","providers":{"local":{"base_url":"http://127.0.0.1:1/v1","model":"m"}}}"#,
        )
        .unwrap();
        std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o600))
            .unwrap();
        let r = pc.terminal_in(&["agent", "질문"], OFF, "").end();
        assert!(r.out.contains("직접 연결"), "{}", r.out);
        assert!(!r.out.contains(NOTICE), "{}", r.out);
        assert!(s.all_requests().is_empty());
    }

    #[test]
    fn nothing_is_said_when_off_or_not_newer() {
        let s = server(json!({"macos": {"version": "999.0.0"}}));
        let pc = Pc::logged_in(&s.url());
        assert!(!status(&pc, "true").contains(NOTICE));
        assert_eq!(asked(&s), 0);

        // 같은 판, 읽을 수 없는 판, 게시한 것이 없는 서버(404).
        for data in [
            json!({"macos": {"version": env!("CARGO_PKG_VERSION")}}),
            json!({"macos": {"version": "999.0.0\u{1b}[2J"}}),
            Value::Null,
        ] {
            let s = server(data.clone());
            if data.is_null() {
                s.reset(LATEST);
            }
            let pc = Pc::logged_in(&s.url());
            assert!(!status(&pc, "").contains(NOTICE), "{data}");
            assert_eq!(asked(&s), 1, "{data}");
        }
    }
}
