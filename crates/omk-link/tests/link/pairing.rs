//! 짝짓지 못하는 길. 어느 것도 저장할 것을 내주지 않는다.

use super::*;

/// QR 을 띄운 PC.
struct Shown {
    bed: Bed,
    qr: String,
    digits: mpsc::Sender<String>,
    steps: mpsc::UnboundedReceiver<Step>,
    run: JoinHandle<Result<Paired, Failed>>,
}

impl Shown {
    fn new(edit: impl FnOnce(&mut Times)) -> Shown {
        let mut bed = Bed::new();
        edit(&mut bed.times);
        Shown::at(bed)
    }

    fn at(bed: Bed) -> Shown {
        let (desk, net) = (bed.identity(), bed.net());
        let pairing = Pairing::new(&desk, site()).unwrap();
        let qr = pairing.fragment().unwrap().text().to_owned();
        let (digits, mut typed) = mpsc::channel(4);
        let (tx, steps) = mpsc::unbounded_channel();
        let run = tokio::spawn(async move {
            let show = move |s| {
                let _ = tx.send(s);
            };
            pairing.run(&net, &desk, &mut typed, show).await
        });
        Shown {
            bed,
            qr,
            digits,
            steps,
            run,
        }
    }

    async fn scan(&mut self) -> Phone {
        let phone = Phone::scan(&self.bed.relay, &self.bed.owner, &self.qr).await;
        let phone = phone.expect("맺지 못했다");
        assert_eq!(self.steps.recv().await, Some(Step::Digits));
        phone
    }

    async fn digits(&self, phone: &Phone) {
        let shown = phone.session.digits().unwrap().to_owned();
        self.digits.send(shown).await.unwrap();
    }

    async fn fails(self) {
        self.over().await;
    }

    /// 저장할 것 없이 끝난다.
    async fn over(self) -> Bed {
        let got = tokio::time::timeout(Duration::from_secs(10), self.run).await;
        assert_eq!(got.expect("끝나지 않는다").unwrap(), Err(Failed::Again));
        self.bed
    }
}

fn on(f: impl Future<Output = ()>) {
    rt().block_on(f);
}

#[test]
fn three_wrong_numbers_end_it() {
    on(async {
        let mut s = Shown::new(|_| {});
        let phone = s.scan().await;
        for _ in 0..3 {
            s.digits.send("틀림".into()).await.unwrap();
        }
        assert_eq!(s.steps.recv().await, Some(Step::Wrong));
        assert_eq!(s.steps.recv().await, Some(Step::Wrong));
        assert_eq!(phone.rest().await, [], "숫자가 맞기 전에 보냈다");
        s.fails().await;
    });
}

#[test]
fn a_phone_that_speaks_before_the_number_ends_it() {
    on(async {
        let mut s = Shown::new(|_| {});
        let mut phone = s.scan().await;
        phone.say(0x32, &[]);
        assert_eq!(phone.rest().await, []);
        s.fails().await;
    });
}

/// 창을 닫았다, 때가 지났다, 폰이 떠났다.
#[test]
fn an_unfinished_pairing_keeps_nothing() {
    on(async {
        let mut s = Shown::new(|_| {});
        let _phone = s.scan().await;
        drop(std::mem::replace(&mut s.digits, mpsc::channel(1).0));
        s.fails().await;

        let s = Shown::new(|_| {});
        sit(&s.bed.relay, PairingQr::parse(&s.qr).unwrap().room()).await;
        let Shown { digits, run, .. } = s;
        drop(digits);
        let got = tokio::time::timeout(Duration::from_secs(10), run).await;
        assert_eq!(got.unwrap().unwrap(), Err(Failed::Again));

        Shown::new(|t| t.qr = 50 * MS).fails().await;

        let mut s = Shown::new(|t| t.enroll = 200 * MS);
        let _phone = s.scan().await;
        s.fails().await;

        let mut s = Shown::new(|_| {});
        drop(s.scan().await);
        s.fails().await;
    });
}

#[test]
fn nothing_is_kept_until_the_phone_says_so() {
    on(async {
        let mut s = Shown::new(|t| t.paired = 100 * MS);
        let mut phone = s.scan().await;
        s.digits(&phone).await;
        let mut owner = std::mem::replace(&mut s.bed.owner, Owner::new());
        assert!(phone.enroll(&mut owner).await.is_some());
        // 확인이 사라졌다.
        s.fails().await;
    });
}

/// 방을 받기 전에 받았다고 한다. PC 만 짝을 저장하면 폰은 이어 쓸 방을 모른다.
#[test]
fn a_phone_that_confirms_before_it_was_told_ends_it() {
    // 한 스레드라 폰이 이어 보낸 둘이 함께 닿는다.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let mut s = Shown::new(|_| {});
        let mut phone = s.scan().await;
        s.digits(&phone).await;
        let Some(Got::Enroll(n, user)) = phone.hear().await else {
            panic!("등록이 아니다");
        };
        s.bed.owner.meets(user);
        let c = omk_remote::enroll_challenge(&phone.session.conn, &n).unwrap();
        phone.say(0x30, &[&n, &s.bed.owner.enrolled(&c)]);
        phone.say(0x32, &[]);
        s.fails().await;
    });
}

/// 다른 물음의 난수에 한 등록.
#[test]
fn an_enrolment_of_another_challenge_ends_it() {
    on(async {
        let mut s = Shown::new(|_| {});
        let mut phone = s.scan().await;
        s.digits(&phone).await;
        let Some(Got::Enroll(n, _)) = phone.hear().await else {
            panic!("등록이 아니다");
        };
        let other = s.bed.owner.enrolled(&[7; 32]);
        phone.say(0x30, &[&n, &other]);
        assert_eq!(phone.rest().await, []);
        s.fails().await;
    });
}

/// 등록은 맞는데 어느 물음의 것인지가 다르다.
#[test]
fn an_enrolment_that_names_another_challenge_ends_it() {
    on(async {
        let mut s = Shown::new(|_| {});
        let mut phone = s.scan().await;
        s.digits(&phone).await;
        let Some(Got::Enroll(n, _)) = phone.hear().await else {
            panic!("등록이 아니다");
        };
        let c = omk_remote::enroll_challenge(&phone.session.conn, &n).unwrap();
        phone.say(0x30, &[&[7; 32], &s.bed.owner.enrolled(&c)]);
        assert_eq!(phone.rest().await, []);
        s.fails().await;
    });
}

/// 바인더가 맞은 QR 은 맺지 못했어도 다시 쓰지 않는다 — 바로 새로 띄우게 한다.
#[test]
fn a_code_that_was_answered_is_used_up() {
    on(async {
        for cut in [true, false] {
            let s = Shown::new(|_| {});
            let qr = PairingQr::parse(&s.qr).unwrap();
            let room = qr.room();
            let (hello, _meeting) = omk_remote::Phone::pair(qr).unwrap();
            let mut seat = sit(&s.bed.relay, room).await;
            seat.send(hello);
            assert!(phone::frame(&mut seat).await.is_some());
            if cut {
                s.bed.relay.cut_desk();
            } else {
                drop(seat);
            }
            s.fails().await;
        }
    });
}

/// 비밀을 모르는 기기는 QR 을 태우지 못한다. 열 번이면 버린다.
#[test]
fn a_wrong_secret_does_not_burn_the_code_until_the_tenth() {
    on(async {
        let wrong = |qr: &str| {
            // 마지막 글자는 비밀의 것이다. 끝의 남는 비트는 그대로 둔다.
            let (head, tail) = qr.split_at(qr.len() - 2);
            let c = if tail.starts_with('A') { 'B' } else { 'A' };
            format!("{head}{c}{}", &tail[1..])
        };
        let mut s = Shown::new(|_| {});
        let bad = wrong(&s.qr);
        for _ in 0..9 {
            assert!(
                Phone::scan(&s.bed.relay, &s.bed.owner, &bad)
                    .await
                    .is_none()
            );
        }
        s.scan().await;
        s.fails().await;

        let s = Shown::new(|_| {});
        let bad = wrong(&s.qr);
        for _ in 0..10 {
            assert!(
                Phone::scan(&s.bed.relay, &s.bed.owner, &bad)
                    .await
                    .is_none()
            );
        }
        s.fails().await;
    });
}

/// 꼴이 어긋난 것만 보내는 기기도 세어서, 자리를 끝없이 바꾸지 못한다.
#[test]
fn a_seat_that_only_sends_noise_uses_up_the_code() {
    on(async {
        let s = Shown::new(|_| {});
        let room = PairingQr::parse(&s.qr).unwrap().room();
        for n in 1..=10 {
            let seat = sit(&s.bed.relay, room).await;
            seat.send(vec![1, 1, 0, 0, 0, 0]);
            if n < 10 {
                let emptied = || s.bed.relay.count(0x82) == n;
                s.bed.until("자리를 비우지 않는다", emptied).await;
            }
        }
        s.fails().await;
    });
}

/// 아직 쓰지 않은 QR 은 서버와 끊겨도 산다.
#[test]
fn the_code_outlives_a_lost_server() {
    on(async {
        let mut s = Shown::new(|_| {});
        let room = PairingQr::parse(&s.qr).unwrap().room();
        drop(sit(&s.bed.relay, room).await);
        s.bed.again(|| s.bed.relay.cut_desk()).await;
        s.scan().await;
        s.fails().await;
    });
}

/// PC 가 보기 전에 `limit` 이 지난다. 스레드가 하나라 온 것과 때가 지난 것을 PC 가 함께 본다.
fn just_late<F: Future<Output = ()>>(f: impl FnOnce() -> F) {
    let mut rt = tokio::runtime::Builder::new_current_thread();
    rt.enable_all().build().unwrap().block_on(f());
}

const LIMIT: Duration = Duration::from_millis(600);

/// 폰이 다 보낸 것이 PC 에 닿는 사이에 때가 지났다 — QR 의 때, 맺는 때.
#[test]
fn a_phone_that_finishes_just_too_late_is_refused() {
    for edit in [(|t| t.qr = LIMIT) as fn(&mut Times), |t| {
        t.handshake = LIMIT
    }] {
        just_late(|| async move {
            let mut s = Shown::new(edit);
            let phone = Phone::scan(&s.bed.relay, &s.bed.owner, &s.qr).await;
            let _phone = phone.expect("맺지 못했다");
            std::thread::sleep(LIMIT);
            assert_eq!(s.steps.recv().await, None, "숫자를 물었다");
            s.fails().await;
        });
    }
}

#[test]
fn an_enrolment_just_too_late_is_refused() {
    just_late(|| async {
        let mut s = Shown::new(|t| t.enroll = LIMIT);
        let mut phone = s.scan().await;
        s.digits(&phone).await;
        let Some(Got::Enroll(n, user)) = phone.hear().await else {
            panic!("등록이 아니다");
        };
        s.bed.owner.meets(user);
        let c = omk_remote::enroll_challenge(&phone.session.conn, &n).unwrap();
        phone.say(0x30, &[&n, &s.bed.owner.enrolled(&c)]);
        std::thread::sleep(LIMIT);
        assert_eq!(phone.rest().await, [], "방을 알려 주었다");
        s.fails().await;
    });
}

/// 마지막 확인이 때와 함께 왔다. 늦은 확인으로 짝을 저장하지 않는다.
#[test]
fn a_confirmation_just_too_late_keeps_nothing() {
    just_late(|| async {
        let mut s = Shown::new(|t| t.paired = LIMIT);
        let mut phone = s.scan().await;
        s.digits(&phone).await;
        let mut owner = std::mem::replace(&mut s.bed.owner, Owner::new());
        assert!(phone.enroll(&mut owner).await.is_some());
        phone.say(0x32, &[]);
        std::thread::sleep(LIMIT);
        s.fails().await;
    });
}

/// 중계가 마지막 확인을 쥔 채 소켓만 살려 둔다. 기한에 저장할 것 없이 끝나고, 그 확인이 다음 짝짓기에 늦게 닿아도 아무것도 맺지 않는다.
#[test]
fn a_confirmation_held_back_keeps_nothing_then_or_later() {
    on(async {
        let mut s = Shown::new(|t| t.paired = 300 * MS);
        let mut phone = s.scan().await;
        s.digits(&phone).await;
        let mut owner = std::mem::replace(&mut s.bed.owner, Owner::new());
        assert!(phone.enroll(&mut owner).await.is_some());
        s.bed.relay.hold(To::Desk);
        phone.say(0x32, &[]);
        let held = || s.bed.relay.held(To::Desk) == 1;
        s.bed.until("확인이 오지 않는다", held).await;
        let late = s.bed.relay.take(To::Desk);
        let bed = s.over().await;
        drop(phone);

        // 숫자를 묻는 동안 닿는다.
        let mut s = Shown::at(bed);
        let _phone = s.scan().await;
        s.bed.relay.put(To::Desk, late);
        let bed = s.over().await;

        // 그다음 것은 처음부터 끝까지 된다.
        let mut s = Shown::at(bed);
        let mut phone = s.scan().await;
        s.digits(&phone).await;
        let mut owner = std::mem::replace(&mut s.bed.owner, Owner::new());
        assert!(phone.enroll(&mut owner).await.is_some());
        phone.say(0x32, &[]);
        assert!(s.run.await.unwrap().is_ok());
    });
}

/// 맺을 때가 지나는 사이에 HELLO 가 와 있었다. 그 QR 은 쓰지 않은 것이라 다시 찍을 수 있다.
#[test]
fn a_handshake_that_starts_just_too_late_is_refused() {
    // 스레드가 하나라야 때가 지난 것과 온 것을 PC 가 함께 본다.
    let mut rt = tokio::runtime::Builder::new_current_thread();
    rt.enable_all().build().unwrap().block_on(async {
        let mut s = Shown::new(|times| times.handshake = 200 * MS);
        let code = PairingQr::parse(&s.qr).unwrap();
        let mut seat = sit(&s.bed.relay, code.room()).await;
        tokio::time::sleep(50 * MS).await;
        let (hello, _) = omk_remote::Phone::pair(code).unwrap();
        seat.send(hello);
        std::thread::sleep(300 * MS);
        assert_eq!(phone::frame(&mut seat).await, None);
        s.scan().await;
        s.fails().await;
    });
}
