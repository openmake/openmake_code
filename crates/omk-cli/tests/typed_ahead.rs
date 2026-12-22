//! 질문이 뜨기 전에 친 글은 답이 아니다 — 실제 실행 파일을 터미널에 붙여 본다(macOS 는 의사 터미널, Windows 는 새 콘솔).
#![cfg(any(target_os = "macos", windows))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::{Duration, Instant};

use support::{Hello, Pc, Server, on_node};

const QUESTION: &str = "n=";

#[cfg(target_os = "macos")]
mod term {
    use super::support::{Live, Pc};

    pub const ENTER: &str = "\n";

    pub struct Term(Live);

    impl Term {
        pub fn start(pc: &Pc) -> Term {
            let mut live = pc.terminal(&["connect"]);
            // 앞선 출력의 글자를 메아리로 잘못 보지 않게 여기까지 읽어 둔다.
            live.until("연결됨");
            Term(live)
        }

        /// 질문이 없을 때 친다 — 메아리가 보이면 터미널에 쌓인 것이다.
        pub fn ahead(&mut self, text: &str) {
            self.0.keys(text);
            self.0.shown(text.trim_end());
        }

        pub fn keys(&mut self, text: &str) {
            self.0.keys(text);
        }

        /// 질문이 찍힐 때까지 읽는다.
        pub fn asking(&mut self) -> Result<(), String> {
            self.0.shown(super::QUESTION);
            self.0.shown(": ");
            Ok(())
        }

        /// 묻는 중의 Ctrl+C 는 답이 아니라 종료다.
        pub fn interrupt(mut self) {
            self.0.keys("\x03");
            let r = self.0.end();
            assert_eq!(r.code, Some(0));
            assert!(r.out.contains("연결을 종료합니다."), "{}", r.out);
        }
    }
}

#[cfg(windows)]
mod term {
    use super::support::Pc;
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

    pub const ENTER: &str = "\r";
    const DRIVER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/console.ps1");

    pub struct Term {
        driver: Child,
        stdin: Option<ChildStdin>,
        stdout: BufReader<ChildStdout>,
    }

    impl Term {
        pub fn start(pc: &Pc) -> Term {
            let mut c = Command::new("powershell.exe");
            c.args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
            ])
            .args(["-File", DRIVER, env!("CARGO_BIN_EXE_openmake-code")])
            .arg("connect")
            .arg(&pc.work);
            let mut c = pc.dress(c);
            // PowerShell 7 에서 부르면 그쪽 모듈 경로가 섞여 5.1 이 제 모듈을 못 찾는다.
            c.env_remove("PSModulePath")
                .stdin(Stdio::piped())
                .stderr(Stdio::inherit());
            let mut driver = c.spawn().unwrap();
            let mut t = Term {
                stdin: driver.stdin.take(),
                stdout: BufReader::new(driver.stdout.take().unwrap()),
                driver,
            };
            assert_eq!(t.reply(), "ready");
            t
        }

        fn reply(&mut self) -> String {
            let mut l = String::new();
            assert!(
                self.stdout.read_line(&mut l).unwrap() > 0,
                "콘솔 도우미가 끝났다"
            );
            l.trim().to_owned()
        }

        fn request(&mut self, line: &str) -> String {
            writeln!(self.stdin.as_mut().unwrap(), "{line}").unwrap();
            self.reply()
        }

        fn send(&mut self, text: &str) -> u32 {
            let codes: Vec<String> = text.encode_utf16().map(|c| format!("{c:x}")).collect();
            self.request(&format!("keys {}", codes.join(" ")))
                .parse()
                .unwrap()
        }

        /// 질문이 없을 때 친다 — 콘솔에 쌓여 있어야 한다.
        pub fn ahead(&mut self, text: &str) {
            assert!(self.send(text) > 0, "읽는 쪽이 없는데 입력이 사라졌다");
        }

        pub fn keys(&mut self, text: &str) {
            self.send(text);
        }

        /// 커서가 질문 줄에 있는가.
        pub fn asking(&mut self) -> Result<(), String> {
            let row = self.request("row");
            if row.contains(super::QUESTION) {
                Ok(())
            } else {
                Err(row)
            }
        }

        /// 넣어 준 키로는 Ctrl+C 신호를 만들 수 없다 — 끝내기만 한다.
        pub fn interrupt(self) {}
    }

    impl Drop for Term {
        fn drop(&mut self) {
            // 입력이 닫히면 도우미가 CLI 를 끝낸다.
            self.stdin = None;
            let _ = self.driver.wait();
        }
    }
}

/// 시킨 명령을 물을 때까지 기다린다. 묻는 모습을 보기 전에 결과가 오면 미리 친 글이 답이 된 것이다.
fn until_question(t: &mut term::Term, s: &Server, id: &str) {
    let end = Instant::now() + Duration::from_secs(20);
    while let Err(row) = t.asking() {
        if let Some(r) = s.arrived(id) {
            panic!("질문이 뜨기 전에 친 글이 {id} 의 답이 됐다: {r}");
        }
        assert!(Instant::now() < end, "질문이 뜨지 않았다. 커서 줄: {row:?}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn keys_typed_before_a_question_do_not_answer_it() {
    if on_node() {
        return;
    }
    let s = Server::start(Hello::Ready);
    let pc = Pc::logged_in(&s.url());
    let mut t = term::Term::start(&pc);
    s.wait_hello();
    let ran = |id: &str| pc.work.join(format!("{id}.txt")).exists();
    let ask = |id: &str| s.send_exec(id, &format!("echo x> {id}.txt"));
    let enter = term::ENTER;

    // Enter 까지 친 줄.
    t.ahead(&format!("y{enter}"));
    ask("line");
    until_question(&mut t, &s, "line");
    t.keys(&format!("n{enter}"));
    assert_eq!(
        (&s.result("line")["ok"], ran("line")),
        (&false.into(), false)
    );

    // Enter 를 아직 치지 않은 글자 — 뜬 뒤의 Enter 는 빈 줄(거부)이다.
    t.ahead("y");
    ask("partial");
    until_question(&mut t, &s, "partial");
    t.keys(enter);
    assert_eq!(
        (&s.result("partial")["ok"], ran("partial")),
        (&false.into(), false)
    );

    // 뜬 뒤에 친 글은 답이다.
    ask("after");
    until_question(&mut t, &s, "after");
    t.keys(&format!("y{enter}"));
    assert_eq!(
        (&s.result("after")["ok"], ran("after")),
        (&true.into(), true)
    );

    ask("interrupted");
    until_question(&mut t, &s, "interrupted");
    t.interrupt();
    assert!(!ran("interrupted"));
}
