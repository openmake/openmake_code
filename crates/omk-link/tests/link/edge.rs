//! 잠기는 때와 밀린 것, 그리고 새지 않아야 하는 것.

use std::sync::atomic::AtomicBool;
use std::sync::mpsc as std_mpsc;

use omk_app_core::controller::AwayLine;
use omk_app_core::dialog::Seat;
use tokio::sync::oneshot;

use super::*;

/// 대화를 읽는 부름. 답은 작다.
fn other() -> Value {
    json!({ "type": "chat", "session": "s-2", "since": 0 })
}

/// 잠글 때보다 짝이 끝날 때가 먼저 온다.
fn aged(paired: &mut Paired) {
    paired.at -= 30 * DAY - HOUR;
}

/// 짝이 오래되었으면 30일이 지나게, 아니면 잠글 때가 되게 한다.
fn pass(bed: &Bed, old: bool) {
    bed.clock.pass(if old { 2 * HOUR } else { 12 * HOUR });
}

/// 상한까지 보낸 뒤 대화와 물음이 PC 에 밀려 있다.
fn behind<F: Future<Output = ()>>(f: impl FnOnce(Bed, Paired, AbortHandle, Phone) -> F) {
    behind_in(10 * MS, false, f);
}

/// 때가 되었는지는 `tick` 마다 본다.
fn behind_in<F: Future<Output = ()>>(
    tick: Duration,
    old: bool,
    f: impl FnOnce(Bed, Paired, AbortHandle, Phone) -> F,
) {
    waiting(
        |bed| (bed.times.window, bed.times.tick) = (1500 * MS, tick),
        |bed, mut paired, app| async move {
            if old {
                aged(&mut paired);
            }
            let start = bed.relay.sent();
            let serving = bed.serve(&app, &paired);
            let mut phone = bed.ready(&paired).await;
            phone.json("now").await;
            fill(&bed, &mut phone, start + 50).await;
            app.writes("보겠습니다");
            app.runs(1, "ls");
            phone.say_json(&json!({ "type": "chat", "session": SESSION, "since": 0 }));
            tokio::time::sleep(100 * MS).await;
            assert_eq!(bed.relay.sent(), start + 50, "밀리지 않았다");
            f(bed, paired, serving.0.abort_handle(), phone).await;
        },
    );
}

/// 잠긴 동안 나가는 것은 `LOCKED` 뿐이다(규격 5.5절). 밀린 것이 있으면 그 연결은 끝난다.
#[test]
fn nothing_that_was_behind_goes_out_after_the_lock() {
    behind(|bed, paired, _, phone| async move {
        bed.clock.pass(12 * HOUR);
        assert_eq!(phone.rest().await, []);
        let mut phone = bed.phone(&paired).await;
        assert!(matches!(phone.hear().await, Some(Got::Locked(_))));
    });
}

/// 때가 되었는지 보는 간격 사이에 상한이 먼저 풀려도, 밀린 것은 나가지 않는다.
#[test]
fn nothing_that_was_behind_goes_out_between_two_looks() {
    for old in [false, true] {
        behind_in(HOUR, old, |bed, paired, serving, phone| async move {
            pass(&bed, old);
            assert_eq!(phone.rest().await, [], "{old}");
            bed.until("짝이 끝났는지 어긋난다", || {
                serving.is_finished() == old
            })
            .await;
            if !old {
                let mut phone = bed.phone(&paired).await;
                assert!(matches!(phone.hear().await, Some(Got::Locked(_))));
            }
        });
    }
}

#[test]
fn nothing_that_was_behind_goes_out_after_a_mistake() {
    behind(|bed, paired, _, mut phone| async move {
        phone.say(0x07, &[]);
        assert_eq!(phone.rest().await, []);
        bed.ready(&paired).await;
    });
}

#[test]
fn nothing_that_was_behind_goes_out_after_giving_up() {
    behind(|_, _, stop, phone| async move {
        stop.abort();
        assert_eq!(phone.rest().await, []);
    });
}

/// 묶음이 소켓에 걸린 채로 잠겼다. 걸린 것은 되돌릴 수 없으니 소켓을 끊는다.
#[test]
fn a_lock_with_a_frame_stuck_in_the_socket_cuts_the_socket() {
    waiting(
        |bed| bed.relay.narrow(512),
        |bed, paired, app| async move {
            let _serving = bed.serve(&app, &paired);
            let mut phone = bed.ready(&paired).await;
            phone.json("now").await;
            bed.relay.stall(true);
            phone.say_json(&json!({ "type": "chat", "session": SESSION, "since": 0 }));
            for _ in 0..8 {
                phone.say_json(&other());
            }
            tokio::time::sleep(100 * MS).await;
            bed.clock.pass(12 * HOUR);
            bed.passed(State::Offline).await;
            bed.relay.stall(false);
            let locked = |g: &Got| matches!(g, Got::Locked(_));
            assert!(!phone.rest().await.iter().any(locked));
            let mut phone = bed.phone(&paired).await;
            assert!(matches!(phone.hear().await, Some(Got::Locked(_))));
        },
    );
}

/// 조율 스레드를 붙잡을 일을 줄에 세운다. 둘째는 그 차례가 되면 온다. 첫째로 보내면 놓는다.
fn stall(app: &App, seat: Seat) -> (std_mpsc::Sender<()>, oneshot::Receiver<()>) {
    let ((go, wait), (here, there)) = (std_mpsc::channel(), oneshot::channel());
    let app = app.handle.clone();
    tokio::spawn(async move {
        let hold = move |_: &mut AwayLine<'_>| {
            let _ = here.send(());
            let _ = wait.recv();
        };
        app.on_line(seat, hold).await;
    });
    (go, there)
}

/// 묶음이 소켓에 걸린 채로 폰이 떠났다. 걸린 것이 다음 폰에 가지 않게 소켓을 끊는다.
#[test]
fn a_phone_that_leaves_a_frame_stuck_in_the_socket_cuts_the_socket() {
    waiting(
        |bed| bed.relay.narrow(512),
        |bed, paired, app| async move {
            let _serving = bed.serve(&app, &paired);
            let mut phone = bed.ready(&paired).await;
            phone.json("now").await;
            bed.relay.stall(true);
            phone.say_json(&json!({ "type": "chat", "session": SESSION, "since": 0 }));
            for _ in 0..8 {
                phone.say_json(&other());
            }
            tokio::time::sleep(100 * MS).await;
            drop(phone);
            bed.passed(State::Offline).await;
            bed.again(|| bed.relay.stall(false)).await;
            bed.ready(&paired).await;
        },
    );
}

/// 앞의 폰이 떠난 것을 PC 가 듣기 전에 새 폰이 앉았다. 새 폰은 앞의 폰에 갈 것을 받거나 자리를 빼앗기지만, 다시 앉으면 처음부터 맺고
/// 앞의 것은 남아 있지 않다.
#[test]
fn a_seat_taken_before_the_desk_knew_starts_over() {
    for noise in [false, true] {
        waiting(
            |_| {},
            |bed, paired, app| async move {
                let _serving = bed.serve(&app, &paired);
                let mut phone = bed.ready(&paired).await;
                phone.json("now").await;
                bed.relay.delay_desk();
                if noise {
                    phone.say(0x7F, &[]);
                }
                drop(phone);
                let mut seat = sit(&bed.relay, bed.relay.room().unwrap()).await;
                app.runs(1, "ls");
                // 앞의 폰의 열쇠로 잠근 물음이 새 자리에 온다.
                let stray = seat.recv().await.unwrap();
                assert_eq!(stray[1], 0x10);
                if !noise {
                    drop(seat);
                    bed.relay.catch_up();
                } else {
                    bed.relay.catch_up();
                    // 앞의 폰이 한 잘못으로 비운 자리가 새 폰의 것이었다.
                    while seat.recv().await.is_some() {}
                }
                bed.state(State::Waiting).await;
                let mut phone = bed.ready(&paired).await;
                let ask = phone.ask().await;
                bed.draw(&mut phone, &ask).await;
                phone.approve(&bed.owner, &ask);
                assert_eq!(phone.next().await, result(&ask, true));
                assert_eq!(app.did().await, ["answer 1 YesOffline"]);
            },
        );
    }
}

/// 그린 물음이 있고, 저절로 시계를 읽는 것이 없다.
fn calm<F: Future<Output = ()>>(old: bool, f: impl FnOnce(Bed, App, Phone, Ask) -> F) {
    waiting(
        |bed| bed.times.tick = HOUR,
        |bed, mut paired, app| async move {
            if old {
                aged(&mut paired);
            }
            let _serving = bed.serve(&app, &paired);
            let mut phone = bed.ready(&paired).await;
            app.runs(1, "ls");
            let ask = phone.ask().await;
            bed.draw(&mut phone, &ask).await;
            tokio::time::sleep(50 * MS).await;
            f(bed, app, phone, ask).await;
        },
    );
}

/// 잠겼거나, 짝이 끝나 끊겼다.
async fn is_over(phone: &mut Phone, old: bool) -> bool {
    match phone.next().await {
        Some(Got::Locked(_)) => !old,
        got => got.is_none() && old,
    }
}

const ORDERS: [(&str, bool); 6] = [
    ("approve", false),
    ("deny", false),
    ("stop", false),
    ("approve", true),
    ("deny", true),
    ("stop", true),
];

/// 짝이 끝난 바로 뒤에 온 것은 듣지 않는다.
#[test]
fn an_answer_just_past_the_last_day_runs_nothing() {
    for (what, _) in ORDERS {
        calm(true, |bed, app, mut phone, ask| async move {
            pass(&bed, true);
            match what {
                "approve" => phone.approve(&bed.owner, &ask),
                "deny" => phone.deny(&ask),
                _ => phone.say_json(&json!({ "type": "stop", "session": SESSION })),
            }
            assert!(is_over(&mut phone, true).await, "{what}");
            assert_eq!(app.did().await, [""; 0], "{what}");
        });
    }
}

/// 중계가 마지막 답을 쥐고 있다가, 잠글 때나 짝이 끝날 때가 지난 뒤에 준다.
#[test]
fn an_answer_held_on_the_way_past_the_end_runs_nothing() {
    for (what, old) in ORDERS {
        calm(old, |bed, app, mut phone, ask| async move {
            bed.relay.hold(To::Desk);
            match what {
                "approve" => phone.approve(&bed.owner, &ask),
                "deny" => phone.deny(&ask),
                _ => phone.say_json(&json!({ "type": "stop", "session": SESSION })),
            }
            bed.until("중계에 없다", || bed.relay.held(To::Desk) > 0)
                .await;
            pass(&bed, old);
            let held = bed.relay.take(To::Desk);
            bed.relay.put(To::Desk, held);
            assert!(is_over(&mut phone, old).await, "{what} {old}");
            assert_eq!(app.did().await, [""; 0], "{what}");
        });
    }
}

/// 앞 연결의 허락을 쥐고 있다가, 폰이 새로 붙은 뒤에 준다.
#[test]
fn an_answer_from_the_seat_before_runs_nothing() {
    with_ask(|mut t| async move {
        t.bed.draw(&mut t.phone, &t.ask).await;
        t.bed.relay.hold(To::Desk);
        t.phone.approve(&t.bed.owner, &t.ask);
        t.bed
            .until("중계에 없다", || t.bed.relay.held(To::Desk) > 0)
            .await;
        let held = t.bed.relay.take(To::Desk);
        let phone = t.bed.ready(&t.paired).await;
        t.bed.relay.put(To::Desk, held);
        // 이 연결의 것이 아니므로 끊긴다.
        phone.rest().await;
        assert_eq!(t.app.did().await, [""; 0]);
    });
}

/// 맺을 때가 지나는 사이에 HELLO 나 마지막 인증이 와 있었다.
#[test]
fn a_handshake_that_ends_just_too_late_is_refused() {
    for turn in [2, 3] {
        waiting(
            |bed| (bed.times.handshake, bed.times.tick) = (200 * MS, HOUR),
            |bed, paired, app| async move {
                let _serving = bed.serve(&app, &paired);
                bed.state(State::Waiting).await;
                tokio::time::sleep(50 * MS).await;
                // 앉은 것, HELLO, 마지막 인증을 들을 때마다 시계를 한 번 읽는다.
                bed.clock.after(turn, || std::thread::sleep(300 * MS));
                let phone = Phone::resume(&bed.relay, &bed.owner, paired.room, &bed.desk).await;
                if let Some(mut phone) = phone {
                    assert_eq!(phone.next().await, None, "{turn}");
                }
                bed.ready(&paired).await;
            },
        );
    }
}

/// 답이 조율 스레드를 기다리는 동안 잠글 때나 짝이 끝날 때가 되었다.
#[test]
fn an_answer_that_waited_past_the_end_runs_nothing() {
    for (what, old) in ORDERS {
        calm(old, |bed, app, mut phone, ask| async move {
            let seat = app.handle.seat_new().await.unwrap();
            let (go, held) = stall(&app, seat);
            held.await.unwrap();
            match what {
                "approve" => phone.approve(&bed.owner, &ask),
                "deny" => phone.deny(&ask),
                _ => phone.say_json(&json!({ "type": "stop", "session": SESSION })),
            }
            tokio::time::sleep(50 * MS).await;
            pass(&bed, old);
            go.send(()).unwrap();
            assert!(is_over(&mut phone, old).await, "{what} {old}");
            assert_eq!(app.did().await, [""; 0], "{what}");
        });
    }
}

/// 받은 것은 잠그기 전에 들었지만, 확인을 마친 허락과 멈춤이 다시 조율 스레드를 기다리는 동안 때가 되었다.
#[test]
fn an_order_already_heard_still_runs_nothing_past_the_end() {
    for (what, old) in ORDERS.into_iter().filter(|(what, _)| *what != "deny") {
        calm(old, |bed, app, mut phone, ask| async move {
            let seat = app.handle.seat_new().await.unwrap();
            // 듣는 걸음이 시계를 세 번째로 읽는 곳은 조율 스레드다. 거기서 멈춰 두고 그 뒤에 설 일을 넣는다.
            let ((go, wait), (here, there)) = (std_mpsc::channel(), oneshot::channel());
            bed.clock.after(3, move || {
                let _ = here.send(());
                let _ = wait.recv();
            });
            match what {
                "approve" => phone.approve(&bed.owner, &ask),
                _ => phone.say_json(&json!({ "type": "stop", "session": SESSION })),
            }
            there.await.unwrap();
            let (release, held) = stall(&app, seat);
            tokio::time::sleep(50 * MS).await;
            go.send(()).unwrap();
            held.await.unwrap();
            tokio::time::sleep(50 * MS).await;
            pass(&bed, old);
            release.send(()).unwrap();
            assert!(is_over(&mut phone, old).await, "{what} {old}");
            assert_eq!(app.did().await, [""; 0], "{what}");
        });
    }
}

/// 새 물음을 알리는 신호가 조율 스레드를 기다리는 동안 잠글 때가 되었다.
#[test]
fn a_new_question_that_waited_past_the_lock_is_not_sent() {
    calm(false, |bed, app, mut phone, _| async move {
        let seat = app.handle.seat_new().await.unwrap();
        let (first, held) = stall(&app, seat);
        held.await.unwrap();
        app.runs(2, "pwd");
        // 물음이 줄에 선 뒤, 그것을 보러 오기 앞에 선다.
        let (second, held) = stall(&app, seat);
        tokio::time::sleep(50 * MS).await;
        first.send(()).unwrap();
        held.await.unwrap();
        tokio::time::sleep(50 * MS).await;
        bed.clock.pass(12 * HOUR);
        second.send(()).unwrap();
        assert!(matches!(phone.next().await, Some(Got::Locked(_))));
    });
}

/// `LOCKED` 를 중계가 쥐고 있어 폰은 모른다. 그래도 잠긴 것이다.
#[test]
fn a_lock_the_phone_did_not_hear_still_holds() {
    with_ask(|mut t| async move {
        t.bed.draw(&mut t.phone, &t.ask).await;
        t.bed.relay.hold(To::Phone);
        t.bed.clock.pass(12 * HOUR);
        t.bed
            .until("잠그지 않는다", || t.bed.relay.held(To::Phone) > 0)
            .await;
        t.phone.approve(&t.bed.owner, &t.ask);
        t.phone
            .say_json(&json!({ "type": "stop", "session": SESSION }));
        tokio::time::sleep(50 * MS).await;
        assert_eq!(t.bed.relay.take(To::Phone).len(), 1);
        assert_eq!(t.app.did().await, [""; 0]);
    });
}

/// 폰으로 가는 수는 0 이상이다(규격 11.1). Windows 에서 죽은 명령의 코드는 음수로 읽힌다.
#[test]
fn a_negative_exit_code_stays_on_the_desk() {
    with_ask(|mut t| async move {
        t.app.ran(1, Some(-1_073_741_819));
        t.app.ran(2, Some(3));
        t.phone
            .say_json(&json!({ "type": "chat", "session": SESSION, "since": 0 }));
        let got = t.phone.json("chat").await;
        let blocks = got["chat"]["blocks"].as_array().unwrap().iter();
        let tools: Vec<_> = blocks.filter(|b| b["kind"] == "tool").collect();
        assert_eq!(tools.len(), 2);
        assert!(tools.iter().all(|b| b["state"] == "failed"));
        assert_eq!((tools[0].get("code"), &tools[1]["code"]), (None, &json!(3)));
    });
}

/// 중계가 결과를 쥐고 소켓은 그대로다. 폰이 다시 답해도 일은 한 번만 돈다.
#[test]
fn a_result_held_on_the_way_does_not_run_twice() {
    with_ask(|mut t| async move {
        t.bed.draw(&mut t.phone, &t.ask).await;
        t.bed.relay.hold(To::Phone);
        t.phone.approve(&t.bed.owner, &t.ask);
        t.bed
            .until("결과가 없다", || t.bed.relay.held(To::Phone) > 0)
            .await;
        t.phone.approve(&t.bed.owner, &t.ask);
        t.phone.deny(&t.ask);
        tokio::time::sleep(50 * MS).await;
        assert_eq!(t.app.did().await, ["answer 1 YesOffline"]);
        let held = t.bed.relay.take(To::Phone);
        t.bed.relay.put(To::Phone, held);
        assert_eq!(t.phone.next().await, result(&t.ask, true));
    });
}

/// 중계가 닫으며 준 글. 방의 값일 수 있다.
const SAID: &str = "room 5d41402abc4b2a76";

/// 웹소켓의 의존성은 TRACE 로 키와 묶음을, DEBUG 로 닫는 글을 적는다. 모두 켜도 그 단계들은 오지 않는다.
struct Loud;

static HEARD: AtomicBool = AtomicBool::new(false);
static LEAKED: AtomicBool = AtomicBool::new(false);

impl log::Log for Loud {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, r: &log::Record<'_>) {
        let text = r.args().to_string();
        HEARD.fetch_or(text == "들린다", Ordering::Relaxed);
        let leaked = r.level() > log::Level::Info || text.contains(KEY) || text.contains(SAID);
        LEAKED.fetch_or(leaked, Ordering::Relaxed);
    }

    fn flush(&self) {}
}

#[test]
fn the_most_verbose_log_has_no_key_and_no_frame() {
    log::set_logger(&Loud).unwrap();
    log::set_max_level(log::LevelFilter::Trace);
    log::info!("들린다");
    with_ask(|t| async move {
        drop(t.phone);
        t.bed
            .again(|| t.bed.relay.close_desk_saying(1011, SAID))
            .await;
        t.bed.ready(&t.paired).await;
    });
    assert!(HEARD.load(Ordering::Relaxed), "기록이 켜지지 않았다");
    assert!(!LEAKED.load(Ordering::Relaxed));
}
