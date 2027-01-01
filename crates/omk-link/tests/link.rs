//! 진짜 조율 스레드와 가짜 폰을 가짜 중계로 잇고, 짝짓기부터 허락까지 돌린다. 중계가 무엇을 하든 확인 없이 도는 것이 없어야 한다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use omk_app_core::dialog::Button;
use omk_link::{Ended, Failed, Net, Paired, Pairing, RELAY_PATH, Serve, State, Step, Times, Told};
use omk_remote::{Hidden, Identity, Now, PairingQr};
use serde_json::{Value, json};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinHandle};

#[path = "link/app.rs"]
mod app;
#[path = "link/edge.rs"]
mod edge;
#[path = "link/pairing.rs"]
mod pairing;
#[path = "link/phone.rs"]
mod phone;
#[path = "link/relay.rs"]
mod relay;

use app::{App, SECRET, SESSION};
use phone::{Ask, Got, Owner, Phone, sit, site};
use relay::{Relay, To};

const MS: Duration = Duration::from_millis(1);
const HOUR: Duration = Duration::from_secs(60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const KEY: &str = "synthetic-api-key";
/// 단추가 열리는 때.
const ARM: Duration = Duration::from_millis(500);

/// 손으로 돌리는 시계.
#[derive(Clone, Default)]
struct Clock(Arc<Mutex<Duration>>, Arc<Mutex<Option<(usize, Then)>>>);

type Then = Box<dyn FnOnce() + Send>;

impl Clock {
    fn pass(&self, d: Duration) {
        *self.0.lock().unwrap() += d;
    }

    /// 여기서부터 `n` 번째로 읽은 바로 뒤에, 읽은 스레드에서 `f` 를 한다.
    fn after(&self, n: usize, f: impl FnOnce() + Send + 'static) {
        *self.1.lock().unwrap() = Some((n, Box::new(f)));
    }

    fn now(&self) -> Now {
        let d = *self.0.lock().unwrap();
        let then = {
            let mut next = self.1.lock().unwrap();
            if let Some((n, _)) = &mut *next {
                *n -= 1;
            }
            next.take_if(|(n, _)| *n == 0)
        };
        if let Some((_, f)) = then {
            f();
        }
        Now {
            steady: Instant::now() + d,
            wall: SystemTime::now() + d,
        }
    }
}

fn times() -> Times {
    Times {
        connect: 5000 * MS,
        handshake: 5000 * MS,
        rest: 100 * MS,
        tick: 10 * MS,
        signal: 5 * MS,
        retry: 2 * MS,
        retry_max: 20 * MS,
        ..Times::default()
    }
}

/// PC 하나, 폰 하나, 그 사이의 중계.
struct Bed {
    relay: Relay,
    clock: Clock,
    kept: Hidden<Vec<u8>>,
    desk: [u8; 65],
    owner: Owner,
    told: Arc<Mutex<Vec<Told>>>,
    times: Times,
    /// 열쇠를 물은 수.
    keys: Arc<AtomicU32>,
}

impl Bed {
    fn new() -> Bed {
        let (identity, kept) = Identity::generate().unwrap();
        Bed {
            relay: Relay::default(),
            clock: Clock::default(),
            kept,
            desk: identity.public(),
            owner: Owner::new(),
            told: Arc::default(),
            times: times(),
            keys: Arc::default(),
        }
    }

    fn identity(&self) -> Identity {
        Identity::from_pkcs8(self.kept.bytes()).unwrap()
    }

    fn net(&self) -> Net {
        let keys = Arc::clone(&self.keys);
        let headers = move || {
            keys.fetch_add(1, Ordering::Relaxed);
            Ok(vec![("Authorization".to_owned(), format!("Bearer {KEY}"))])
        };
        let connector = Arc::new(self.relay.clone());
        let mut net = Net::new("https://a.example/".into(), Box::new(headers), connector);
        let clock = self.clock.clone();
        net.clock = Arc::new(move || clock.now());
        net.times = self.times;
        net
    }

    /// QR 부터 저장까지.
    async fn pair(&mut self) -> Paired {
        let (desk, net) = (self.identity(), self.net());
        let pairing = Pairing::new(&desk, site()).unwrap();
        let qr = pairing.fragment().unwrap();
        let (digits, mut typed) = mpsc::channel(4);
        let (steps, mut step) = mpsc::unbounded_channel();
        let run = pairing.run(&net, &desk, &mut typed, move |s| {
            let _ = steps.send(s);
        });
        let phone = async {
            let mut phone = Phone::scan(&self.relay, &self.owner, qr.text())
                .await
                .unwrap();
            assert_eq!(step.recv().await, Some(Step::Digits));
            let shown = phone.session.digits().unwrap().to_owned();
            digits.send(shown).await.unwrap();
            let room = phone.enroll(&mut self.owner).await.unwrap();
            assert_eq!(step.recv().await, Some(Step::Enrolling));
            phone.say(0x32, &[]);
            // PC 가 저장하고 끊는다.
            assert_eq!(phone.hear().await, None);
            room
        };
        let (paired, room) = tokio::join!(run, phone);
        let paired = paired.unwrap();
        assert_eq!(paired.room, room);
        paired
    }

    fn serve(&self, app: &App, paired: &Paired) -> Serving {
        let told = Arc::clone(&self.told);
        let serve = Serve {
            net: self.net(),
            desk: self.identity(),
            paired: paired.clone(),
            app: app.handle.clone(),
            tell: Arc::new(move |t| told.lock().unwrap().push(t)),
        };
        Serving(tokio::spawn(serve.run()))
    }

    async fn phone(&self, paired: &Paired) -> Phone {
        let phone = Phone::resume(&self.relay, &self.owner, paired.room, &self.desk).await;
        phone.expect("맺지 못했다")
    }

    /// 맺고 `READY` 까지 받은 폰.
    async fn ready(&self, paired: &Paired) -> Phone {
        let mut phone = self.phone(paired).await;
        assert_eq!(phone.next().await, Some(Got::Ready));
        phone
    }

    /// 폰이 떠나고 PC 가 그것을 들었다. 그 전에 앉으면 떠난 폰에 보낸 것이 새 폰에 간다.
    async fn left(&self, phone: Phone) {
        drop(phone);
        self.state(State::Waiting).await;
    }

    async fn state(&self, state: State) {
        self.until("그 상태가 되지 않는다", || {
            let told = self.told.lock().unwrap();
            let last = told.iter().rev().find(|t| matches!(t, Told::State(_)));
            last == Some(&Told::State(state))
        })
        .await;
    }

    /// 그 상태를 지났다. 바로 바뀌는 것도 놓치지 않는다.
    async fn passed(&self, state: State) {
        self.until("그 상태를 지나지 않는다", || {
            self.told.lock().unwrap().contains(&Told::State(state))
        })
        .await;
    }

    async fn until(&self, what: &str, mut ok: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !ok() {
            assert!(Instant::now() < end, "{what}");
            tokio::time::sleep(2 * MS).await;
        }
    }

    /// `f` 뒤에 PC 가 새로 붙어 방에 앉을 때까지.
    async fn again<T>(&self, f: impl FnOnce() -> T) -> T {
        let before = self.relay.joined();
        let got = f();
        self.until("다시 붙지 않는다", || self.relay.joined() > before)
            .await;
        got
    }

    fn used(&self) -> Option<SystemTime> {
        let told = self.told.lock().unwrap();
        told.iter().rev().find_map(|t| match t {
            Told::Used(at) => Some(*at),
            Told::State(_) => None,
        })
    }

    /// 그리고, 단추가 열릴 때까지 기다린다.
    async fn draw(&self, phone: &mut Phone, a: &Ask) {
        phone.drawn(a);
        // PC 가 그린 때를 적은 뒤에 시계를 돌린다.
        phone.say_json(&json!({ "type": "chat", "session": "other", "since": 0 }));
        phone.json("chat").await;
        self.clock.pass(ARM);
    }
}

/// 버리면 그만둔다.
struct Serving(JoinHandle<Ended>);

impl Serving {
    async fn ended(&mut self) -> Ended {
        let got = tokio::time::timeout(Duration::from_secs(10), &mut self.0).await;
        got.expect("끝나지 않는다").unwrap()
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn rt() -> Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

/// 짝지은 폰이 맺고, 명령 하나를 묻고 있다.
struct Asked {
    bed: Bed,
    app: App,
    paired: Paired,
    /// 기다리는 일을 그만두게 한다.
    stop: AbortHandle,
    phone: Phone,
    ask: Ask,
}

impl Asked {
    /// 뒤의 것을 버리면 PC 가 그만둔다.
    async fn new(app: App) -> (Asked, Serving) {
        let mut bed = Bed::new();
        let paired = bed.pair().await;
        let serving = bed.serve(&app, &paired);
        let mut phone = bed.ready(&paired).await;
        app.runs(1, "ls");
        let ask = phone.ask().await;
        let stop = serving.0.abort_handle();
        let asked = Asked {
            bed,
            app,
            paired,
            stop,
            phone,
            ask,
        };
        (asked, serving)
    }
}

/// `f` 를 돌린다. 앱은 런타임 밖에서 만든다.
fn with_ask<F: Future<Output = ()>>(f: impl FnOnce(Asked) -> F) {
    let rt = rt();
    let app = App::open(&rt);
    rt.block_on(async {
        // `f` 가 만드는 일은 제가 쓰는 칸만 가져간다 — 여기서 쥐고 있어야 PC 가 살아 있다.
        let (asked, _serving) = Asked::new(app).await;
        f(asked).await;
    });
}

fn result(a: &Ask, taken: bool) -> Option<Got> {
    Some(Got::Result {
        id: a.id,
        n: a.n,
        taken,
    })
}

#[test]
fn from_the_qr_to_a_command_that_runs() {
    with_ask(|t| async move {
        let Asked {
            bed,
            app,
            paired,
            mut phone,
            ask,
            ..
        } = t;
        assert_eq!((ask.id, &*ask.session), (1, SESSION));
        let shown = ask.shown();
        assert_eq!((&shown["v"], &shown["id"]), (&json!(1), &json!(1)));
        assert_eq!(shown["command"]["text"], "ls");
        assert_eq!(shown["detail"], Value::Null);
        assert_eq!(app.did().await, [""; 0]);

        bed.draw(&mut phone, &ask).await;
        phone.approve(&bed.owner, &ask);
        assert_eq!(phone.next().await, result(&ask, true));
        // 네트워크 없이 이번 한 번.
        assert_eq!(app.did().await, ["answer 1 YesOffline"]);
        bed.state(State::Linked).await;

        app.runs(2, "rm x");
        let ask = phone.ask().await;
        bed.draw(&mut phone, &ask).await;
        phone.deny(&ask);
        assert_eq!(phone.next().await, result(&ask, true));
        assert_eq!(app.did().await, ["answer 1 YesOffline", "answer 2 No"]);

        // 방의 값은 주소에 없고, 키는 머리글에만 있다.
        let asked = bed.relay.asked();
        assert_eq!(asked.len(), 2);
        for (uri, key) in asked {
            assert!(uri.ends_with(RELAY_PATH), "{uri}");
            assert_eq!(key, format!("Bearer {KEY}"));
        }
        assert_eq!(bed.relay.room(), Some(paired.room));
        drop(phone);
        bed.state(State::Waiting).await;
        assert!(bed.used().unwrap() > paired.used);
    });
}

#[test]
fn an_answer_before_it_could_be_read_runs_nothing() {
    with_ask(|mut t| async move {
        // 그리지 않았다.
        t.phone.approve(&t.bed.owner, &t.ask);
        assert_eq!(t.phone.next().await, result(&t.ask, false));
        // 그렸지만 0.5초가 지나지 않았다.
        let again = t.phone.ask().await;
        assert_ne!(again.n, t.ask.n);
        t.phone.drawn(&again);
        t.phone.approve(&t.bed.owner, &again);
        assert_eq!(t.phone.next().await, result(&again, false));
        // 다시 낸 것은 다시 그린 때부터 센다.
        t.bed.clock.pass(ARM);
        let third = t.phone.ask().await;
        t.phone.drawn(&third);
        t.phone.deny(&third);
        assert_eq!(t.phone.next().await, result(&third, false));
        assert_eq!(t.app.did().await, [""; 0]);
        let last = t.phone.ask().await;
        t.bed.draw(&mut t.phone, &last).await;
        t.phone.approve(&t.bed.owner, &last);
        assert_eq!(t.phone.next().await, result(&last, true));
        assert_eq!(t.app.did().await, ["answer 1 YesOffline"]);
    });
}

/// 물음이 사라지면 폰이 기다리지 않게 바로 알린다.
#[test]
fn a_question_that_went_away_is_closed_on_the_phone() {
    with_ask(|mut t| async move {
        assert_eq!(t.phone.json("now").await["asks"], json!([1]));
        t.app.withdraw(1);
        loop {
            if t.phone.json("now").await["asks"] == json!([]) {
                break;
            }
        }
        // 창을 닫기 전에 누른 것.
        t.bed.draw(&mut t.phone, &t.ask).await;
        t.phone.approve(&t.bed.owner, &t.ask);
        assert_eq!(t.phone.next().await, result(&t.ask, false));
        assert_eq!(t.app.did().await, [""; 0]);
    });
}

/// 가릴 것을 모르는 물음은 번호도 내지 않는다. 몇 개인지만 안다.
#[test]
fn what_could_not_be_hidden_is_only_counted() {
    with_ask(|mut t| async move {
        t.app.forgets_what_to_hide();
        t.app.runs(2, "rm x");
        let now = loop {
            let now = match t.phone.hear().await.unwrap() {
                Got::Json(v) if v["type"] == "now" => v,
                Got::Json(_) | Got::Result { taken: false, .. } => continue,
                got => panic!("{got:?}"),
            };
            if now["untold"] == 2 {
                break now;
            }
        };
        assert_eq!(now["deskOnly"], json!([]));
    });
}

/// 잠글 때가 지난 뒤의 신호는 가지 않는다.
#[test]
fn a_signal_after_the_lock_is_due_only_locks() {
    waiting(
        |bed| bed.times.tick = HOUR,
        |bed, paired, app| async move {
            let _serving = bed.serve(&app, &paired);
            let mut phone = bed.ready(&paired).await;
            phone.json("now").await;
            bed.clock.pass(12 * HOUR);
            app.writes("보겠습니다");
            assert!(matches!(phone.hear().await, Some(Got::Locked(_))));
        },
    );
}

#[test]
fn a_signature_of_another_key_runs_nothing() {
    with_ask(|mut t| async move {
        t.bed.draw(&mut t.phone, &t.ask).await;
        t.phone.approve(&Owner::new(), &t.ask);
        assert_eq!(t.phone.next().await, result(&t.ask, false));
        // 다른 물음에 한 서명을 옮긴다.
        let ask = t.phone.ask().await;
        t.bed.draw(&mut t.phone, &ask).await;
        t.app.runs(2, "rm x");
        let other = t.phone.ask().await;
        t.bed.draw(&mut t.phone, &other).await;
        let moved = t.phone.approval(&t.bed.owner, &ask);
        let moved = [&other.id.to_be_bytes()[..], &other.n, &moved[40..]].concat();
        t.phone.say(0x03, &[&moved]);
        assert_eq!(t.phone.next().await, result(&other, false));
        assert_eq!(t.app.did().await, [""; 0]);
    });
}

/// 책상에서만 답하는 것에는 폰에 단추가 가지 않는다 — 번호만 가고, 무엇을 하려는 물음인지는 가지 않는다.
#[test]
fn what_only_the_desk_may_allow_has_no_button() {
    with_ask(|mut t| async move {
        t.app.moves(2);
        t.app.runs(3, &format!("curl -H {SECRET}"));
        let now = loop {
            let now = t.phone.json("now").await;
            if now["deskOnly"].as_array().unwrap().len() == 2 {
                break now;
            }
        };
        assert_eq!(now["session"], SESSION);
        for (ask, id) in now["deskOnly"].as_array().unwrap().iter().zip([2, 3]) {
            assert_eq!(ask, &json!({ "id": id, "title": "PC에서 답하세요" }));
        }
        assert!(!now.to_string().contains(SECRET));
        // 그 번호로 만들어 낸 답.
        for id in [2, 3] {
            let made = Ask {
                id,
                n: [id as u8; 32],
                session: SESSION.into(),
                bytes: t.ask.bytes.clone(),
            };
            t.phone.drawn(&made);
            t.bed.clock.pass(ARM);
            t.phone.approve(&t.bed.owner, &made);
            assert_eq!(t.phone.next().await, result(&made, false));
            t.phone.deny(&made);
        }
        assert_eq!(t.app.did().await, [""; 0]);
        // PC 에서는 답할 수 있다.
        assert!(t.app.press(Button::Deny).await);
    });
}

#[test]
fn cutting_the_line_runs_nothing_and_the_next_link_starts_over() {
    with_ask(|mut t| async move {
        t.bed.draw(&mut t.phone, &t.ask).await;
        t.bed.relay.hold(To::Desk);
        t.phone.approve(&t.bed.owner, &t.ask);
        let kept = t.bed.relay.take(To::Desk);
        t.bed.again(|| t.bed.relay.cut_desk()).await;
        assert_eq!(t.phone.rest().await, []);

        let mut phone = t.bed.ready(&t.paired).await;
        let ask = phone.ask().await;
        assert_eq!(ask.id, t.ask.id);
        assert_ne!(ask.n, t.ask.n);
        // 앞 연결의 허락을 새 연결에 넣는다.
        t.bed.relay.put(To::Desk, kept);
        let rest = phone.rest().await;
        assert!(rest.iter().all(|g| matches!(g, Got::Json(_))), "{rest:?}");
        assert_eq!(t.app.did().await, [""; 0]);

        // 물음은 줄에 그대로 있다.
        let mut phone = t.bed.ready(&t.paired).await;
        let ask = phone.ask().await;
        t.bed.draw(&mut phone, &ask).await;
        phone.approve(&t.bed.owner, &ask);
        assert_eq!(phone.next().await, result(&ask, true));
        assert_eq!(t.app.did().await, ["answer 1 YesOffline"]);
    });
}

#[test]
fn a_late_answer_counts_only_while_the_question_stands() {
    with_ask(|mut t| async move {
        t.bed.draw(&mut t.phone, &t.ask).await;
        t.bed.relay.hold(To::Desk);
        t.phone.approve(&t.bed.owner, &t.ask);
        t.bed.clock.pass(HOUR);
        assert_eq!(t.app.did().await, [""; 0]);
        let late = t.bed.relay.take(To::Desk);
        t.bed.relay.put(To::Desk, late);
        assert_eq!(t.phone.next().await, result(&t.ask, true));
        assert_eq!(t.app.did().await, ["answer 1 YesOffline"]);

        // 늦는 사이에 책상이 먼저 거절했다.
        t.app.runs(2, "rm x");
        let ask = t.phone.ask().await;
        t.bed.draw(&mut t.phone, &ask).await;
        t.bed.relay.hold(To::Desk);
        t.phone.approve(&t.bed.owner, &ask);
        assert!(t.app.press(Button::Deny).await);
        let late = t.bed.relay.take(To::Desk);
        t.bed.relay.put(To::Desk, late);
        assert_eq!(t.phone.next().await, result(&ask, false));

        // 늦는 사이에 물을 까닭이 사라졌다.
        t.app.runs(3, "rm y");
        let ask = t.phone.ask().await;
        t.bed.draw(&mut t.phone, &ask).await;
        t.bed.relay.hold(To::Desk);
        t.phone.approve(&t.bed.owner, &ask);
        t.app.withdraw(3);
        t.app.did().await;
        let late = t.bed.relay.take(To::Desk);
        t.bed.relay.put(To::Desk, late);
        assert_eq!(t.phone.next().await, result(&ask, false));
        assert_eq!(t.app.did().await, ["answer 1 YesOffline", "answer 2 No"]);
    });
}

/// 중계가 허락의 묶음을 `change` 대로 바꿔 넘긴다. 돌려주는 것은 엔진이 한 일이고, 연결은 끝난다.
fn relayed(ran: &[&str], change: impl FnOnce(Vec<Vec<u8>>, Vec<u8>) -> Vec<Vec<u8>>) {
    with_ask(|mut t| async move {
        t.bed.draw(&mut t.phone, &t.ask).await;
        // PC 가 폰에 보내는 것도 하나 잡아 둔다.
        t.bed.relay.hold(To::Phone);
        t.app.writes("보겠습니다");
        t.bed
            .until("신호가 없다", || t.bed.relay.held(To::Phone) > 0)
            .await;
        let own = t.bed.relay.take(To::Phone);
        t.bed.relay.hold(To::Desk);
        t.phone.say_json(&json!({ "type": "later" }));
        t.phone.approve(&t.bed.owner, &t.ask);
        let frames = t.bed.relay.take(To::Desk);
        assert_eq!(frames.len(), 2);
        t.bed.relay.put(To::Desk, change(frames, own[0].clone()));
        t.bed
            .until("끊지 않는다", || !t.bed.relay.has_phone())
            .await;
        assert_eq!(t.app.did().await, ran);
        // 물음이 남았으면 다음 연결에서 처음부터 다시 묻는다.
        let mut phone = t.bed.ready(&t.paired).await;
        if ran.is_empty() {
            assert_ne!(phone.ask().await.n, t.ask.n);
        }
        assert_eq!(t.app.did().await, ran);
    });
}

#[test]
fn swapped_frames_run_nothing() {
    relayed(&[], |mut f, _| {
        f.swap(0, 1);
        f
    });
}

#[test]
fn a_lost_frame_in_the_middle_runs_nothing() {
    relayed(&[], |mut f, _| {
        f.remove(0);
        f
    });
}

#[test]
fn a_changed_byte_runs_nothing() {
    relayed(&[], |mut f, _| {
        *f[1].last_mut().unwrap() ^= 1;
        f
    });
}

#[test]
fn what_the_desk_said_is_not_heard_back() {
    relayed(&[], |mut f, own| {
        f.insert(1, own);
        f
    });
}

#[test]
fn a_repeated_answer_runs_once() {
    relayed(&["answer 1 YesOffline"], |mut f, _| {
        f.push(f[1].clone());
        f
    });
}

/// 마지막 것이 사라진 것은 드러나지 않는다. 결과가 오지 않은 것으로만 안다.
#[test]
fn a_lost_last_frame_shows_only_as_silence() {
    with_ask(|mut t| async move {
        t.bed.draw(&mut t.phone, &t.ask).await;
        t.bed.relay.hold(To::Desk);
        t.phone.approve(&t.bed.owner, &t.ask);
        drop(t.bed.relay.take(To::Desk));
        assert_eq!(t.app.did().await, [""; 0]);
        t.bed.left(t.phone).await;

        // 이번에는 결과가 사라진다. 일은 한 번 돌았다.
        let mut phone = t.bed.ready(&t.paired).await;
        let ask = phone.ask().await;
        t.bed.draw(&mut phone, &ask).await;
        t.bed.relay.hold(To::Phone);
        phone.approve(&t.bed.owner, &ask);
        t.bed
            .until("결과가 없다", || t.bed.relay.held(To::Phone) > 0)
            .await;
        drop(t.bed.relay.take(To::Phone));
        t.bed.left(phone).await;
        assert_eq!(t.app.did().await, ["answer 1 YesOffline"]);
        // 다시 이으면 남은 물음이 없다.
        let mut phone = t.bed.ready(&t.paired).await;
        let now = phone.json("now").await;
        assert_eq!(now["deskOnly"], json!([]));
        assert_eq!(t.app.did().await, ["answer 1 YesOffline"]);
    });
}

/// 방의 값을 아는 다른 기기가 자리에 앉는다.
#[test]
fn a_stranger_in_the_seat_learns_nothing() {
    with_ask(|t| async move {
        drop(t.phone);
        t.bed.state(State::Waiting).await;
        let sealed = t.bed.relay.count(0x10);
        let (relay, room) = (&t.bed.relay, t.paired.room);
        let mut other = Phone::resume(relay, &Owner::new(), room, &t.bed.desk)
            .await
            .unwrap();
        assert!(phone::frame(&mut other.seat).await.is_none());
        // 묶음이 아닌 것, 차례가 아닌 것.
        for junk in [
            vec![1, 1, 0, 0, 0, 0],
            vec![1, 4, 0, 0, 0, 0],
            vec![1, 16, 0, 0, 0, 1, 7],
        ] {
            let mut seat = sit(relay, room).await;
            seat.send(junk);
            assert!(phone::frame(&mut seat).await.is_none());
        }
        assert_eq!(relay.count(0x10), sealed, "맺지 못한 폰에 묶음이 갔다");
        assert_eq!(relay.count(0x82), 4);
        assert_eq!(t.app.did().await, [""; 0]);
        t.bed.ready(&t.paired).await;
    });
}

#[test]
fn a_new_phone_in_the_seat_ends_the_old_one() {
    with_ask(|mut t| async move {
        t.bed.draw(&mut t.phone, &t.ask).await;
        let old = t.phone.approval(&t.bed.owner, &t.ask);
        let mut new = t.bed.ready(&t.paired).await;
        t.phone.say(0x03, &[&old]);
        assert_eq!(t.phone.next().await, None);

        // 앞 연결에서 한 서명을 새 연결로 보낸다.
        let ask = new.ask().await;
        assert_ne!(ask.n, t.ask.n);
        new.say(0x03, &[&old]);
        assert_eq!(new.next().await, result(&t.ask, false));
        t.bed.draw(&mut new, &ask).await;
        let moved = [&old[..8], &ask.n, &old[40..]].concat();
        new.say(0x03, &[&moved]);
        assert_eq!(new.next().await, result(&ask, false));
        assert_eq!(t.app.did().await, [""; 0]);

        let ask = new.ask().await;
        t.bed.draw(&mut new, &ask).await;
        new.approve(&t.bed.owner, &ask);
        assert_eq!(new.next().await, result(&ask, true));
        assert_eq!(t.app.did().await, ["answer 1 YesOffline"]);
    });
}

#[test]
fn a_locked_phone_sees_and_does_nothing_until_it_is_unlocked() {
    with_ask(|mut t| async move {
        t.bed.draw(&mut t.phone, &t.ask).await;
        t.bed.clock.pass(12 * HOUR);
        let Some(Got::Locked(n)) = t.phone.next().await else {
            panic!("잠기지 않았다");
        };
        t.bed.state(State::Locked).await;
        let sealed = t.bed.relay.count(0x10);
        t.app.runs(2, "rm x");
        t.app.writes("보겠습니다");
        t.phone.approve(&t.bed.owner, &t.ask);
        t.phone.deny(&t.ask);
        t.phone
            .say_json(&json!({ "type": "chat", "session": SESSION, "since": 0 }));
        t.phone
            .say_json(&json!({ "type": "stop", "session": SESSION }));
        // 다른 열쇠로는 풀리지 않는다. 새 것을 준다.
        t.phone.unlock(&Owner::new(), &n);
        let Some(Got::Locked(next)) = t.phone.hear().await else {
            panic!("풀렸다");
        };
        assert_ne!(next, n);
        assert_eq!(
            t.bed.relay.count(0x10),
            sealed + 1,
            "잠긴 동안 다른 것이 갔다"
        );
        assert_eq!(t.app.did().await, [""; 0]);

        t.phone.unlock(&t.bed.owner, &next);
        assert_eq!(t.phone.hear().await, Some(Got::Ready));
        let (one, two) = (t.phone.ask().await, t.phone.ask().await);
        assert_eq!((one.id, two.id), (1, 2));
        assert_ne!(one.n, t.ask.n);
        t.bed.draw(&mut t.phone, &two).await;
        t.phone.approve(&t.bed.owner, &two);
        assert_eq!(t.phone.next().await, result(&two, true));
        assert_eq!(t.app.did().await, ["answer 2 YesOffline"]);

        // 잠긴 채로 다시 잇는다.
        t.bed.left(t.phone).await;
        t.bed.clock.pass(12 * HOUR);
        let mut phone = t.bed.phone(&t.paired).await;
        assert!(matches!(phone.hear().await, Some(Got::Locked(_))));
    });
}

/// 연결이 바뀌어도 마지막으로 쓴 때부터 센다.
#[test]
fn the_time_of_last_use_outlives_the_link() {
    with_ask(|mut t| async move {
        t.bed.clock.pass(11 * HOUR);
        t.bed.draw(&mut t.phone, &t.ask).await;
        t.phone.approve(&t.bed.owner, &t.ask);
        assert_eq!(t.phone.next().await, result(&t.ask, true));
        // 서버와 끊겼다가 다시 붙는다.
        t.bed.again(|| t.bed.relay.cut_desk()).await;
        t.bed.clock.pass(2 * HOUR);
        let mut phone = t.bed.ready(&t.paired).await;
        // 보기만 한 것도, 없는 대화를 멈춘 것도 쓴 것이 아니다.
        phone.say_json(&json!({ "type": "stop", "session": "s-2" }));
        phone.say_json(&json!({ "type": "chat", "session": SESSION, "since": 0 }));
        phone.json("chat").await;
        drop(phone);
        t.bed.state(State::Waiting).await;
        t.bed.clock.pass(10 * HOUR);
        let mut phone = t.bed.phone(&t.paired).await;
        assert!(matches!(phone.hear().await, Some(Got::Locked(_))));
    });
}

/// 풀면 "지금"을 다시 알린다 — 폰은 잠길 때 화면을 비운다.
#[test]
fn an_unlocked_phone_is_told_where_things_stand() {
    waiting(
        |_| {},
        |bed, paired, app| async move {
            let _serving = bed.serve(&app, &paired);
            let mut phone = bed.ready(&paired).await;
            let before = phone.json("now").await;
            bed.clock.pass(12 * HOUR);
            let Some(Got::Locked(n)) = phone.next().await else {
                panic!("잠기지 않았다");
            };
            phone.unlock(&bed.owner, &n);
            assert_eq!(phone.hear().await, Some(Got::Ready));
            assert_eq!(phone.json("now").await, before);
        },
    );
}

/// 대화를 읽어 오는 사이에 잠글 때가 되었다.
#[test]
fn a_talk_read_too_late_is_not_sent() {
    waiting(
        |bed| bed.times.tick = HOUR,
        |bed, paired, app| async move {
            let _serving = bed.serve(&app, &paired);
            let mut phone = bed.ready(&paired).await;
            phone.json("now").await;
            // 받은 때, 듣는 걸음. 그다음이 대화를 읽은 뒤다.
            let clock = bed.clock.clone();
            bed.clock.after(2, move || clock.pass(12 * HOUR));
            phone.say_json(&json!({ "type": "chat", "session": SESSION, "since": 0 }));
            assert!(matches!(phone.hear().await, Some(Got::Locked(_))));
        },
    );
}

#[test]
fn the_phone_reads_the_talk_through_the_seam() {
    with_ask(|mut t| async move {
        let chat = |session: &str| json!({ "type": "chat", "session": session, "since": 0 });
        t.phone.say_json(&chat(SESSION));
        let got = t.phone.json("chat").await;
        assert_eq!(got["session"], SESSION);
        assert_eq!(got["chat"]["title"], "c");
        assert!(got.to_string().contains("고쳐 줘"));
        assert!(!got.to_string().contains("/c"), "폴더의 경로가 갔다");
        t.phone.say_json(&chat("s-2"));
        // 이 PC 에 열린 것이 아니면 폰이 댄 이름을 돌려주지 않는다.
        let none = json!({ "type": "chat", "session": "", "chat": null });
        assert_eq!(t.phone.json("chat").await, none);

        // 모르는 종류는 버린다. 질문을 보내는 길은 아직 없다.
        t.phone
            .say_json(&json!({ "type": "send", "session": SESSION, "text": "해 줘" }));
        t.phone
            .say_json(&json!({ "type": "stop", "session": "s-2" }));
        t.phone
            .say_json(&json!({ "type": "stop", "session": SESSION }));
        t.phone.say_json(&chat(SESSION));
        let got = t.phone.json("chat").await;
        assert!(!got.to_string().contains("해 줘"));
        assert_eq!(got["chat"]["state"], "stopping");
        // 멈추면 묻던 것도 거절된다.
        assert_eq!(t.app.did().await, ["stop", "answer 1 No"]);

        t.bed.left(t.phone).await;
        // 아는 종류인데 칸이 다르거나, 세션의 이름이 없다.
        for bad in [chat(""), json!({ "type": "chat" }), json!([])] {
            let mut phone = t.bed.ready(&t.paired).await;
            phone.say_json(&bad);
            phone.rest().await;
        }
        assert_eq!(t.app.did().await, ["stop", "answer 1 No"]);
    });
}

/// 모르는 갈래, 짝지을 때만 오는 것, 잠기지 않았는데 온 풀기.
#[test]
fn what_does_not_belong_ends_the_link() {
    with_ask(|t| async move {
        t.bed.left(t.phone).await;
        for kind in [0x07, 0x20, 0x32] {
            let mut phone = t.bed.ready(&t.paired).await;
            phone.say(kind, &[]);
            phone.rest().await;
        }
        let mut phone = t.bed.ready(&t.paired).await;
        phone.unlock(&t.bed.owner, &[1; 32]);
        phone.rest().await;
        assert_eq!(t.app.did().await, [""; 0]);
    });
}

#[test]
fn giving_up_leaves_nothing_behind() {
    with_ask(|mut t| async move {
        t.bed.draw(&mut t.phone, &t.ask).await;
        t.phone.approve(&Owner::new(), &t.ask);
        assert_eq!(t.phone.next().await, result(&t.ask, false));
        t.stop.abort();
        t.bed
            .until("중계에 남아 있다", || t.bed.relay.room().is_none())
            .await;
        assert!(!t.bed.relay.has_phone());
    });
}

/// 짝만 지은 PC 를 `edit` 대로 고쳐 기다리게 한다.
fn waiting<F: Future<Output = ()>>(
    edit: impl FnOnce(&mut Bed),
    f: impl FnOnce(Bed, Paired, App) -> F,
) {
    let rt = rt();
    let app = App::open(&rt);
    rt.block_on(async {
        let mut bed = Bed::new();
        let paired = bed.pair().await;
        edit(&mut bed);
        f(bed, paired, app).await;
    });
}

#[test]
fn it_comes_back_by_itself_only_when_that_can_help() {
    waiting(
        |_| {},
        |bed, paired, app| async move {
            for (code, ended) in [
                (4409, Ended::Replaced),
                (1008, Ended::Refused),
                (4403, Ended::Refused),
            ] {
                let mut serving = bed.again(|| bed.serve(&app, &paired)).await;
                bed.ready(&paired).await;
                // 이런 것에는 다시 붙는다.
                for again in [1001, 4400, 4404, 4408, 4413, 4429] {
                    bed.again(|| bed.relay.close_desk(again)).await;
                    bed.ready(&paired).await;
                }
                bed.relay.close_desk(code);
                assert_eq!(serving.ended().await, ended);
            }
            for no in [401, 403] {
                bed.relay.refuse(Some(no));
                let mut serving = bed.serve(&app, &paired);
                assert_eq!(serving.ended().await, Ended::Refused);
            }
            // 중계가 꺼져 있거나, 바쁘거나, 내려가는 중이다.
            for no in [404, 429, 503] {
                bed.relay.refuse(Some(no));
                let _serving = bed.serve(&app, &paired);
                bed.state(State::Offline).await;
                bed.relay.refuse(None);
                bed.ready(&paired).await;
            }
        },
    );
}

/// 이어서 실패하면 점점 오래 쉬고, 오래 붙어 있었으면 처음부터 센다.
#[test]
fn a_link_that_lasted_comes_back_soon() {
    waiting(
        |bed| (bed.times.retry, bed.times.retry_max) = (20 * MS, 800 * MS),
        |bed, paired, app| async move {
            let _serving = bed.again(|| bed.serve(&app, &paired)).await;
            let mut took = Duration::ZERO;
            for _ in 0..6 {
                let start = Instant::now();
                bed.again(|| bed.relay.cut_desk()).await;
                took = start.elapsed();
            }
            assert!(took >= 300 * MS, "{took:?}");
            tokio::time::sleep(900 * MS).await;
            let start = Instant::now();
            bed.again(|| bed.relay.cut_desk()).await;
            assert!(start.elapsed() < 300 * MS, "{:?}", start.elapsed());
        },
    );
}

/// 앞의 폰에 보내려던 것이 남아 있으면 새 폰은 맺지 못한다.
#[test]
fn what_the_old_phone_had_coming_does_not_reach_the_new_one() {
    waiting(
        |bed| bed.times.window = 1000 * MS,
        |bed, paired, app| async move {
            let most = bed.relay.sent() + 50;
            let _serving = bed.serve(&app, &paired);
            let mut old = bed.ready(&paired).await;
            for _ in 0..90 {
                old.say_json(&json!({ "type": "chat", "session": "s-2", "since": 0 }));
            }
            // 상한에 걸려 나머지는 PC 에 쌓여 있다.
            bed.until("보내지 않는다", || bed.relay.sent() >= most)
                .await;
            assert_eq!(bed.relay.sent(), most);
            bed.ready(&paired).await;
        },
    );
}

/// 이 연결에서 보낸 묶음이 `most` 개가 될 때까지 묻는다.
async fn fill(bed: &Bed, phone: &mut Phone, most: usize) {
    while bed.relay.sent() < most {
        phone.say_json(&json!({ "type": "chat", "session": "s-2", "since": 0 }));
        phone.json("chat").await;
    }
    assert_eq!(bed.relay.sent(), most);
}

/// `READY` 나 `LOCKED` 가 상한에 밀려 아직 나가지 않았다. 그사이에 온 것은 듣지 않고 끊는다(규격 3.6절).
fn early(locked: bool) {
    waiting(
        |bed| bed.times.window = 2000 * MS,
        |bed, paired, app| async move {
            let start = bed.relay.sent();
            let _serving = bed.serve(&app, &paired);
            let mut old = bed.ready(&paired).await;
            old.json("now").await;
            // 다음 폰과 맺는 묶음 둘까지가 상한이다.
            fill(&bed, &mut old, start + 48).await;
            drop(old);
            bed.state(State::Waiting).await;
            if locked {
                bed.clock.pass(12 * HOUR);
            }
            let mut phone = bed.phone(&paired).await;
            let state = if locked { State::Locked } else { State::Linked };
            bed.state(state).await;
            assert_eq!(bed.relay.sent(), start + 50, "첫 메시지가 벌써 나갔다");
            phone.say_json(&json!({ "type": "stop", "session": SESSION }));
            assert_eq!(phone.rest().await, [], "끊을 폰에 보냈다");
            assert_eq!(app.did().await, [""; 0]);
            // 제대로 하는 폰은 맺는다.
            let mut phone = bed.phone(&paired).await;
            let first = phone.hear().await;
            assert_eq!(matches!(first, Some(Got::Locked(_))), locked);
            assert_eq!(first == Some(Got::Ready), !locked);
        },
    );
}

#[test]
fn a_phone_that_speaks_before_ready_is_let_go() {
    early(false);
}

#[test]
fn a_phone_that_speaks_before_locked_is_let_go() {
    early(true);
}

/// 밀리지 않았어도, 맺는 묶음에 바로 이어 보낸 것은 `READY` 보다 먼저 온 것이다.
#[test]
fn what_follows_the_handshake_at_once_is_early() {
    // 한 스레드라 폰이 이어 보낸 둘이 함께 닿는다.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let app = App::open(&rt);
    rt.block_on(async {
        let mut bed = Bed::new();
        let paired = bed.pair().await;
        let _serving = bed.serve(&app, &paired);
        let mut phone = bed.phone(&paired).await;
        phone.say_json(&json!({ "type": "stop", "session": SESSION }));
        assert_eq!(phone.rest().await, []);
        assert_eq!(app.did().await, [""; 0]);
        bed.ready(&paired).await;
    });
}

/// `READY` 만 나가면 된다. 뒤따르는 것이 밀려 있어도 폰의 말을 듣는다.
#[test]
fn a_phone_may_speak_as_soon_as_it_is_ready() {
    waiting(
        |bed| bed.times.window = 2000 * MS,
        |bed, paired, app| async move {
            let start = bed.relay.sent();
            let _serving = bed.serve(&app, &paired);
            let mut old = bed.ready(&paired).await;
            old.json("now").await;
            fill(&bed, &mut old, start + 47).await;
            drop(old);
            bed.state(State::Waiting).await;
            let mut phone = bed.ready(&paired).await;
            assert_eq!(bed.relay.sent(), start + 50);
            phone.say_json(&json!({ "type": "chat", "session": "s-2", "since": 0 }));
            phone.json("now").await;
            phone.json("chat").await;
        },
    );
}

/// 잠긴 동안 선 물음을 풀면서 냈다. 그 뒤의 살핌이 같은 물음을 다시 내면 폰이 쥔 것이 없던 일이 된다.
fn unlocked(signal: Duration, looked: bool) {
    waiting(
        |bed| bed.times.signal = signal,
        |bed, paired, app| async move {
            let _serving = bed.serve(&app, &paired);
            let mut phone = bed.ready(&paired).await;
            // 이 신호 뒤로 `signal` 동안은 줄을 살피지 않는다.
            app.writes("보");
            phone.json("changed").await;
            bed.clock.pass(12 * HOUR);
            let Some(Got::Locked(n)) = phone.next().await else {
                panic!("잠기지 않았다");
            };
            app.runs(1, "ls");
            if looked {
                tokio::time::sleep(100 * MS).await;
            }
            phone.unlock(&bed.owner, &n);
            assert_eq!(phone.hear().await, Some(Got::Ready));
            let ask = phone.ask().await;
            // 살핀 뒤에 온다. 물음이 다시 오면 여기서 드러난다.
            app.writes("겠습니다");
            phone.json("changed").await;
            bed.draw(&mut phone, &ask).await;
            phone.approve(&bed.owner, &ask);
            assert_eq!(phone.next().await, result(&ask, true));
            assert_eq!(app.did().await, ["answer 1 YesOffline"]);
            // 뒤에 사라지거나 새로 서는 것은 앞과 같이 안다.
            app.runs(2, "rm x");
            let ask = phone.ask().await;
            assert_eq!(ask.id, 2);
        },
    );
}

#[test]
fn a_question_shown_by_unlocking_is_not_asked_again() {
    unlocked(1000 * MS, false);
}

#[test]
fn a_question_seen_while_locked_is_asked_once() {
    unlocked(5 * MS, true);
}

/// 아직 살피지 않은 물음이 있는데 다른 물음을 다시 냈다. 살피지 않은 것도 뒤에 간다.
#[test]
fn asking_one_again_does_not_hide_a_new_one() {
    waiting(
        |bed| bed.times.signal = 1000 * MS,
        |bed, paired, app| async move {
            let _serving = bed.serve(&app, &paired);
            let mut phone = bed.ready(&paired).await;
            app.runs(1, "ls");
            let ask = phone.ask().await;
            // 여기서부터 `signal` 동안은 살피지 않는다.
            app.runs(2, "rm x");
            assert_eq!(app.did().await, [""; 0]);
            // 그리지 않고 한 답은 받지 않고, 바로 다시 낸다.
            phone.approve(&bed.owner, &ask);
            let (mut again, mut new) = (false, false);
            while !(again && new) {
                match phone.next().await {
                    Some(Got::Ask(a)) if a.id == 2 => new = true,
                    Some(Got::Ask(a)) => again |= a.n != ask.n,
                    got => assert_eq!(got, result(&ask, false)),
                }
            }
        },
    );
}

/// 키를 꺼내기 전에 본다.
#[test]
fn a_plain_address_gets_no_key() {
    waiting(
        |_| {},
        |bed, paired, app| async move {
            let keys = bed.keys.load(Ordering::Relaxed);
            for server in ["http://a.example", "ftp://a.example", ""] {
                let mut net = bed.net();
                net.server = server.into();
                let serve = Serve {
                    net,
                    desk: bed.identity(),
                    paired: paired.clone(),
                    app: app.handle.clone(),
                    tell: Arc::new(|_| {}),
                };
                let mut serving = Serving(tokio::spawn(serve.run()));
                assert_eq!(serving.ended().await, Ended::Address, "{server}");
            }
            assert_eq!(bed.keys.load(Ordering::Relaxed), keys);
        },
    );
}

#[test]
fn a_silent_seat_is_emptied_and_too_many_make_it_rest() {
    waiting(
        |bed| bed.times.handshake = 20 * MS,
        |bed, paired, app| async move {
            let _serving = bed.serve(&app, &paired);
            let mut seat = sit(&bed.relay, paired.room).await;
            assert!(phone::frame(&mut seat).await.is_none());
            for _ in 0..18 {
                let mut seat = sit(&bed.relay, paired.room).await;
                seat.send(vec![1, 1, 0, 0, 0, 0]);
                assert!(phone::frame(&mut seat).await.is_none());
            }
            // 스무 번째에 방에서 나온다.
            let mut seat = sit(&bed.relay, paired.room).await;
            seat.send(vec![1, 1, 0, 0, 0, 0]);
            assert!(phone::frame(&mut seat).await.is_none());
            bed.state(State::Resting).await;
            assert_eq!(bed.relay.room(), None);
            bed.state(State::Waiting).await;
        },
    );
}

/// 드문드문 틀리는 것은 쌓이지 않는다.
#[test]
fn old_mistakes_are_forgotten() {
    waiting(
        |bed| bed.times.wrong = 300 * MS,
        |bed, paired, app| async move {
            let _serving = bed.serve(&app, &paired);
            for _ in 0..2 {
                for _ in 0..12 {
                    let mut seat = sit(&bed.relay, paired.room).await;
                    seat.send(vec![1, 1, 0, 0, 0, 0]);
                    assert!(phone::frame(&mut seat).await.is_none());
                }
                tokio::time::sleep(400 * MS).await;
            }
            bed.ready(&paired).await;
            let told = bed.told.lock().unwrap();
            assert!(!told.contains(&Told::State(State::Resting)));
        },
    );
}

#[test]
fn a_pair_lasts_thirty_days() {
    waiting(
        |_| {},
        |bed, paired, app| async move {
            let mut serving = bed.serve(&app, &paired);
            bed.ready(&paired).await;
            bed.clock.pass(30 * 24 * HOUR);
            assert_eq!(serving.ended().await, Ended::Expired);
            // 지난 짝으로는 붙지도 않는다.
            let asked = bed.relay.asked().len();
            let mut serving = bed.serve(&app, &paired);
            assert_eq!(serving.ended().await, Ended::Expired);
            assert_eq!(bed.relay.asked().len(), asked);
        },
    );
}

/// 답이 흐르는 동안 신호가 묶음의 수를 다 쓰지 않는다.
#[test]
fn a_busy_talk_sends_few_signals() {
    waiting(
        |bed| bed.times.signal = 200 * MS,
        |bed, paired, app| async move {
            let _serving = bed.serve(&app, &paired);
            let mut phone = bed.ready(&paired).await;
            phone.json("now").await;
            let before = bed.relay.count(0x10);
            let began = Instant::now();
            for _ in 0..200 {
                app.writes("네 ");
                tokio::time::sleep(MS).await;
            }
            let signals = bed.relay.count(0x10) - before;
            // 1ms 를 쉬라고 해도 더 오래 쉬는 OS 가 있다. 걸린 만큼만 나가는지 본다.
            let most = began.elapsed().as_millis() / 200 + 2;
            assert!((1..=most).contains(&(signals as u128)), "{signals}/{most}");
        },
    );
}
