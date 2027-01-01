//! 허락의 상태 — 벡터의 `state.*` 와, 거기 없는 경계.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use super::refusals::{Authenticator, GOOD};
use crate::keys::sha;
use crate::wire::base64url;
use crate::{
    Answer, Approvals, Check, Checked, ENDED_MAX, Error, FRAME_MAX, Line, Now, Out, Questions,
    Shown, ToDesk, ToPhone, approve_challenge, unlock_challenge,
};

const CONN: [u8; 32] = [4; 32];
const SESSION: &str = "s-1";
const HOUR: Duration = Duration::from_secs(60 * 60);
const MS: Duration = Duration::from_millis(1);

/// 엔진의 줄. 0.5초의 규칙은 엔진의 것이라 여기에 있다.
struct Desk {
    /// 물음과, 보인 값의 몇째인가.
    line: Vec<(u64, u32)>,
    session: String,
    refuses: bool,
    /// 한 일.
    did: Vec<String>,
    waited: Vec<Duration>,
    body: String,
}

impl Desk {
    fn takes(&mut self, what: &str, id: u64, waited: Duration) -> bool {
        self.waited.push(waited);
        let at = self.line.iter().position(|(q, _)| *q == id);
        let Some(at) = at.filter(|_| !self.refuses && waited >= 500 * MS) else {
            return false;
        };
        self.line.remove(at);
        self.did.push(format!("{what}({})", name(id)));
        true
    }
}

impl Line for Desk {
    type Seen = u32;

    fn waiting(&self) -> Vec<u64> {
        self.line.iter().map(|(q, _)| *q).collect()
    }

    fn show(&self, id: u64) -> Option<Shown<u32>> {
        let (_, seen) = self.line.iter().find(|(q, _)| *q == id)?;
        let bytes = format!(
            r#"{{"v":1,"id":{id},"title":"{seen}","body":"{}","command":null,"detail":{{"notes":[],"lines":[],"blocks":[]}}}}"#,
            self.body
        );
        Some(Shown {
            session: self.session.clone(),
            seen: *seen,
            bytes: bytes.into(),
        })
    }

    fn allow(&mut self, id: u64, waited: Duration) -> bool {
        self.takes("RUN", id, waited)
    }

    fn deny(&mut self, id: u64, waited: Duration) -> bool {
        self.takes("NO", id, waited)
    }
}

fn name(id: u64) -> char {
    char::from(b'a' + u8::try_from(id - 1).unwrap())
}

fn id(name: &str) -> u64 {
    u64::from(name.as_bytes()[0] - b'a') + 1
}

/// 연결 하나와, 그 너머의 폰.
struct Bed {
    a: Approvals<u32>,
    desk: Desk,
    phone: Rc<Authenticator>,
    now: Now,
    /// 나온 차례대로 — `n1`, `k1`.
    names: BTreeMap<String, [u8; 32]>,
    asks: HashMap<[u8; 32], (u64, [u8; 32], String)>,
    checks: HashMap<[u8; 32], Box<Check>>,
}

fn key_of(names: &BTreeMap<String, [u8; 32]>, n: &[u8; 32]) -> String {
    let found = names.iter().find(|(_, m)| *m == n);
    found.map_or("?".into(), |(name, _)| name.clone())
}

impl Bed {
    /// 열린 연결. 앞서 낸 것은 `READY` 뿐이다.
    fn new() -> Bed {
        let (bed, first) = Bed::begin(&[], Duration::ZERO, Rc::new(Authenticator::new()));
        assert_eq!(first, "READY");
        bed
    }

    /// `idle` 동안 쓰지 않은 짝이 `line` 의 물음을 두고 이은 연결.
    fn begin(line: &[u64], idle: Duration, phone: Rc<Authenticator>) -> (Bed, String) {
        let desk = Desk {
            line: line.iter().map(|q| (*q, 0)).collect(),
            session: SESSION.into(),
            refuses: false,
            did: vec![],
            waited: vec![],
            body: String::new(),
        };
        let now = Now {
            steady: Instant::now(),
            wall: SystemTime::UNIX_EPOCH + 1000 * HOUR,
        };
        let (key, site) = (phone.passkey.clone(), phone.site.clone());
        let (a, out) = Approvals::start(CONN, key, site, now.wall - idle, now, &desk);
        let mut bed = Bed {
            a,
            desk,
            phone,
            now,
            names: BTreeMap::new(),
            asks: HashMap::new(),
            checks: HashMap::new(),
        };
        let first = bed.told(out);
        (bed, first)
    }

    fn pass(&mut self, by: Duration) {
        self.now.steady += by;
        self.now.wall += by;
    }

    /// 한 일과 나온 것을 벡터의 말로. 폰이 볼 것은 폰이 받은 것으로 적어 둔다.
    fn told(&mut self, out: Vec<Out>) -> String {
        let mut said = std::mem::take(&mut self.desk.did);
        for o in out {
            let text = match (o.message(), &o) {
                (Some(m), _) => {
                    m.write().unwrap();
                    self.arrived(&m, &o)
                }
                (None, Out::Json(text)) => format!("JSON({text})"),
                (None, Out::Unasked(q)) => format!("UNASKED({})", name(*q)),
                (None, Out::Close) => "CLOSE".into(),
                (None, _) => String::new(),
            };
            said.push(text);
            if let Out::Check(c) = o {
                self.checks.insert(c.n(), c);
            }
        }
        said.retain(|s| !s.is_empty());
        match said.is_empty() {
            true => "-".into(),
            false => said.join(","),
        }
    }

    fn arrived(&mut self, m: &ToPhone<'_>, o: &Out) -> String {
        let count = |names: &BTreeMap<String, _>, k: char| {
            1 + names.keys().filter(|name| name.starts_with(k)).count()
        };
        match (m, o) {
            (ToPhone::Ready, _) => "READY".into(),
            (ToPhone::Locked(n), _) => {
                let k = format!("k{}", count(&self.names, 'k'));
                self.names.insert(k.clone(), **n);
                format!("LOCKED({k})")
            }
            (
                _,
                Out::Ask {
                    id,
                    n,
                    session,
                    shown,
                },
            ) => {
                let k = format!("n{}", count(&self.names, 'n'));
                self.names.insert(k.clone(), *n);
                self.asks.insert(*n, (*id, sha(shown), session.clone()));
                format!("ASK({},{k})", name(*id))
            }
            (_, Out::Result { id, n, taken }) => {
                if let Some((asked, ..)) = self.asks.get(n) {
                    assert_eq!(id, asked, "RESULT 의 번호는 그 `n` 을 낸 물음의 것이다");
                }
                let k = key_of(&self.names, n);
                format!("RESULT({k},{})", u8::from(*taken))
            }
            _ => panic!("{o:?}"),
        }
    }

    fn n(&self, name: &str) -> [u8; 32] {
        let made_up = || sha(name.as_bytes());
        self.names.get(name).copied().unwrap_or_else(made_up)
    }

    /// 폰의 패스키가 `challenge` 에 서명한 답. `good` 이 아니면 다른 값에 서명한다.
    fn signed(&self, challenge: [u8; 32], good: bool) -> Answer {
        let said = if good { challenge } else { [0; 32] };
        let client = format!(
            r#"{{"type":"webauthn.get","challenge":"{}","origin":"https://desk.example"}}"#,
            base64url(&said)
        );
        self.phone.answer(self.phone.auth(GOOD), client)
    }

    fn hear(&mut self, message: ToDesk) -> String {
        let out = self.a.hear(message, self.now, &mut self.desk);
        self.told(out)
    }

    fn drawn(&mut self, name: &str) -> String {
        let n = self.n(name);
        let (id, shown, _) = self.asks[&n].clone();
        self.hear(ToDesk::Drawn { id, n, shown })
    }

    fn approve(&mut self, name: &str, good: bool) -> String {
        let n = self.n(name);
        let ask = self.asks.get(&n).cloned();
        let (id, shown, session) = ask.unwrap_or((1, [0; 32], "없음".into()));
        let challenge = approve_challenge(&CONN, &session, id, &shown, &n).unwrap();
        let answer = self.signed(challenge, good);
        self.hear(ToDesk::Approve { id, n, answer })
    }

    fn deny(&mut self, name: &str) -> String {
        let n = self.n(name);
        let id = self.asks.get(&n).map_or(1, |(id, ..)| *id);
        self.hear(ToDesk::Deny { id, n })
    }

    /// 받아 둔 확인을 해서 돌려준다.
    fn checked(&mut self, name: &str) -> String {
        let check = self.checks.remove(&self.n(name)).unwrap();
        let out = self.a.checked(check.run(), self.now, &mut self.desk);
        self.told(out)
    }

    /// 풀기의 답을 보낸다. 확인이 나왔으면 아직 하지 않는다.
    fn try_unlock(&mut self, name: &str, good: bool) -> String {
        let n = self.n(name);
        let answer = self.signed(unlock_challenge(&CONN, &n).unwrap(), good);
        self.hear(ToDesk::Unlock { n, answer })
    }

    fn unlock(&mut self, name: &str) -> String {
        let said = self.try_unlock(name, true);
        match self.checks.contains_key(&self.n(name)) {
            true => self.checked(name),
            false => said,
        }
    }

    fn lock(&mut self) -> String {
        self.pass(12 * HOUR);
        let out = self.a.tick(self.now);
        self.told(out)
    }

    fn ask(&mut self, q: u64) -> String {
        match self.desk.line.iter_mut().find(|(id, _)| *id == q) {
            Some((_, seen)) => *seen += 1,
            None => self.desk.line.push((q, 0)),
        }
        let out = self.a.asked(q, self.now, &self.desk);
        self.told(out)
    }

    fn gone(&mut self, q: u64) -> String {
        self.desk.line.retain(|(id, _)| *id != q);
        let out = self.a.gone(q, self.now);
        self.told(out)
    }

    /// 물음 하나를 내고, 그리고, 0.5초를 기다린다.
    fn drawn_ask(&mut self) {
        assert_eq!(self.ask(1), "ASK(a,n1)");
        assert_eq!(self.drawn("n1"), "-");
        self.pass(500 * MS);
    }
}

/// 벡터의 한 줄을 그대로 해 본다. 폰의 답은 진짜로 서명한 것이고, 확인도 진짜로 한다.
fn replay(what: &str, want: &str) {
    let events: Vec<_> = want
        .split(' ')
        .map(|e| e.split_once('>').unwrap().0)
        .collect();
    let mut bed = Bed::new();
    let mut got = vec![];
    for &e in &events {
        // 표는 때를 다루지 않는다. 답은 늘 0.5초 뒤에 온다.
        bed.pass(500 * MS);
        let (kind, on) = e.split_once(':').unwrap_or((e, ""));
        let said = match kind {
            "ask" | "change" => bed.ask(id(on)),
            "desk" => bed.gone(id(on)),
            "drawn" if bed.asks.contains_key(&bed.n(on)) => bed.drawn(on),
            "drawn" => panic!("{what}: 낸 적이 없는 {on}"),
            "approve" => {
                let bad = format!("bad:{on}");
                bed.approve(on, !events.contains(&bad.as_str()))
            }
            "deny" => bed.deny(on),
            "good" | "bad" => bed.checked(on),
            "refused" => {
                bed.desk.refuses = true;
                let said = bed.checked(on);
                bed.desk.refuses = false;
                said
            }
            "lock" => bed.lock(),
            "unlock" => bed.unlock(on),
            "close" => {
                bed.a.close();
                "-".into()
            }
            other => panic!("{what}: {other}"),
        };
        got.push(format!("{e}>{said}"));
    }
    assert_eq!(got.join(" "), want, "{what}");
}

/// 규격 5.6절의 표를 옮긴 줄 모두.
#[test]
fn every_state_of_the_vectors() {
    let all = include_str!("../../vectors/vectors.txt");
    let states = all.lines().filter_map(|l| l.strip_prefix("state."));
    let mut count = 0;
    for line in states {
        let (what, want) = line.split_once('=').unwrap();
        replay(what, want);
        count += 1;
    }
    assert_eq!(count, 24);
}

/// 처음 맞은 `DRAWN` 의 때만 센다. 0.5초가 지났는지는 엔진이 보고, 받지 않으면 돌리지 않고 다시 낸다.
#[test]
fn only_the_first_right_drawn_counts() {
    for (wait, approve, want) in [
        (499, true, "RESULT(n1,0),ASK(a,n2)"),
        (500, true, "RUN(a),RESULT(n1,1)"),
        (499, false, "RESULT(n1,0),ASK(a,n2)"),
        (500, false, "NO(a),RESULT(n1,1)"),
    ] {
        let mut bed = Bed::new();
        bed.ask(1);
        let n = bed.n("n1");
        let (id, shown, _) = bed.asks[&n].clone();
        // 물음의 번호나 해시가 다르면 그린 것이 아니다.
        bed.hear(ToDesk::Drawn { id: 2, n, shown });
        let other = [0; 32];
        bed.hear(ToDesk::Drawn {
            id,
            n,
            shown: other,
        });
        bed.pass(HOUR);
        bed.drawn("n1");
        bed.pass(Duration::from_millis(wait));
        assert_eq!(bed.drawn("n1"), "-");
        // 서명을 확인하는 데 걸린 시간은 세지 않는다.
        let got = if approve {
            assert_eq!(bed.approve("n1", true), "-");
            bed.pass(HOUR);
            bed.checked("n1")
        } else {
            bed.deny("n1")
        };
        assert_eq!(got, want, "{wait} {approve}");
        assert_eq!(bed.desk.waited, [Duration::from_millis(wait)]);
    }
}

/// 다른 물음의 번호를 붙인 답은 받지 않은 것이다. 그 `n` 으로는 더 답하지 못한다.
#[test]
fn an_answer_for_another_question_is_not_taken() {
    for approve in [true, false] {
        let mut bed = Bed::new();
        bed.drawn_ask();
        let n = bed.n("n1");
        let answer = bed.signed([1; 32], true);
        let got = match approve {
            true => bed.hear(ToDesk::Approve { id: 2, n, answer }),
            false => bed.hear(ToDesk::Deny { id: 2, n }),
        };
        assert_eq!(got, "RESULT(n1,0),ASK(a,n2)");
        assert_eq!(bed.approve("n1", true), "-");
        assert!(bed.checks.is_empty() && bed.desk.waited.is_empty());
    }
}

/// 알리지 않고 달라졌거나 사라진 물음은, 서명이 맞아도 돌리지 않는다. 보인 값과 세션을 돌리기 바로 앞에 견준다.
#[test]
fn what_was_shown_is_compared_before_it_runs() {
    type Change = fn(&mut Desk);
    let change: [(Change, &str); 3] = [
        (|d| d.line[0].1 += 1, "RESULT(n1,0),ASK(a,n2)"),
        (|d| d.session = "s-2".into(), "RESULT(n1,0),ASK(a,n2)"),
        (|d| d.line.clear(), "RESULT(n1,0)"),
    ];
    for (change, want) in change {
        let mut bed = Bed::new();
        bed.drawn_ask();
        bed.approve("n1", true);
        change(&mut bed.desk);
        assert_eq!(bed.checked("n1"), want);
        assert!(bed.desk.waited.is_empty(), "엔진에 넘기지 않는다");
    }
}

/// 끝난 `n` 은 1,024개까지 기억한다.
#[test]
fn a_link_that_ended_too_many_is_closed() {
    let mut bed = Bed::new();
    for i in 0..ENDED_MAX {
        assert_eq!(bed.deny(&format!("없는 {i}")), "RESULT(?,0)");
        assert_eq!(bed.deny(&format!("없는 {i}")), "-");
    }
    assert_eq!(bed.ask(1), "ASK(a,n1)");
    assert_eq!(bed.deny("하나 더"), "RESULT(?,0),CLOSE");
    assert_eq!(bed.ask(1), "-");
    assert_eq!(bed.lock(), "-");

    // 다시 낼 물음이 있어도 내지 않고 끊는다 — 그리기 전의 답, 틀린 서명, 엔진이 받지 않은 거절.
    type Last = fn(&mut Bed) -> String;
    let lasts: [(Last, &str); 3] = [
        (|bed| bed.deny("n1"), "RESULT(n1,0),CLOSE"),
        (
            |bed| {
                bed.drawn("n1");
                bed.pass(500 * MS);
                assert_eq!(bed.approve("n1", false), "-");
                bed.checked("n1")
            },
            "RESULT(n1,0),CLOSE",
        ),
        (
            |bed| {
                bed.drawn("n1");
                bed.deny("n1")
            },
            "RESULT(n1,0),CLOSE",
        ),
    ];
    for (last, want) in lasts {
        let mut bed = Bed::new();
        assert_eq!(bed.ask(1), "ASK(a,n1)");
        for i in 0..ENDED_MAX {
            bed.deny(&format!("없는 {i}"));
        }
        assert_eq!(last(&mut bed), want);

        // 한도에 닿기까지는 다시 낸다.
        let mut bed = Bed::new();
        assert_eq!(bed.ask(1), "ASK(a,n1)");
        for i in 1..ENDED_MAX {
            bed.deny(&format!("없는 {i}"));
        }
        assert_eq!(last(&mut bed), "RESULT(n1,0),ASK(a,n2)");
    }
}

/// `RESULT` 는 낸 물음의 번호로 답한다. 낸 적이 없는 `n` 이면 폰이 적은 번호 그대로다.
#[test]
fn a_result_names_the_question() {
    let mut bed = Bed::new();
    bed.ask(1);
    bed.ask(2);
    let n = bed.n("n2");
    let mut deny = |id, n| {
        let out = bed.a.hear(ToDesk::Deny { id, n }, bed.now, &mut bed.desk);
        match out.first() {
            Some(Out::Result {
                id,
                n: to,
                taken: false,
            }) if *to == n => *id,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(deny(1, n), 2);
    assert_eq!(deny(77, [9; 32]), 77);
}

/// 다른 연결에서 맡긴 확인은 `n` 이 같아도 쓰지 않는다.
#[test]
fn a_check_of_another_link_is_dropped() {
    let phone = Rc::new(Authenticator::new());
    let link = |conn| {
        let (mut bed, _) = Bed::begin(&[], Duration::ZERO, Rc::clone(&phone));
        let (key, site) = (phone.passkey.clone(), phone.site.clone());
        let mut i = 0;
        let same = Box::new(move || {
            i += 1;
            Ok([i; 32])
        });
        let wall = bed.now.wall;
        bed.a = Approvals::start_with(conn, key, site, wall, bed.now, &bed.desk, same).0;
        bed
    };
    let (mut one, mut two) = (link(CONN), link([5; 32]));
    for bed in [&mut one, &mut two] {
        bed.drawn_ask();
        // 둘째 연결에는 첫째 연결의 것에 한 서명이라 맞지 않는다.
        assert_eq!(bed.approve("n1", true), "-");
    }
    assert_eq!(one.n("n1"), two.n("n1"));
    let good = one.checks.remove(&one.n("n1")).unwrap().run();
    let out = two.a.checked(good, two.now, &mut two.desk);
    assert_eq!(two.told(out), "-");
    assert_eq!(two.checked("n1"), "RESULT(n1,0),ASK(a,n2)");

    // 풀기도 같다.
    let (mut one, mut two) = (link(CONN), link([5; 32]));
    for bed in [&mut one, &mut two] {
        assert_eq!(bed.lock(), "LOCKED(k1)");
        assert_eq!(bed.try_unlock("k1", true), "-");
    }
    let good = one.checks.remove(&one.n("k1")).unwrap().run();
    let out = two.a.checked(good, two.now, &mut two.desk);
    assert_eq!(two.told(out), "-");
    assert_eq!(two.checked("k1"), "LOCKED(k2)");
}

/// 12시간이 되거나, 시계가 5분을 넘게 뒤로 가면 잠긴다. 때를 알리지 않아도 다음 일이 먼저 본다.
#[test]
fn a_link_locks_by_the_clock() {
    let back = |by| (Duration::ZERO, by);
    for ((on, back), locks) in [
        ((12 * HOUR - MS, Duration::ZERO), false),
        ((12 * HOUR, Duration::ZERO), true),
        (back(300_000 * MS), false),
        (back(300_001 * MS), true),
    ] {
        let mut bed = Bed::new();
        bed.drawn_ask();
        bed.now.wall = bed.a.last_used() + on - back;
        let want = if locks { "LOCKED(k1)" } else { "-" };
        assert_eq!(bed.approve("n1", true), want, "{on:?} {back:?}");
        assert_eq!(bed.checks.len(), usize::from(!locks));

        // 확인하는 사이에 때가 되었다.
        let mut bed = Bed::new();
        bed.drawn_ask();
        bed.approve("n1", true);
        bed.now.wall = bed.a.last_used() + on - back;
        if locks {
            assert_eq!(bed.checked("n1"), "LOCKED(k1)");
            assert_eq!(bed.unlock("k1"), "READY,RESULT(n1,0),ASK(a,n2)");
            assert_eq!(bed.a.last_used(), bed.now.wall);
        } else {
            assert_eq!(bed.checked("n1"), "RUN(a),RESULT(n1,1)");
        }
    }
    // 이을 때 이미 잠길 때면 `READY` 도 물음도 내지 않는다.
    let (mut bed, first) = Bed::begin(&[1, 2], 12 * HOUR, Rc::new(Authenticator::new()));
    assert_eq!(first, "LOCKED(k1)");
    assert_eq!(bed.unlock("k1"), "READY,ASK(a,n1),ASK(b,n2)");
    let (_, first) = Bed::begin(&[1, 2], 12 * HOUR - MS, bed.phone);
    assert_eq!(first, "READY,ASK(a,n1),ASK(b,n2)");
}

/// 사람이 누른 것을 받아들였을 때만 마지막으로 쓴 때가 바뀐다.
#[test]
fn only_what_a_person_did_counts_as_use() {
    let mut bed = Bed::new();
    let first = bed.a.last_used();
    bed.drawn_ask();
    bed.hear(ToDesk::Json("1".into()));
    bed.deny("없는 것");
    // 엔진이 받지 않은 답, 서명이 틀린 답.
    bed.desk.refuses = true;
    assert_eq!(bed.deny("n1"), "RESULT(n1,0),ASK(a,n2)");
    bed.desk.refuses = false;
    bed.drawn("n2");
    bed.pass(500 * MS);
    bed.approve("n2", false);
    assert_eq!(bed.checked("n2"), "RESULT(n2,0),ASK(a,n3)");
    bed.drawn("n3");
    bed.pass(500 * MS);
    assert_eq!(bed.approve("n3", true), "-");
    assert_eq!(bed.a.last_used(), first);
    assert_eq!(bed.checked("n3"), "RUN(a),RESULT(n3,1)");
    assert_eq!(bed.a.last_used(), bed.now.wall);

    bed.pass(HOUR);
    assert!(bed.a.used(bed.now).is_empty());
    assert_eq!(bed.a.last_used(), bed.now.wall);
    // 잠긴 뒤에는 풀기만이 고친다.
    let last = bed.a.last_used();
    bed.lock();
    assert!(bed.a.used(bed.now).is_empty());
    assert_eq!(bed.a.last_used(), last);
}

/// 어긋난 풀기는 다섯 번째에 끊는다. 풀렸다고 다시 세지 않는다. 맞은 풀기도 제 때의 것이 아니면 풀지 못한다.
#[test]
fn an_unlock_is_checked_and_counted() {
    let mut bed = Bed::new();
    bed.lock();
    assert_eq!(bed.try_unlock("k1", false), "-");
    assert_eq!(bed.checked("k1"), "LOCKED(k2)");
    // 한 번 쓴 `n`, 낸 적이 없는 `n`.
    assert_eq!(bed.unlock("k1"), "LOCKED(k3)");
    assert_eq!(bed.unlock("없는 것"), "LOCKED(k4)");
    assert_eq!(bed.unlock("k4"), "READY");
    assert_eq!(bed.lock(), "LOCKED(k5)");
    assert_eq!(bed.unlock("k1"), "LOCKED(k6)");
    assert_eq!(bed.unlock("k1"), "CLOSE");
    assert_eq!(bed.unlock("k6"), "-");

    // 확인하는 사이에 하나 더 왔다. 앞의 것이 맞으면 풀리고, 뒤의 것은 다음에 잠긴 것을 풀지 못한다.
    let mut bed = Bed::new();
    bed.lock();
    assert_eq!(bed.try_unlock("k1", true), "-");
    assert_eq!(bed.try_unlock("k1", true), "LOCKED(k2)");
    assert_eq!(bed.try_unlock("k2", true), "-");
    assert_eq!(bed.checked("k1"), "READY");
    assert_eq!(bed.lock(), "LOCKED(k3)");
    assert_eq!(bed.checked("k2"), "-");
    assert_eq!(bed.unlock("k3"), "READY");

    // 뒤의 것이 틀리면 앞의 것이 이미 풀었어도 센다 — 열린 동안에도, 다시 잠긴 동안에도. 기다리던 `n` 은 그대로다.
    for (again, fails) in [(false, 4), (false, 3), (true, 4), (true, 3)] {
        let mut bed = Bed::new();
        bed.lock();
        for i in 1..fails {
            assert_eq!(bed.unlock("없는 것"), format!("LOCKED(k{})", i + 1));
        }
        let (first, late) = (format!("k{fails}"), format!("k{}", fails + 1));
        assert_eq!(bed.try_unlock(&first, true), "-");
        assert_eq!(bed.try_unlock(&first, true), format!("LOCKED({late})"));
        assert_eq!(bed.try_unlock(&late, false), "-");
        assert_eq!(bed.checked(&first), "READY");
        let next = format!("k{}", fails + 2);
        if again {
            assert_eq!(bed.lock(), format!("LOCKED({next})"));
        }
        let want = if fails == 4 { "CLOSE" } else { "-" };
        assert_eq!(bed.checked(&late), want);
        match (again, fails) {
            (_, 4) => assert_eq!(bed.ask(1), "-"),
            (true, _) => assert_eq!(bed.unlock(&next), "READY"),
            (false, _) => assert_eq!(bed.ask(1), "ASK(a,n1)"),
        }
    }
}

/// 잠긴 동안에는 풀기 말고는 버린다. 열린 동안에는 지금 올 수 없는 것이 끊는다.
#[test]
fn a_message_out_of_place() {
    use crate::Enrollment;
    let enrolled = || ToDesk::Enrolled {
        n: [1; 32],
        made: Enrollment {
            auth: vec![],
            client: vec![],
        },
    };
    let mut bed = Bed::new();
    assert_eq!(bed.hear(ToDesk::Json("[1]".into())), "JSON([1])");
    assert_eq!(bed.lock(), "LOCKED(k1)");
    for message in [ToDesk::Json("[1]".into()), ToDesk::PairedOk, enrolled()] {
        assert_eq!(bed.hear(message), "-");
    }
    assert_eq!(bed.unlock("k1"), "READY");
    for message in [ToDesk::PairedOk, enrolled()] {
        let mut bed = Bed::new();
        assert_eq!(bed.hear(message), "CLOSE");
        assert_eq!(bed.hear(ToDesk::Json("[1]".into())), "-");
    }
}

/// 묶음 하나에 담기지 않거나 틀에 맞지 않는 물음은 내지 않는다. 연결은 그대로다.
#[test]
fn a_question_that_cannot_be_sent_is_left_to_the_desk() {
    let mut bed = Bed::new();
    bed.ask(1);
    let shown = bed.desk.show(1).unwrap().bytes.len();
    // 앞머리 6, 꼬리표 16, 갈래 1, 번호 8, `n` 32, 세션 이름과 그 길이.
    let room = FRAME_MAX - 6 - 16 - 1 - 8 - 32 - 4 - SESSION.len() - shown;
    bed.desk.body = "a".repeat(room);
    assert_eq!(bed.ask(1), "ASK(a,n2)");
    bed.desk.body.push('a');
    assert_eq!(bed.ask(1), "UNASKED(a)");
    bed.desk.body = "\"".into();
    assert_eq!(bed.ask(1), "UNASKED(a)");
    bed.desk.body.clear();
    bed.desk.session.clear();
    assert_eq!(bed.ask(1), "UNASKED(a)");
    bed.desk.session = SESSION.into();
    assert_eq!(bed.ask(1), "ASK(a,n3)");
}

/// 난수를 만들지 못하면 끊는다.
#[test]
fn a_link_without_a_number_is_closed() {
    let bed = Bed::new();
    for idle in [Duration::ZERO, 12 * HOUR] {
        let desk = Desk {
            line: vec![(1, 0), (2, 0)],
            session: SESSION.into(),
            refuses: false,
            did: vec![],
            waited: vec![],
            body: String::new(),
        };
        let (key, site) = (bed.phone.passkey.clone(), bed.phone.site.clone());
        let used = bed.now.wall - idle;
        let none = Box::new(|| Err(Error::Crypto));
        let (_, out) = Approvals::start_with(CONN, key, site, used, bed.now, &desk, none);
        let closes = out.iter().filter(|o| matches!(o, Out::Close)).count();
        assert_eq!((closes, out.len()), (1, 1 + usize::from(idle.is_zero())));
    }
}

/// 짧은 일의 줄 모두에서: 돌리는 것은 그리고 허락하고 맞다고 확인된 `n` 뿐이고, 한 `n` 의 `RESULT` 는 한 번이고, 한 물음에 살아 있는 `n` 은 하나다.
#[test]
fn no_order_of_events_runs_what_was_not_allowed() {
    const KINDS: usize = 8;
    const LONG: u32 = 6;
    let first = Bed::new();
    let answer = first.signed([0; 32], false);
    for mut order in 0..KINDS.pow(LONG) {
        let (mut bed, _) = Bed::begin(&[], Duration::ZERO, Rc::clone(&first.phone));
        bed.desk.line.push((1, 0));
        let mut now = bed.now;
        // 물음이 낸 차례대로의 `n` 과, 그것에 있었던 일.
        let mut asked: Vec<[u8; 32]> = vec![];
        let (mut drew, mut answered, mut allowed, mut results) = (vec![], vec![], vec![], vec![]);
        let mut out = bed.a.asked(1, now, &bed.desk);
        for step in 0..=LONG {
            for o in &out {
                match o {
                    Out::Ask { n, .. } => asked.push(*n),
                    Out::Result { n, taken, .. } => {
                        assert!(!results.contains(n), "두 번째 RESULT");
                        assert!(!taken || allowed.contains(n));
                        results.push(*n);
                    }
                    _ => {}
                }
            }
            if step == LONG {
                break;
            }
            now.steady += 500 * MS;
            let (kind, id) = (order % KINDS, 1);
            order /= KINDS;
            let Some(&last) = asked.last() else { break };
            // 뒤의 둘은 앞서 낸 `n` 에 대한 것이다.
            let n = if kind >= 6 { asked[0] } else { last };
            assert!(bed.a.live() <= 1);
            let ran = bed.desk.did.len();
            let line = &mut bed.desk;
            let hear = match kind {
                0 => {
                    let shown = sha(&line.show(1).map(|s| s.bytes).unwrap_or_default());
                    drew.push(n);
                    Some(ToDesk::Drawn { id, n, shown })
                }
                1 | 6 => {
                    answered.push(n);
                    Some(ToDesk::Approve {
                        id,
                        n,
                        answer: answer.clone(),
                    })
                }
                _ => None,
            };
            out = match (hear, kind) {
                (Some(m), _) => bed.a.hear(m, now, line),
                (_, 2 | 7) => {
                    allowed.push(n);
                    bed.a.checked(Checked::fixed(CONN, n, true), now, line)
                }
                (_, 3) => bed.a.checked(Checked::fixed(CONN, n, false), now, line),
                (_, 4) => {
                    line.line.iter_mut().for_each(|(_, seen)| *seen += 1);
                    bed.a.asked(1, now, line)
                }
                _ => {
                    line.line.clear();
                    bed.a.gone(1, now)
                }
            };
            if bed.desk.did.len() > ran {
                assert!(matches!(kind, 2 | 7) && drew.contains(&n) && answered.contains(&n));
                assert!(matches!(out[..], [Out::Result { taken: true, .. }]));
            }
        }
        assert!(bed.desk.did.len() <= 1);
    }
}

/// 최근 64개만 기억한다.
#[test]
fn a_question_is_asked_once() {
    let mut kept = Questions::default();
    let id = |i: u8| [i; 16];
    assert!((0..64).all(|i| kept.is_new(id(i))));
    assert!((0..64).all(|i| !kept.is_new(id(i))));
    assert!(kept.is_new(id(64)));
    assert!(kept.is_new(id(0)) && !kept.is_new(id(2)) && kept.is_new(id(1)));
}
