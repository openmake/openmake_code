//! RSI 의 줄기 전체를 한 PC 와 한 서버로 잇는다 — 지침을 받아 싣고, 실패를 기록하고, 다음 실행에서 올리고, 서버의 답마다 다르게 군다. 서버는
//! 계약대로 답하고 요청을 계약에 대 본다. 조각마다의 시험은 `rsi.rs` 와 `src/*_tests.rs` 에 있다. 여기서는 끊긴 곳을 찾는다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use support::agent::{asks, says};
use support::rsi::{
    Contract, Fake, Reply, Wait, arrived, blank, configure, heard, idle, lines, recorded, settled,
    unix_now, until, upload_dir,
};
use support::{Pc, Run};

const NOTES: &str = "# Notes from the server";
/// 한 시간을 넘긴다 — 가진 지침은 서버에 다시 확인해야 쓴다. 서버가 느려도 옛 지침이 섞이지 않아 차례가 같다.
const LATER: i64 = 4000;
const DAY: i64 = 24 * 60 * 60;

fn note(id: u32, text: &str) -> Value {
    json!({"id": id.to_string(), "kind": "prompt", "scope": {"type": "agent", "id": "build"},
        "text": text, "expires_at": "2999-01-01T00:00:00.000Z", "stage": "active"})
}

fn read(p: &Path) -> Value {
    let text = std::fs::read_to_string(p).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

struct World {
    fake: Fake,
    pc: Pc,
}

impl World {
    fn new() -> World {
        let fake = Fake::new();
        let pc = Pc::logged_in(&fake.url);
        let on = json!({"record_evidence": true, "upload_evidence": true, "inject_guidance": true});
        configure(&pc, &json!({"rsi": on}));
        std::fs::write(pc.work.join("a.txt"), "글").unwrap();
        fake.set(|s| s.contract = Some(Contract::new()));
        World { fake, pc }
    }

    fn guidance_file(&self) -> std::path::PathBuf {
        self.pc.home.join(".openmake/guidance.json")
    }

    /// 기다리지 않고 시간을 보낸다 — 적어 둔 때를 모두 `secs` 초 앞으로 옮긴다.
    fn pass(&self, secs: i64) {
        let state = upload_dir(&self.pc.home).map(|d| d.join("state.json"));
        for p in [Some(self.guidance_file()), state].into_iter().flatten() {
            let mut v = read(&p);
            for at in ["/synced_at", "/sent_at", "/rest_until", "/wait/next_at"] {
                if let Some(t) = v.pointer_mut(at).filter(|t| t.as_i64() > Some(0)) {
                    *t = (t.as_i64().unwrap() - secs).into();
                }
            }
            if !v.is_null() {
                std::fs::write(&p, v.to_string()).unwrap();
            }
        }
    }

    /// 기다리는 이벤트들이 난 때를 차례로 `secs` 초 전으로 옮긴다.
    fn age(&self, secs: &[i64]) {
        let all = self.waiting();
        assert_eq!(all.len(), secs.len());
        let mut text = String::new();
        for (mut e, back) in all.into_iter().zip(secs) {
            let at = time::OffsetDateTime::from_unix_timestamp(unix_now() - back).unwrap();
            let (date, (h, m, s)) = (at.date(), at.to_hms());
            e["ts"] = format!("{date}T{h:02}:{m:02}:{s:02}Z").into();
            text += &format!("{e}\n");
        }
        let queue = upload_dir(&self.pc.home).unwrap().join("queue.jsonl");
        std::fs::write(queue, text).unwrap();
    }

    /// 모으는지 묻기만 하고 보낼 것은 없는 질문.
    fn ask_first(&self, model: Vec<Reply>) -> Run {
        self.ask_when(model, settled(&self.pc, &self.fake))
    }

    /// 질문 하나를 돌린다. 모델은 지침을 확인하고 올리기가 `sent` 까지 간 뒤에 답한다 — 이 PC 가 답을 다 적은 뒤라 차례가 늘 같다. 올리는
    /// 폴더는 첫 이벤트가 날 때 생긴다.
    fn ask(&self, model: Vec<Reply>, sent: fn(&Path) -> bool) -> Run {
        let (home, fake, before) = (self.pc.home.clone(), self.fake.clone(), self.fake.asked());
        // 앞의 질문이나 다른 창이 남긴 파일만 보면, 이 질문의 올리는 쪽이 잠금을 쥐기도 전에 끝났다고 본다. 묻는 쪽은 잠금부터 쥔다 —
        // 물은 것을 먼저 보고 잠금을 나중에 본다.
        let sent = move || {
            let dir = upload_dir(&home).unwrap_or_default();
            (fake.asked() > before || resting(&dir)) && sent(&dir) && idle(&home)
        };
        self.ask_when(model, Arc::new(sent))
    }

    fn ask_when(&self, model: Vec<Reply>, sent: Wait) -> Run {
        let guidance = self.guidance_file();
        // 한 번 참이면 끝까지 참이다 — 그 뒤에 난 이벤트가 대기열을 다시 채운다.
        let passed = AtomicBool::new(false);
        let done: Wait = Arc::new(move || {
            let synced = read(&guidance)["synced_at"].as_i64();
            let now = passed.load(Ordering::SeqCst)
                || synced.is_some_and(|t| unix_now() - t < 60) && sent();
            passed.store(now, Ordering::SeqCst);
            now
        });
        self.fake.set(|s| {
            s.model = model.into();
            s.wait = Some(done);
        });
        let r = self.pc.run(&["agent", "SECRET-QUESTION"]);
        assert_eq!((r.code, r.out.as_str()), (Some(0), "답\n"), "{}", r.err);
        r
    }

    /// 마지막 모델 호출의 시스템 프롬프트.
    fn prompt(&self) -> String {
        self.fake.prompts().pop().unwrap()
    }

    fn waiting(&self) -> Vec<Value> {
        lines(&upload_dir(&self.pc.home).unwrap().join("queue.jsonl"))
    }

    fn server<T>(&self, f: impl FnOnce(&mut Contract) -> T) -> T {
        self.fake.contract(f)
    }

    fn status(&self) -> String {
        self.pc.run(&["agent", "rsi"]).out
    }
}

/// 모으는지 들었고, 보낼 것이 없거나 다 보냈거나 버렸다.
fn emptied(d: &Path) -> bool {
    (d.join("pass").exists() || rested(d)) && lines(&d.join("queue.jsonl")).is_empty()
}

/// 모으지 않는다고 들었다.
fn rested(d: &Path) -> bool {
    read(&d.join("state.json"))["rest_until"].is_i64()
}

/// 쉬는 날이 남았다 — 올리는 쪽이 묻지 않는다.
fn resting(d: &Path) -> bool {
    let until = read(&d.join("state.json"))["rest_until"].as_i64();
    until.is_some_and(|t| t > unix_now())
}

fn failed_once(d: &Path) -> bool {
    read(&d.join("state.json"))["wait"]["fails"] == 1
}

fn any(_: &Path) -> bool {
    true
}

/// 첫 호출은 지침보다 먼저 나갔을 수 있어 두 번 부르게 한다 — 볼 것은 마지막 호출이다.
fn answer() -> Vec<Reply> {
    vec![asks("read", json!({"path": "a.txt"})), says("답")]
}

/// 지침이 들어간 뒤에 실패한다.
fn failure() -> Vec<Reply> {
    vec![
        asks("read", json!({"path": "a.txt"})),
        asks("read", json!({"path": "SECRET-FILE.rs"})),
        says("답"),
    ]
}

#[test]
fn from_the_notes_to_a_failure_and_back_to_the_server() {
    let w = World::new();
    // 하나는 너무 길고, 여덟을 넘는 둘은 자리가 없다.
    w.server(|c| {
        c.items = (1..=11).map(|n| note(n, &format!("NOTE-{n}."))).collect();
        c.items[0]["text"] = "NOTE-LONG ".repeat(200).into();
    });
    let fits: Vec<String> = (2..=9).map(|n: u32| n.to_string()).collect();

    // ── 지침을 받아 싣고, 실패를 그 지침과 함께 적는다. 아직 보낼 것은 없다.
    let r = w.ask_first(failure());
    assert!(r.err.contains("서버가 준 지침 8개"), "{}", r.err);
    let prompt = w.prompt();
    let (_, notes) = prompt.split_once(NOTES).unwrap();
    let shown = |n: u32| notes.contains(&format!("\n- NOTE-{n}."));
    assert!((2..=9).all(shown) && !shown(10) && !shown(11) && !notes.contains("NOTE-LONG"));
    let first = recorded(&w.pc);
    let what: Vec<_> = first.iter().map(|e| &e["signal_type"]).collect();
    assert_eq!(what, ["tool_error", "task_outcome"]);
    let r1 = w.server(|c| c.revision());
    for e in &first {
        let d = &e["detail"];
        assert_eq!(d["guidance_ids"], json!(fits));
        assert_eq!(d["guidance_dropped_ids"], json!(["1", "10", "11"]));
        assert_eq!(d["guidance_revision"], r1);
    }
    arrived(&w.waiting(), &first);
    assert!(w.server(|c| c.took.is_empty()));

    // ── 다음 실행이 그것을 올린다. 지침은 그대로라 304 이고, 계속 실린다.
    w.pass(LATER);
    w.ask(answer(), emptied);
    w.server(|c| {
        assert_eq!(
            (&c.guided[..], &c.took[..]),
            (&[200, 304][..], &[(2, 0)][..])
        );
        arrived(&c.ledger, &first);
    });
    assert_eq!(w.prompt(), prompt);
    let second = recorded(&w.pc).split_off(2);
    assert_eq!(second[0]["detail"]["guidance_revision"], r1);

    // ── 서버가 저장한 뒤 답이 오지 않으면 같은 것을 다시 보낸다 — 서버에는 한 번만 남는다.
    w.server(|c| c.hangs_up = true);
    w.ask(failure(), failed_once);
    w.pass(LATER);
    w.ask(failure(), emptied);
    let all = recorded(&w.pc);
    assert_eq!(all.len(), 7);
    w.server(|c| {
        assert_eq!(c.took[1..], [(3, 0)]);
        arrived(&c.ledger, &all[..5]);
    });

    // ── 버렸다는 것도 끝난 것이다 — 다시 보내지 않는다. 그 사이 지침이 바뀌었다: 하나는 멈춰 목록에서 빠졌고 하나는 새것이다.
    w.server(|c| {
        c.drops = 1;
        c.items = vec![note(3, "NOTE-3."), note(12, "NOTE-12.")];
    });
    w.pass(LATER);
    let r = w.ask(answer(), emptied);
    assert!(r.err.contains("서버가 준 지침 2개"), "{}", r.err);
    let notes = w.prompt();
    assert!(notes.ends_with("\n- NOTE-3.\n- NOTE-12."), "{notes}");
    w.server(|c| assert_eq!(c.took[2..], [(1, 1)]));
    let last = recorded(&w.pc).pop().unwrap();
    assert_eq!(last["detail"]["guidance_ids"], json!(["3", "12"]));
    assert!(last["detail"].get("guidance_dropped_ids").is_none());
    assert_eq!(
        last["detail"]["guidance_revision"],
        w.server(|c| c.revision())
    );
    arrived(&w.waiting(), &[last]);

    // ── 서버가 지침을 끄면 프롬프트와 이 PC 에서 사라진다. 증거는 지침 없이 계속 간다.
    w.server(|c| c.kill_switch = true);
    w.pass(LATER);
    w.ask(answer(), emptied);
    assert!(!w.prompt().contains(NOTES));
    let kept = std::fs::read_to_string(w.guidance_file()).unwrap();
    assert!(!kept.contains("NOTE"), "{kept}");
    assert!(w.status().contains("서버가 지침을 껐습니다"));
    w.server(|c| assert_eq!(c.took[3..], [(1, 0)]));
    let last = recorded(&w.pc).pop().unwrap();
    let detail = last["detail"].as_object().unwrap();
    assert!(!detail.keys().any(|k| k.starts_with("guidance")), "{last}");
    // 다시 켜면 돌아온다.
    w.server(|c| c.kill_switch = false);
    w.pass(LATER);
    w.ask(answer(), emptied);
    assert!(w.prompt().contains("NOTE-12."));
    w.server(|c| assert_eq!(c.guided, [200, 304, 304, 200, 200, 200]));

    // ── 서버가 이 사용자의 신호를 모으지 않는다(수집을 껐거나 고지를 확인하지 않았다) — 그 답을 들은 때부터 보내지도 쌓지도 않는다. 지침은 따로다.
    let before = recorded(&w.pc).len();
    let stored = w.server(|c| {
        c.collecting = false;
        c.ledger.len()
    });
    w.pass(LATER);
    w.ask(failure(), emptied);
    w.pass(LATER);
    let r = w.ask(failure(), any);
    assert!(
        r.err
            .contains("웹에서 고지를 확인하지 않았거나 수집을 껐습니다"),
        "{}",
        r.err
    );
    assert!(w.prompt().contains("NOTE-12."));
    assert_eq!((recorded(&w.pc).len(), w.waiting().len()), (before, 0));
    // 이벤트는 하나도 나가지 않았다.
    w.server(|c| assert_eq!((c.took.len(), c.ledger.len()), (5, stored)));
    assert!(w.status().contains("쌓지 않는 중"));

    // ── 하루가 지나면 다시 해 본다. 그 사이 사용자가 켰거나 고지를 확인했으면 이어진다.
    w.server(|c| c.collecting = true);
    w.pass(DAY);
    w.ask_first(answer());
    w.ask(answer(), emptied);
    let all = recorded(&w.pc);
    assert_eq!(all.len(), before + 2);
    w.server(|c| {
        assert_eq!(c.took[5..], [(1, 0)]);
        arrived(&c.ledger[stored..], &all[before..=before]);
        // 주고받은 것이 모두 계약에 맞았고, 글은 한 번도 나가지 않았다.
        assert_eq!(c.wrong, Vec::<String>::new());
        let stored = Value::from(c.ledger.clone()).to_string();
        assert!(!stored.contains("SECRET") && !stored.contains("NOTE"));
    });
}

/// 고지를 보기 전에 시작한 질문의 것은 서버가 버린다. 그것으로 쉬지 않고, 본 뒤에 시작한 질문부터 모인다.
#[test]
fn only_questions_begun_after_the_notice_are_kept() {
    let w = World::new();
    w.ask_first(failure());
    w.age(&[600, 600]);
    w.server(|c| c.noticed_at = unix_now() - 300);
    w.ask(failure(), emptied);
    w.ask(answer(), emptied);
    let all = recorded(&w.pc);
    assert_eq!(all.len(), 5);
    w.server(|c| {
        assert_eq!(c.took, [(0, 2), (2, 0)]);
        arrived(&c.ledger, &all[2..4]);
        assert_eq!(c.wrong, Vec::<String>::new());
    });
}

/// 이 PC 의 시계가 2분 앞선 채 첫 질문을 했고(모아 둔 것이 없었다) 그 1분 뒤에 고지를 보았다. 다음 질문 전에 시계를 고쳤어도, 고지 전에 시작한 것은
/// 서버에 남지 않는다. 뒤에 시작한 것은 남는다.
#[test]
fn a_fast_clock_does_not_carry_old_questions_past_the_notice() {
    let w = World::new();
    w.server(|c| c.pc_ahead = 120);
    w.ask_first(failure());
    w.server(|c| {
        c.noticed_at = unix_now() - 60;
        c.pc_ahead = 0;
    });
    w.ask(failure(), emptied);
    w.ask(answer(), emptied);
    w.server(|c| {
        assert_eq!(c.took, [(0, 2), (2, 0)]);
        arrived(&c.ledger, &recorded(&w.pc)[2..4]);
        assert_eq!(c.wrong, Vec::<String>::new());
    });
}

/// 서버가 RSI 를 껐거나, 코딩 클라이언트에는 아직 지침을 주지 않거나, 이 경로를 모르는 옛 서버다. 답은 그대로고, 알리는 것은 받지 않는 서버에
/// 올리기를 멈췄다는 것뿐이다.
#[test]
fn a_server_that_is_off_or_old_is_passed_over_quietly() {
    for server in ["off", "no surface", "404", "501"] {
        let w = World::new();
        w.server(|c| {
            c.items = vec![note(1, "NOTE-1.")];
            c.on = server != "off";
            c.surface = server != "no surface";
        });
        if let Ok(status) = server.parse() {
            w.fake.set(|s| {
                s.contract = None;
                s.rsi = Some((status, "text/html", "없음".to_owned()));
            });
        }
        let run = |wait| {
            w.fake.set(|s| {
                s.model = failure().into();
                s.wait = wait;
            });
            let r = w.pc.run(&["agent", "가"]);
            assert_eq!((r.code, r.out.as_str()), (Some(0), "답\n"), "{server}");
            assert!(!r.err.contains("주의"), "{server}: {}", r.err);
            r.err
        };
        // 서버의 답을 적은 뒤에 모델이 답한다 — 받는 서버면 할 일을 마친 뒤다.
        let runs = [0; 3].map(|_| {
            run(Some(match server {
                "no surface" => settled(&w.pc, &w.fake),
                _ => heard(&w.pc, "wait"),
            }))
        });
        assert!(runs[0].contains("서버에 올립니다"), "{}", runs[0]);
        for later in &runs[1..] {
            if server == "off" {
                assert!(later.contains("올리기는 멈춰 두었습니다"), "{later}");
            } else {
                assert_eq!(later, &runs[0], "{server}");
            }
        }
        // 받지 않는 곳에는 한 번 물은 뒤로 묻지 않는다. 이벤트는 나가지 않았다.
        if server != "no surface" {
            let sent = w.fake.evidence();
            assert!(sent.iter().all(blank), "{server}: {sent:?}");
            // 이 길이 없는 서버에만 증거를 보내는 길로 다시 묻는다.
            let again = usize::from(server == "404");
            assert_eq!((w.fake.asked(), sent.len()), (1, again), "{server}");
        }
        // 올리는 곳이 어떻든 이 PC 의 기록은 이어진다.
        assert_eq!(recorded(&w.pc).len(), 6, "{server}");
        assert!(!w.fake.prompts().iter().any(|p| p.contains(NOTES)));
        match server {
            "off" => w.server(|c| assert_eq!((c.took.len(), &c.wrong[..]), (0, &[][..]))),
            "no surface" => w.server(|c| assert_eq!((c.took[0], &c.wrong[..]), ((2, 0), &[][..]))),
            _ => {}
        }
    }
}

/// 여러 창이 한 대기열과 한 지침 파일을 함께 쓴다 — 잃는 이벤트도, 서버에 두 번 남는 이벤트도 없다. 파일 잠금은 OS 마다 다르다.
#[test]
fn windows_running_at_once_lose_and_repeat_nothing() {
    let w = World::new();
    for round in 1..=2 {
        // 앞 차례에 보내던 것이 끊겼으면 1분을 물러나 있어 네 창이 묻지 않는다.
        w.pass(LATER);
        // 네 창이 모두 답을 들은 뒤에 모델이 답한다. 끝날 때 그 답을 기다리는 것은 1초까지고 그 뒤에는 버리므로, 물었는지만 보면 서버의 답이
        // 늦을 때 버린 것을 잃은 것으로 센다 — 한 번은 그보다 늦춘다.
        let fake = w.fake.clone();
        let told: Wait = Arc::new(move || fake.told() >= 4 * round);
        w.fake.set(|s| {
            s.wait = Some(told);
            s.model = (0..4).map(|_| says("답")).collect();
            s.late = Duration::from_secs(if round == 1 { 2 } else { 0 });
        });
        let start = |_| w.pc.command(&["agent", "가"]).spawn().unwrap();
        let running: Vec<_> = (0..4).map(start).collect();
        for child in running {
            let o = child.wait_with_output().unwrap();
            let err = String::from_utf8(o.stderr).unwrap();
            assert_eq!(o.status.code(), Some(0), "{err}");
            assert!(!err.contains("주의"), "{err}");
        }
    }
    w.pass(LATER);
    w.ask(answer(), emptied);
    let ids = |all: &[Value]| {
        let mut ids: Vec<String> = all.iter().map(|e| e["id"].to_string()).collect();
        ids.sort();
        ids
    };
    // 마지막 질문의 것은 아직 이 PC 에만 있다.
    let kept = recorded(&w.pc);
    let (_, sent) = kept.split_last().unwrap();
    assert_eq!(sent.len(), 8);
    w.server(|c| {
        assert_eq!(ids(&c.ledger), ids(sent));
        assert_eq!(c.wrong, Vec::<String>::new());
    });
}

/// 서버가 모으지 않는다고 답한 때에 다른 창이 대기열을 쥐고 있어도, 하루 뒤 다시 모을 때 그때 있던 것은 서버에 가지 않는다.
#[test]
fn what_was_left_when_collecting_stopped_never_arrives() {
    let w = World::new();
    w.ask(failure(), |_| true);
    assert_ne!(w.waiting(), Vec::<Value>::new());
    let dir = upload_dir(&w.pc.home).unwrap();
    let held = std::fs::File::options()
        .write(true)
        .open(dir.join("queue.lock"))
        .unwrap();
    // 허락이 없는 것은 올릴 것이 아니다 — 상태가 그렇게 알린다.
    assert!(w.status().contains(", 마지막으로 올린 때") && !w.status().contains("멈춤"));
    let (pass, aside) = (dir.join("pass"), dir.join("aside"));
    std::fs::rename(&pass, &aside).unwrap();
    assert!(w.status().contains("아직 버리지 못해 멈춤"));
    std::fs::rename(&aside, &pass).unwrap();

    held.lock().unwrap();
    w.server(|c| c.collecting = false);
    w.ask(answer(), rested);
    held.unlock().unwrap();
    // 쥐고 있어도 버린다.
    assert_eq!(w.waiting(), Vec::<Value>::new());

    w.server(|c| c.collecting = true);
    w.pass(DAY + 1);
    w.ask(answer(), emptied);
    w.ask(answer(), emptied);
    // 하루 뒤의 첫 질문에서 난 것만 갔다.
    let kept = recorded(&w.pc);
    w.server(|c| {
        assert_eq!(c.ledger.len(), 1);
        assert_eq!(c.ledger[0]["id"], kept[kept.len() - 2]["id"]);
        assert_eq!(c.wrong, Vec::<String>::new());
    });
}

impl World {
    /// 질문이 도는 창을 띄우고, 모은다는 답을 듣고 모델을 부를 때까지 기다린다. 깃발을 올리면 모델이 답한다.
    fn running(&self) -> (std::process::Child, Arc<AtomicBool>) {
        let flag = Arc::new(AtomicBool::new(false));
        let up = Arc::clone(&flag);
        let (told, calls) = (self.fake.told(), self.fake.prompts().len());
        self.fake
            .set(|s| s.wait = Some(Arc::new(move || up.load(Ordering::SeqCst))));
        let child = self.pc.command(&["agent", "가"]).spawn().unwrap();
        until("도는 창", || {
            let heard = upload_dir(&self.pc.home).is_some_and(|d| d.join("pass").exists());
            self.fake.told() > told
                && self.fake.prompts().len() > calls
                && heard
                && idle(&self.pc.home)
        });
        self.fake.set(|s| s.wait = None);
        (child, flag)
    }

    /// 사용자가 설정에서 올리기를 켜거나 끈다.
    fn upload(&self, on: bool) {
        let rsi = json!({"record_evidence": true, "upload_evidence": on, "inject_guidance": true});
        configure(&self.pc, &json!({"rsi": rsi}));
    }

    /// 끈 채로 다른 창을 한 번 돌린다 — 모아 둔 것을 버린다.
    fn runs_while_off(&self) {
        self.fake.set(|s| {
            s.wait = None;
            s.model = answer().into();
        });
        assert_eq!(self.pc.run(&["agent", "가"]).code, Some(0));
        assert_eq!(upload_dir(&self.pc.home), None);
    }

    /// 도는 창이 실패를 겪고 끝난다.
    fn fails(&self, (child, flag): (std::process::Child, Arc<AtomicBool>)) {
        self.fake.set(|s| {
            s.wait = None;
            s.model = failure().into();
        });
        flag.store(true, Ordering::SeqCst);
        ended(child);
    }

    fn rest(&self) -> Option<i64> {
        let dir = upload_dir(&self.pc.home)?;
        read(&dir.join("state.json"))["rest_until"].as_i64()
    }

    /// 다시 모으게 된 뒤의 첫 질문에서 난 것만 서버에 간다.
    fn only_the_new_arrives(&self) {
        self.fake.set(|s| s.gate = None);
        self.server(|c| c.collecting = true);
        self.ask(answer(), emptied);
        self.ask(answer(), emptied);
        self.server(|c| assert_eq!((c.ledger.len(), &c.wrong), (1, &vec![])));
    }
}

fn ended(child: std::process::Child) {
    let o = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(0), "{err}");
}

/// 두 창이 1초 넘게 어긋나게 시작해 함께 모으지 않는다고 듣고, 먼저 시작한 창이 나중에 버린다. 그 뒤 이미 돌던 창에서 난 것은 다시 모으게 되어도
/// 서버에 가지 않는다.
#[test]
fn windows_told_no_together_do_not_let_a_running_one_leak() {
    let w = World::new();
    let running = w.running();
    let dir = upload_dir(&w.pc.home).unwrap();
    let held = std::fs::File::options()
        .write(true)
        .open(dir.join("queue.lock"))
        .unwrap();
    held.lock().unwrap();
    // 둘 다 물은 뒤에 먼저 온 창이 답을 듣고, 그 창이 쉬는 날을 적은 뒤에 나중 창이 듣는다.
    let first = std::sync::Mutex::new(None);
    let (state, fake, asked) = (dir.clone(), w.fake.clone(), w.fake.asked());
    let gate: Wait = Arc::new(move || {
        let me = std::thread::current().id();
        let first = *first.lock().unwrap().get_or_insert(me) == me;
        match first {
            true => fake.asked() >= asked + 2,
            false => rested(&state),
        }
    });
    w.server(|c| c.collecting = false);
    let told = w.fake.told();
    // 두 창이 버릴 때까지 모델이 답하지 않는다 — 먼저 끝나면 버리지 못한다.
    let done = Arc::new(AtomicBool::new(false));
    let end = Arc::clone(&done);
    w.fake.set(|s| {
        s.gate = Some(gate);
        s.wait = Some(Arc::new(move || end.load(Ordering::SeqCst)));
        s.model = [says("답"), says("답")].into();
    });
    let start = || w.pc.command(&["agent", "가"]).spawn().unwrap();
    let a = start();
    until("먼저 온 창의 물음", || w.fake.asked() > asked);
    std::thread::sleep(Duration::from_millis(1100));
    let b = start();
    until("두 창의 답", || w.fake.told() >= told + 2);
    // 나중 창도 적을 만큼만 — 먼저 온 창이 잠금을 기다리는 동안이다.
    std::thread::sleep(Duration::from_millis(50));
    held.unlock().unwrap();
    std::thread::sleep(Duration::from_millis(150));
    done.store(true, Ordering::SeqCst);
    [a, b].into_iter().for_each(ended);
    assert!(w.rest().is_some());
    w.fails(running);
    assert_eq!(w.waiting(), Vec::<Value>::new());

    w.pass(DAY + 1);
    w.only_the_new_arrives();
}

/// 이미 돌던 창이 있는데 올리기를 껐다 켜도, 끄기 전의 것과 그 창에서 난 것은 서버에 가지 않는다. 모으지 않는다고 들은 뒤여도 같다.
#[test]
fn off_and_on_again_does_not_let_a_running_window_leak() {
    for told_no in [true, false] {
        let w = World::new();
        let running = w.running();
        if told_no {
            w.server(|c| c.collecting = false);
            w.ask(answer(), rested);
        } else {
            w.ask(answer(), emptied);
            assert_ne!(w.waiting(), Vec::<Value>::new());
        }
        w.upload(false);
        w.runs_while_off();
        w.fails(running);
        w.upload(true);
        w.only_the_new_arrives();
    }
}

/// 모으는지 묻고 답을 기다리는 사이에 껐으면, 그 뒤에 모은다고 들어도 그 질문의 것은 쌓이지도 가지도 않는다.
#[test]
fn turning_off_while_a_window_is_asking_keeps_its_question_here() {
    let w = World::new();
    let (open, up) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let (o, u) = (Arc::clone(&open), Arc::clone(&up));
    w.fake.set(|s| {
        s.gate = Some(Arc::new(move || o.load(Ordering::SeqCst)));
        s.wait = Some(Arc::new(move || u.load(Ordering::SeqCst)));
    });
    let (asked, told) = (w.fake.asked(), w.fake.told());
    let child = w.pc.command(&["agent", "가"]).spawn().unwrap();
    until("묻는 창", || {
        w.fake.asked() > asked && !w.fake.prompts().is_empty()
    });
    w.upload(false);
    w.runs_while_off();
    open.store(true, Ordering::SeqCst);
    until("답", || w.fake.told() > told);
    w.fails((child, up));
    assert_eq!(upload_dir(&w.pc.home), None);
    w.upload(true);
    w.only_the_new_arrives();
}

#[cfg(target_os = "macos")]
const TOLD: &str = "이 창에서는 증거를 더 올리지 않습니다";

/// 열려 있던 창은 끈 뒤의 질문부터 올리지 않고 그렇게 알린다. 다시 켜도 새로 띄울 때까지 그대로다. 끈 채로 다른 창을 돌렸는지와 상관없다.
#[cfg(target_os = "macos")]
#[test]
fn an_open_window_stops_once_turned_off() {
    for other in [false, true] {
        let w = World::new();
        // 첫 답의 증거는 올리는 쪽이 끝난 뒤에 난다 — 먼저 나면 끄기 전에 서버로 간다.
        let sent = settled(&w.pc, &w.fake);
        w.fake.set(|s| {
            s.model = answer().into();
            s.wait = Some(sent);
        });
        let mut t = w.pc.terminal(&["agent", "--no-tui"]);
        t.answer("\n> ", "하나");
        t.until("답");
        until("첫 질문의 허락", || {
            upload_dir(&w.pc.home).is_some_and(|d| d.join("pass").exists())
        });
        w.fake.set(|s| s.wait = None);
        w.upload(false);
        if other {
            w.runs_while_off();
            // 이 창이 묻기 전에 다시 켠다.
            w.upload(true);
        }
        for _ in 0..2 {
            w.fake.set(|s| s.model = failure().into());
            t.answer("\n> ", "다음");
            t.until("답");
            w.upload(true);
        }
        t.answer("\n> ", "/exit");
        let r = t.end();
        assert_eq!((r.code, r.out.matches(TOLD).count()), (Some(0), 1));
        assert_eq!(upload_dir(&w.pc.home), None);
        w.only_the_new_arrives();
    }
}

/// 설정 파일이 없어지거나 깨지면 켜 둔 것인지 알 수 없다 — 열려 있던 창은 멈추고, 파일이 돌아와도 그대로다.
#[cfg(target_os = "macos")]
#[test]
fn an_open_window_stops_when_its_settings_are_gone_or_broken() {
    for broken in [false, true] {
        let w = World::new();
        w.fake.set(|s| s.model = answer().into());
        let mut t = w.pc.terminal(&["agent", "--no-tui"]);
        t.answer("\n> ", "하나");
        t.until("답");
        until("첫 질문의 허락", || {
            upload_dir(&w.pc.home).is_some_and(|d| d.join("pass").exists())
        });
        let asked = w.fake.asked();
        let settings = w.pc.home.join(".openmake/agent.json");
        match broken {
            true => std::fs::write(settings, "{").unwrap(),
            false => std::fs::remove_file(settings).unwrap(),
        }
        for _ in 0..2 {
            w.fake.set(|s| s.model = answer().into());
            t.answer("\n> ", "다음");
            t.until("답");
            w.upload(true);
        }
        t.answer("\n> ", "/exit");
        let r = t.end();
        assert_eq!((r.code, r.out.matches(TOLD).count()), (Some(0), 1));
        assert_eq!(w.fake.asked(), asked);
    }
}
