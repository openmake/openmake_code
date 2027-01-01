//! 거절해야 하는 것 — 벡터에 없는 갈래.

use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

use crate::keys::sha;
use crate::wire::{FRAME_MAX, base64url, from_base64url};
use crate::{
    Answer, Ask, DeskWaiting, Enrollment, Error, Hidden, ID_MAX, Identity, Json, PairingQr,
    Passkey, Phone, PhoneSession, Result, Session, Site, ToDesk, ToPhone, approve_challenge,
    resume,
};

const ROOM: [u8; 16] = [7; 16];

fn identity() -> Identity {
    Identity::generate().unwrap().0
}

/// 두 쪽을 맞붙인다. 결과는 PC 의 쪽, 폰의 쪽이다.
fn join(
    desk: ([Vec<u8>; 2], DeskWaiting),
    waiting: Phone,
    phone: &Identity,
) -> Result<(Session, PhoneSession)> {
    let ([hello, auth], desk) = desk;
    let (answer, there) = waiting.finish(phone, [&hello, &auth])?;
    Ok((desk.finish(&answer)?, there))
}

fn resumed() -> (Session, PhoneSession) {
    let (desk, phone) = (identity(), identity());
    let (hello, waiting) = Phone::resume(&ROOM, &desk.public()).unwrap();
    let answer = resume(&ROOM, &desk, &phone.public(), &hello).unwrap();
    join(answer, waiting, &phone).unwrap()
}

fn json(text: &str) -> ToPhone<'_> {
    ToPhone::Json(Json::new(text).unwrap())
}

fn scanned(qr: &PairingQr) -> PairingQr {
    PairingQr::parse(qr.fragment().unwrap().text()).unwrap()
}

#[test]
fn both_sides_of_a_pairing_see_the_same_link() {
    let (desk, phone) = (identity(), identity());
    let mut qr = PairingQr::new(&desk.public()).unwrap();
    let (hello, waiting) = Phone::pair(scanned(&qr)).unwrap();
    let answer = qr.answer(&desk, &hello).unwrap();
    let (mut here, mut there) = join(answer, waiting, &phone).unwrap();
    assert_eq!((here.conn, here.peer), (there.conn, phone.public()));
    let digits = there.digits().unwrap();
    assert!(digits.len() == 6 && digits.bytes().all(|c| c.is_ascii_digit()));
    assert!(here.is_digits(digits) && !here.is_digits("") && !here.is_digits(&digits[1..]));
    for text in [r#""""#, r#""가""#, r#"{"나":1}"#] {
        let plain = [b"\x01", text.as_bytes()].concat();
        let sealed = here.tell(&json(text)).unwrap();
        assert_eq!(there.open(&sealed).unwrap(), plain);
        let sealed = there.seal(&plain).unwrap();
        assert_eq!(here.hear(&sealed), Ok(ToDesk::Json(text.into())));
    }
}

/// 다시 이은 연결에는 여섯 자리가 없고, 빈 글도 맞다고 하지 않는다. 맺을 때마다 이름표가 다르다.
#[test]
fn a_resumed_link_has_no_digits() {
    let (here, there) = resumed();
    assert_eq!(there.digits(), None);
    assert!(!here.is_digits("") && !here.is_digits("000000"));
    assert_ne!(here.conn, resumed().0.conn);
}

/// 바인더가 맞으면 QR 은 그 자리에서 다 쓴 것이다. 틀리거나 꼴이 다른 것은 10번까지 태우지 않는다.
#[test]
fn a_qr_is_used_once() {
    let desk = identity();
    let mut qr = PairingQr::new(&desk.public()).unwrap();
    let (good, _) = Phone::pair(scanned(&qr)).unwrap();
    let mut bad = good.clone();
    *bad.last_mut().unwrap() ^= 1;
    let odd = |qr: &mut PairingQr| {
        let got = qr.answer(&desk, &good[1..]);
        assert!(matches!(got, Err(Error::Malformed(_))));
    };
    for _ in 0..5 {
        odd(&mut qr);
    }
    for _ in 0..4 {
        assert_eq!(qr.answer(&desk, &bad).err(), Some(Error::Binder));
    }
    assert!(!qr.is_spent());
    assert!(qr.answer(&desk, &good).is_ok());
    assert!(qr.is_spent());
    assert_eq!(qr.answer(&desk, &good).err(), Some(Error::Spent));
    assert_eq!(qr.fragment().err(), Some(Error::Spent));

    let mut qr = PairingQr::new(&desk.public()).unwrap();
    for _ in 0..10 {
        assert!(!qr.is_spent());
        odd(&mut qr);
    }
    assert!(qr.is_spent());

    let mut qr = PairingQr::new(&desk.public()).unwrap();
    let (mut bad, _) = Phone::pair(scanned(&qr)).unwrap();
    let good = bad.clone();
    // 난수 하나만 달라도 바인더가 덮는다.
    bad[30] ^= 1;
    for _ in 0..10 {
        assert_eq!(qr.answer(&desk, &bad).err(), Some(Error::Binder));
    }
    assert_eq!(qr.answer(&desk, &good).err(), Some(Error::Spent));
}

/// 임시 열쇠를 만들지 못해도 틀린 바인더는 세고, 맞은 QR 은 이미 쓴 것이다.
#[test]
fn a_qr_is_used_up_before_a_key_is_made() {
    let desk = identity();
    let mut qr = PairingQr::new(&desk.public()).unwrap();
    let (good, _) = Phone::pair(scanned(&qr)).unwrap();
    let mut bad = good.clone();
    *bad.last_mut().unwrap() ^= 1;
    let mut answer = |hello: &[u8]| qr.answer_with(&desk, hello, || Err(Error::Crypto)).err();
    for _ in 0..9 {
        assert_eq!(answer(&bad), Some(Error::Binder));
    }
    assert_eq!(answer(&good), Some(Error::Crypto));
    assert_eq!(answer(&good), Some(Error::Spent));
    assert!(qr.is_spent());

    let mut qr = PairingQr::new(&desk.public()).unwrap();
    let (mut bad, _) = Phone::pair(scanned(&qr)).unwrap();
    *bad.last_mut().unwrap() ^= 1;
    for _ in 0..10 {
        let got = qr.answer_with(&desk, &bad, || Err(Error::Crypto));
        assert_eq!(got.err(), Some(Error::Binder));
    }
    assert!(qr.is_spent());
}

/// 다른 신원으로는 답하지 않는다. QR 의 해시와 다른 PC 에는 폰이 제 신원을 보내지 않는다.
#[test]
fn a_phone_meets_only_the_desk_of_its_qr() {
    let (desk, other) = (identity(), identity());
    let mut qr = PairingQr::new(&desk.public()).unwrap();
    let (hello, _) = Phone::pair(scanned(&qr)).unwrap();
    assert_eq!(qr.answer(&other, &hello).err(), Some(Error::Key));

    let (hello, waiting) = Phone::resume(&ROOM, &desk.public()).unwrap();
    let phone = identity();
    let answer = resume(&ROOM, &other, &phone.public(), &hello).unwrap();
    assert_eq!(join(answer, waiting, &phone).err(), Some(Error::Key));
}

#[test]
fn a_desk_resumes_only_with_its_phone() {
    let (desk, phone) = (identity(), identity());
    let (hello, waiting) = Phone::resume(&ROOM, &desk.public()).unwrap();
    let answer = resume(&ROOM, &desk, &phone.public(), &hello).unwrap();
    assert_eq!(join(answer, waiting, &identity()).err(), Some(Error::Key));
    // 방이 다르거나 방식이 다르면 답하지 않는다.
    let no = |r: Result<_>| r.map(|_: ([Vec<u8>; 2], DeskWaiting)| ()).err();
    let got = resume(&[8; 16], &desk, &phone.public(), &hello);
    assert_eq!(no(got), Some(Error::Malformed("room")));
    let mut qr = PairingQr::new(&desk.public()).unwrap();
    assert_eq!(
        no(qr.answer(&desk, &hello)),
        Some(Error::Malformed("length"))
    );
    let (pairing, _) = Phone::pair(scanned(&qr)).unwrap();
    let got = resume(&qr.room(), &desk, &phone.public(), &pairing);
    assert_eq!(no(got), Some(Error::Malformed("length")));
    let mut odd = hello.clone();
    odd[6] = 1;
    let got = resume(&ROOM, &desk, &phone.public(), &odd);
    assert_eq!(no(got), Some(Error::Malformed("mode")));
}

/// 맺기 묶음은 어느 한 비트가 달라도, 어디서 잘려도 맺어지지 않는다.
#[test]
fn no_changed_or_cut_handshake_is_taken() {
    let (desk, phone) = (identity(), identity());
    let run = |change: &dyn Fn(usize, &mut Vec<u8>)| -> Result<()> {
        let (mut hello, waiting) = Phone::resume(&ROOM, &desk.public())?;
        change(0, &mut hello);
        let ([mut desk_hello, mut auth], desk) = resume(&ROOM, &desk, &phone.public(), &hello)?;
        change(1, &mut desk_hello);
        change(2, &mut auth);
        let (mut answer, _) = waiting.finish(&phone, [&desk_hello, &auth])?;
        change(3, &mut answer);
        desk.finish(&answer).map(|_| ())
    };
    assert_eq!(run(&|_, _| ()), Ok(()));
    for (which, len) in [(0, 120), (1, 103), (2, 183), (3, 183)] {
        for i in 0..len {
            let flip = |at: usize, b: &mut Vec<u8>| {
                assert!(at != which || b.len() == len);
                if at == which {
                    b[i] ^= 1 << (i % 8);
                }
            };
            assert!(run(&flip).is_err(), "{which} {i}");
            let cut = |at: usize, b: &mut Vec<u8>| {
                if at == which {
                    b.truncate(i);
                }
            };
            assert!(run(&cut).is_err(), "{which} {i}");
        }
        let long = |at: usize, b: &mut Vec<u8>| {
            if at == which {
                b.push(0);
            }
        };
        assert!(run(&long).is_err(), "{which}");
    }
}

/// 되풀이, 건너뜀, 되돌려 보낸 것은 풀리지 않는다. 한 번 어긋난 연결은 그 뒤로 받지도 보내지도 않는다.
#[test]
fn a_link_ends_both_ways_at_the_first_wrong_frame() {
    for case in ["replay", "skip", "mirror", "bit"] {
        let bad = |first: &[u8], second: &[u8], mine: &[u8]| {
            let mut bent = first.to_vec();
            *bent.last_mut().unwrap() ^= 1;
            match case {
                "replay" => first.to_vec(),
                "skip" => second.to_vec(),
                "mirror" => mine.to_vec(),
                _ => bent,
            }
        };
        // 폰이 받는다.
        let (mut here, mut there) = resumed();
        let [first, second] = [(); 2].map(|()| here.tell(&ToPhone::Ready).unwrap());
        let bad_one = bad(&first, &second, &there.seal(OK).unwrap());
        if case == "replay" {
            assert_eq!(there.open(&first).unwrap(), [0x20]);
        }
        assert_eq!(there.open(&bad_one), Err(Error::Open), "{case}");
        for next in [&first, &second] {
            assert_eq!(there.open(next), Err(Error::Spent), "{case}");
        }
        assert_eq!(there.seal(OK), Err(Error::Spent), "{case}");
        // PC 가 받는다.
        let (mut here, mut there) = resumed();
        let [first, second] = [(); 2].map(|()| there.seal(OK).unwrap());
        let bad_one = bad(&first, &second, &here.tell(&ToPhone::Ready).unwrap());
        if case == "replay" {
            assert_eq!(here.hear(&first), Ok(ToDesk::PairedOk));
        }
        assert!(!here.is_closed());
        assert_eq!(here.hear(&bad_one), Err(Error::Open), "{case}");
        ended(&mut here, [&first, &second]);
    }
}

/// `PAIRED_OK`.
const OK: &[u8] = &[0x32];

/// 두 방향이 모두 끝났다.
fn ended(here: &mut Session, frames: [&[u8]; 2]) {
    assert!(here.is_closed());
    for _ in 0..2 {
        assert_eq!(here.tell(&ToPhone::Ready), Err(Error::Spent));
        for frame in frames {
            assert_eq!(here.hear(frame), Err(Error::Spent));
        }
    }
}

/// 풀렸어도 읽을 수 없는 글, 보낼 수 없는 것, 부르는 쪽이 끊은 것도 두 방향을 함께 끝낸다.
#[test]
fn a_link_ends_both_ways_whatever_failed() {
    for (plain, name) in [
        (&b""[..], "kind"),
        (b"\x20", "kind"),
        (b"\x01", "json"),
        (b"\x01[] []", "json"),
        (b"\x32\0", "rest"),
    ] {
        let (mut here, mut there) = resumed();
        let [bad, next] = [plain, OK].map(|p| there.seal(p).unwrap());
        assert_eq!(here.hear(&bad), Err(Error::Malformed(name)));
        ended(&mut here, [&bad, &next]);
    }
    let n = [0; 32];
    let over = ToPhone::Result {
        id: ID_MAX + 1,
        n: &n,
        taken: true,
    };
    let big = format!("\"{}\"", "a".repeat(FRAME_MAX));
    for (message, e) in [(over, Error::Malformed("id")), (json(&big), Error::Size)] {
        let (mut here, mut there) = resumed();
        let next = there.seal(OK).unwrap();
        assert_eq!(here.tell(&message), Err(e));
        ended(&mut here, [&next, &next]);
    }
    // 여섯 자리도 끝난 연결에서는 맞지 않는다.
    let (desk, phone) = (identity(), identity());
    let mut qr = PairingQr::new(&desk.public()).unwrap();
    let (hello, waiting) = Phone::pair(scanned(&qr)).unwrap();
    let answer = qr.answer(&desk, &hello).unwrap();
    let (mut here, mut there) = join(answer, waiting, &phone).unwrap();
    let digits = there.digits().unwrap().to_owned();
    let next = there.seal(OK).unwrap();
    assert!(here.is_digits(&digits));
    here.close();
    ended(&mut here, [&next, &next]);
    assert!(!here.is_digits(&digits));
}

/// 가장 큰 묶음은 가고, 하나 넘으면 가지 않는다. 넘긴 뒤에는 두 방향 모두 끝이다.
#[test]
fn a_frame_too_big_ends_the_link() {
    let most = FRAME_MAX - 6 - 16;
    let text = |len: usize| format!("\"{}\"", "a".repeat(len - 3));
    let (mut here, mut there) = resumed();
    let sealed = here.tell(&json(&text(most))).unwrap();
    assert_eq!(sealed.len(), FRAME_MAX);
    assert_eq!(there.open(&sealed).unwrap().len(), most);
    let sealed = there.seal(&vec![0; most + 1]);
    assert_eq!(sealed, Err(Error::Size));
    assert_eq!(there.seal(OK), Err(Error::Spent));
    let next = here.tell(&ToPhone::Ready).unwrap();
    assert_eq!(there.open(&next), Err(Error::Spent));
    assert_eq!(here.hear(&vec![0; FRAME_MAX + 1]), Err(Error::Size));
    ended(&mut here, [&next, &next]);
}

/// 한 값을 적는 꼴은 하나뿐이다.
#[test]
fn base64url_has_one_spelling() {
    // RFC 4648 10절. `=` 는 붙이지 않는다.
    for (plain, text) in [
        ("", ""),
        ("f", "Zg"),
        ("fo", "Zm8"),
        ("foo", "Zm9v"),
        ("foob", "Zm9vYg"),
    ] {
        assert_eq!(base64url(plain.as_bytes()), text);
    }
    assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
    assert_eq!(*from_base64url("-_8").unwrap(), [0xfb, 0xff]);
    assert_eq!(*from_base64url("Zg").unwrap(), *b"f");
    // 남는 비트, `=`, 다른 글자판, 길이.
    for bad in ["Zh", "Zv", "Z", "Zg=", "Zg==", "Z ", "Z+", "ZgA", "Z가"] {
        assert_eq!(from_base64url::<1>(bad), None, "{bad}");
    }
    for bad in ["-_9", "+/8", "-_"] {
        assert_eq!(from_base64url::<2>(bad), None, "{bad}");
    }
    let all: Vec<u8> = (0..=255).collect();
    assert_eq!(from_base64url::<256>(&base64url(&all)).unwrap()[..], all);
}

#[test]
fn a_qr_text_is_read_exactly() {
    let qr = PairingQr::new(&identity().public()).unwrap();
    let kept = qr.fragment().unwrap();
    let text = kept.text();
    assert_eq!(text.len(), 5 + 108);
    let other = format!("omk1.{}", base64url(&[2; 81]));
    let (short, long) = (&text[..text.len() - 1], format!("{text}A"));
    for bad in [
        "",
        "omk1.",
        &text[5..],
        &text.replace("omk1", "omk2"),
        short,
        &long,
        &other,
    ] {
        assert_eq!(PairingQr::parse(bad).err(), Some(Error::Malformed("qr")));
    }
}

#[test]
fn an_identity_comes_back_from_what_was_kept() {
    let (made, kept) = Identity::generate().unwrap();
    assert_eq!(
        Identity::from_pkcs8(kept.bytes()).unwrap().public(),
        made.public()
    );
    assert!(Identity::from_pkcs8(&kept.bytes()[1..]).is_err());
}

/// 서명까지 새로 하는 인증기 — 바꾼 칸 말고는 모두 맞는 답을 만든다.
pub(super) struct Authenticator {
    key: EcdsaKeyPair,
    pub(super) site: Site,
    pub(super) passkey: Passkey,
}

const CHALLENGE: [u8; 32] = [9; 32];

fn client(what: &str, more: &str) -> String {
    let challenge = base64url(&CHALLENGE);
    format!(
        r#"{{"type":"webauthn.{what}","challenge":"{challenge}","origin":"https://desk.example"{more}}}"#
    )
}

/// 같은 값을 칸의 이름 없이 차례로 적은 것.
fn listed(what: &str) -> String {
    let challenge = base64url(&CHALLENGE);
    format!(r#"["webauthn.{what}","{challenge}","https://desk.example",false,false]"#)
}

impl Authenticator {
    pub(super) fn new() -> Authenticator {
        let (alg, rng) = (&ECDSA_P256_SHA256_ASN1_SIGNING, SystemRandom::new());
        let kept = EcdsaKeyPair::generate_pkcs8(alg, &rng).unwrap();
        let key = EcdsaKeyPair::from_pkcs8(alg, kept.as_ref(), &rng).unwrap();
        Authenticator {
            passkey: Passkey {
                id: vec![5; 20],
                public: key.public_key().as_ref().try_into().unwrap(),
                user: [6; 16],
                backed: true,
            },
            site: Site {
                origin: "https://desk.example".into(),
                rp_id: "desk.example".into(),
            },
            key,
        }
    }

    pub(super) fn auth(&self, flags: u8) -> Vec<u8> {
        [&sha(self.site.rp_id.as_bytes())[..], &[flags, 0, 0, 0, 1]].concat()
    }

    pub(super) fn answer(&self, auth: Vec<u8>, client: String) -> Answer {
        let said = [&auth[..], &sha(client.as_bytes())].concat();
        Answer {
            id: self.passkey.id.clone(),
            signature: self
                .key
                .sign(&SystemRandom::new(), &said)
                .unwrap()
                .as_ref()
                .to_vec(),
            user: self.passkey.user.to_vec(),
            client: client.into(),
            auth,
        }
    }

    fn enroll_data(&self, flags: u8) -> Vec<u8> {
        let (id, key) = (&self.passkey.id, &self.passkey.public);
        [
            &self.auth(flags)[..],
            &[0; 16],
            &[0, 20],
            id,
            &[0xa5, 1, 2, 3, 0x26, 0x20, 1, 0x21, 0x58, 0x20],
            &key[1..33],
            &[0x22, 0x58, 0x20],
            &key[33..],
        ]
        .concat()
    }
}

/// UP, UV, BE, BS.
pub(super) const GOOD: u8 = 0x1d;

#[test]
fn an_answer_is_checked_in_every_part() {
    let a = Authenticator::new();
    let check = |answer: &Answer| a.passkey.verify(&a.site, &CHALLENGE, answer);
    let good = a.answer(a.auth(GOOD), client("get", ""));
    assert_eq!(check(&good), Ok(()));
    // 받아야 하는 다른 꼴 — `userHandle` 이 없음, 크로스 표시가 거짓, 모르는 칸, 백업되지 않은 지금.
    for more in [r#","crossOrigin":false"#, r#","other":{"topOrigin":1}"#] {
        assert_eq!(check(&a.answer(a.auth(GOOD), client("get", more))), Ok(()));
    }
    assert_eq!(
        check(&Answer {
            user: vec![],
            ..good.clone()
        }),
        Ok(())
    );
    assert_eq!(check(&a.answer(a.auth(0x0d), client("get", ""))), Ok(()));

    let no =
        |name, answer: Answer| assert_eq!(check(&answer), Err(Error::Passkey(name)), "{answer:?}");
    no(
        "credential",
        Answer {
            id: vec![5; 19],
            ..good.clone()
        },
    );
    no(
        "credential",
        Answer {
            id: vec![],
            ..good.clone()
        },
    );
    no(
        "user",
        Answer {
            user: vec![6; 15],
            ..good.clone()
        },
    );
    no(
        "user",
        Answer {
            user: vec![7; 16],
            ..good.clone()
        },
    );
    let said = |client: String| a.answer(a.auth(GOOD), client);
    no("type", said(client("create", "")));
    let get = client("get", "");
    let (right, last) = (base64url(&CHALLENGE), base64url(&CHALLENGE).pop().unwrap());
    // 끝 글자의 남는 비트만 다른 것 — 너그러운 해석기에는 같은 값이다.
    let next = char::from(last as u8 + 1);
    let loose = format!("{}{next}", &right[..42]);
    for wrong in [
        loose,
        format!("{right}="),
        base64url(&[8; 32]),
        String::new(),
    ] {
        no("challenge", said(get.replace(&right, &wrong)));
    }
    for origin in [
        "https://desk.example:8443",
        "https://DESK.example",
        "https://desk.example/",
        "http://desk.example",
        "https://a.desk.example",
    ] {
        no("origin", said(get.replace("https://desk.example", origin)));
    }
    no("cross", said(client("get", r#","crossOrigin":true"#)));
    for top in [r#""https://desk.example""#, "null", "false"] {
        no(
            "cross",
            said(client("get", &format!(r#","topOrigin":{top}"#))),
        );
    }
    for text in [
        String::new(),
        "[]".into(),
        "null".into(),
        // 칸의 차례가 맞는 배열.
        listed("get"),
        format!(r#"["webauthn.get","{right}","https://desk.example"]"#),
        format!("[{get}]"),
        format!("{get} x"),
        format!("\u{feff}{get}"),
        client("get", r#","crossOrigin":null"#),
        client("get", r#","crossOrigin":"false""#),
        client("get", r#","origin":"https://desk.example""#),
        get.replace(r#""type":"webauthn.get","#, ""),
    ] {
        no("client", said(text));
    }
    let mut broken = good.clone();
    broken.client.extend([0xff]);
    no("client", broken);

    for len in [0, 36, 38] {
        let mut auth = a.auth(GOOD);
        auth.resize(len, 0);
        no("auth", a.answer(auth, get.clone()));
    }
    let mut other = a.auth(GOOD);
    other[0] ^= 1;
    no("rp", a.answer(other, get.clone()));
    // UP 없음, UV 없음, AT, ED.
    for flags in [GOOD & !0x01, GOOD & !0x04, GOOD | 0x40, GOOD | 0x80] {
        no("flags", a.answer(a.auth(flags), get.clone()));
    }
    // 등록 때와 다른 BE, BE 없는 BS.
    for flags in [0x05, 0x15] {
        no("backup", a.answer(a.auth(flags), get.clone()));
    }
    // 서명 — 다른 글, 다른 열쇠, 빈 것, 뒤에 붙은 것.
    let other = Authenticator::new();
    no(
        "signature",
        Answer {
            auth: [&good.auth[..36], &[2]].concat(),
            ..good.clone()
        },
    );
    no(
        "signature",
        Answer {
            signature: other.answer(a.auth(GOOD), get.clone()).signature,
            ..good.clone()
        },
    );
    no(
        "signature",
        Answer {
            signature: vec![],
            ..good.clone()
        },
    );
    let long = [&good.signature[..], &[0]].concat();
    no(
        "signature",
        Answer {
            signature: long,
            ..good.clone()
        },
    );
    assert_eq!(
        a.passkey.verify(&a.site, &[8; 32], &good),
        Err(Error::Passkey("challenge"))
    );
}

#[test]
fn an_enrollment_is_checked_in_every_part() {
    let a = Authenticator::new();
    let enroll = |auth: &[u8], client: &str| {
        let made = Enrollment {
            auth: auth.to_vec(),
            client: client.into(),
        };
        Passkey::enroll(&a.site, &CHALLENGE, a.passkey.user, &made)
    };
    let (create, on) = (client("create", ""), GOOD | 0x40);
    let good = a.enroll_data(on);
    assert_eq!(enroll(&good, &create).as_ref(), Ok(&a.passkey));
    assert!(!enroll(&a.enroll_data(0x45), &create).unwrap().backed);

    let no = |name, auth: &[u8], client: &str| {
        assert_eq!(
            enroll(auth, client),
            Err(Error::Passkey(name)),
            "{auth:?} {client}"
        );
    };
    no("type", &good, &client("get", ""));
    no("client", &good, &listed("create"));
    no("cross", &good, &client("create", r#","crossOrigin":true"#));
    no(
        "challenge",
        &good,
        &create.replace(&base64url(&CHALLENGE), ""),
    );
    no("origin", &good, &create.replace("https", "http"));
    for flags in [on & !0x01, on & !0x04, on & !0x40, on | 0x80] {
        no("flags", &a.enroll_data(flags), &create);
    }
    no("backup", &a.enroll_data(0x55), &create);
    let mut other = good.clone();
    other[31] ^= 1;
    no("rp", &other, &create);
    // 자격 ID 의 길이 — 0, 상한 초과, 남은 것보다 김.
    for (len, name) in [
        (0_u16, "credential"),
        (1024, "credential"),
        (1023, "credential"),
        (19, "key"),
        (21, "key"),
    ] {
        let mut auth = good.clone();
        auth[53..55].copy_from_slice(&len.to_be_bytes());
        no(name, &auth, &create);
    }
    no("key", &[&good[..], &[0]].concat(), &create);
    // COSE 열쇠의 정해진 바이트는 하나도 달라지면 안 된다.
    let cose = good.len() - 77;
    for i in (0..10).chain(42..45) {
        let mut auth = good.clone();
        auth[cose + i] ^= 1;
        no("key", &auth, &create);
    }
    // 곡선 위에 없는 점.
    let mut off = good.clone();
    off[cose + 76] ^= 1;
    no("key", &off, &create);
    for len in 0..good.len() {
        assert!(enroll(&good[..len], &create).is_err(), "{len}");
    }
}

/// 곡선 위에 없는 한 번 쓰는 열쇠로는 맺지 않는다.
#[test]
fn a_point_off_the_curve_is_refused() {
    let (desk, phone) = (identity(), identity());
    let (hello, _) = Phone::resume(&ROOM, &desk.public()).unwrap();
    for i in [55, hello.len() - 1] {
        let mut bad = hello.clone();
        bad[i] ^= 1;
        let got = resume(&ROOM, &desk, &phone.public(), &bad);
        assert_eq!(got.err(), Some(Error::Malformed("point")), "{i}");
    }
}

#[test]
fn a_message_is_read_exactly() {
    assert_eq!(ToDesk::read(b"\x01{}"), Ok(ToDesk::Json("{}".into())));
    let no = |name, plain: &[u8]| assert_eq!(ToDesk::read(plain), Err(Error::Malformed(name)));
    no("kind", b"");
    // PC 가 보내는 갈래는 받지 않는다.
    for kind in [0x00, 0x02, 0x20, 0x21, 0x22, 0x23, 0x24, 0x33, 0xff] {
        no("kind", &[kind]);
    }
    no("json", b"\x01\xff");
    no("rest", b"\x32\x00");
    no("rest", &[&[0x04][..], &[0; 41]].concat());
    no("n", &[&[0x04][..], &[0; 39]].concat());
    no("shown", &[&[0x05][..], &[0; 71]].concat());
    // 길이 칸이 크다고 해도 그만큼 잡지 않는다.
    no("auth", &[&[0x30][..], &[0; 32], &[0xff; 4]].concat());
    no(
        "credential",
        &[&[0x31][..], &[0; 32], &[0, 0, 3, 0xff]].concat(),
    );

    let n = [0; 32];
    let result = |id| {
        ToPhone::Result {
            id,
            n: &n,
            taken: false,
        }
        .write()
    };
    assert_eq!(result(1).unwrap().last(), Some(&0));
    assert_eq!(result(ID_MAX + 1), Err(Error::Malformed("id")));
    assert_eq!(json(r#""가""#).write().unwrap(), "\u{1}\"가\"".as_bytes());
}

/// JSON 은 값 하나이고, 수는 숫자로만 적은 0 이상 2⁵³−1 이하의 정수다. 쓰기와 읽기가 같다. 거절하는 글은 폰 쪽의 시험과 같다.
#[test]
fn a_json_message_is_one_value_with_safe_integers() {
    let max = ID_MAX.to_string();
    for (text, ok) in [
        ("{}", true),
        (r#" [null, true, "a", {"b": [0, 12, 1000]}] "#, true),
        ("0", true),
        ("[1,2]", true),
        (&max, true),
        // 글 안의 것은 수가 아니다.
        (
            r#"{"1.5": "-0", "a\\": "\"1e3", "b": "\\\\", "c": 1}"#,
            true,
        ),
        (
            r#"{"1.5": "-0", "a\\": "\"1e3", "b": "\\\\", "c": 1.5}"#,
            false,
        ),
        ("-0", false),
        ("1.0", false),
        ("1.5", false),
        ("-1.5", false),
        ("-0.5", false),
        ("1e3", false),
        ("1E3", false),
        ("1e+3", false),
        ("1e-3", false),
        ("0e0", false),
        ("5e-324", false),
        ("-10.000000000000001", false),
        ("9007199254740991.0", false),
        (r#"{"a":[0,1.0]}"#, false),
        (r#"{"a":1.5,"a":1}"#, false),
        ("01", false),
        ("1 2", false),
        ("[1,]", false),
        ("9007199254740993", false),
        ("1e400", false),
        (r#"{"a":[{"b":-3}]}"#, false),
        (r#""9007199254740992""#, true),
        ("", false),
        (" ", false),
        ("가", false),
        ("{} {}", false),
        ("{},", false),
        ("{", false),
        ("\u{feff}{}", false),
        ("NaN", false),
        ("{'a': 1}", false),
        (r#""\ud800""#, false),
        ("9007199254740992", false),
        ("-1", false),
        ("-1.0", false),
        ("1e20", false),
        ("9007199254740992.0", false),
        ("18446744073709551616", false),
        ("1e999", false),
        (r#"{"a": [{"id": 9007199254740992}]}"#, false),
        (r#"{"a": [0, -1]}"#, false),
    ] {
        json_is(text, ok);
    }
}

/// 받을 때와 보낼 때 모두 `ok` 대로다.
fn json_is(text: &str, ok: bool) {
    let bad = Error::Malformed("json");
    let read = ToDesk::read(&[b"\x01", text.as_bytes()].concat());
    let want = if ok {
        Ok(ToDesk::Json(text.into()))
    } else {
        Err(bad)
    };
    let head: String = text.chars().take(40).collect();
    assert_eq!(read, want, "{head}");
    assert_eq!(Json::new(text).err(), (!ok).then_some(bad), "{head}");
}

/// 두 쪽의 시험이 함께 쓰는 수의 글(규격 11.1). 폰 쪽의 `remote-core.test.ts` 와 같은 목록이다.
#[test]
fn both_sides_take_and_refuse_the_same_numbers() {
    let refused = [
        "1.0",
        "1.5",
        "-0.5",
        "1e3",
        "-0",
        "-1",
        "9007199254740992",
        "-10",
        "-9007199254740991",
        "-1.5",
        "-1.0",
        "1E3",
        "0e0",
        "1e-3",
        "1e999",
        "0.0",
        "-0.0",
        "9007199254740991.0",
        "18446744073709551616",
    ];
    let taken = ["0", "1", "10", "9007199254740991"];
    for (all, ok) in [(&refused[..], false), (&taken[..], true)] {
        for n in all {
            json_is(n, ok);
            json_is(&format!("[0,{n}]"), ok);
            json_is(&format!(r#"{{"a":[{{"b":{n}}}]}}"#), ok);
        }
    }
    for n in ["-01", "+1", "-", ".5", "1."] {
        json_is(n, false);
    }
}

/// 묻힌 깊이는 127 까지다. 읽은 값에 남지 않는 칸과 칸의 이름도 본다.
#[test]
fn depth_names_and_covered_values_are_checked_too() {
    let nested = |open: &str, inner: &str, close: &str, n: usize| {
        [&open.repeat(n), inner, &close.repeat(n)].concat()
    };
    for (n, ok) in [(127, true), (128, false)] {
        json_is(&nested("[", "", "]", n), ok);
        json_is(&nested(r#"{"a":"#, "1", "}", n), ok);
    }
    // 깊이는 이어진 수가 아니다.
    json_is(&format!("[{}]", vec!["[]"; 200].join(",")), true);
    for (text, ok) in [
        ("[[],[[]]]", true),
        (r#"{"a":1,"a":2}"#, true),
        (r#"{"a":-1,"a":1}"#, false),
        (r#"{"a":"\ud800","a":1}"#, false),
        (r#"{"\ud83d":1}"#, false),
        (r#""\ud83d""#, false),
        (r#""\ud83d\ude00""#, true),
        (r#""[[\"{-1""#, true),
        (r#"{"-1":"1e20"}"#, true),
        (r#""\\""#, true),
    ] {
        json_is(text, ok);
    }
}

/// 규격의 틀과 한 칸이라도 다른 물음은 만들 수 없다.
#[test]
fn an_ask_is_made_only_in_the_shape_of_the_spec() {
    let n = [0; 32];
    let made = |id, session, shown: &str| Ask::new(id, &n, session, shown.as_bytes()).err();
    let command =
        r#"{"text":"ls","notes":["a"],"skill":null,"folder":"/w","sandbox":true,"sandboxNote":""}"#;
    let detail = r#"{"notes":[],"lines":["a"],"blocks":[{"mark":"+","text":"b"}]}"#;
    let shown = |id: u64, command: &str, detail: &str| {
        format!(
            r#"{{"v":1,"id":{id},"title":"t","body":"b","command":{command},"detail":{detail}}}"#
        )
    };
    let good = shown(7, command, "null");
    assert_eq!(made(7, "s", &good), None);
    assert_eq!(made(7, "s", &shown(7, "null", detail)), None);
    assert_eq!(made(ID_MAX, "s", &shown(ID_MAX, command, "null")), None);
    let skill = command.replace(r#""skill":null"#, r#""skill":"k""#);
    assert_eq!(made(7, "s", &shown(7, &skill, "null")), None);

    let over = shown(ID_MAX + 1, command, "null");
    assert_eq!(made(ID_MAX + 1, "s", &over), Some(Error::Malformed("id")));
    assert_eq!(made(7, "", &good), Some(Error::Malformed("session")));
    let conn = [0; 32];
    for (session, id, name) in [("", 7, "session"), ("s", ID_MAX + 1, "id")] {
        let got = approve_challenge(&conn, session, id, &[0; 32], &n);
        assert_eq!(got, Err(Error::Malformed(name)));
    }

    let from = |a: &str, b: &str| {
        assert!(good.contains(a), "{a}");
        good.replacen(a, b, 1)
    };
    let list = r#"["ls",["a"],null,"/w",true,""]"#;
    let blocks = detail.replace(r#"{"mark":"+","text":"b"}"#, r#"["+","b"]"#);
    for bad in [
        String::new(),
        "{}".into(),
        "null".into(),
        format!("{good} {good}"),
        // 다른 물음, 다른 판.
        shown(8, command, "null"),
        from(r#""v":1"#, r#""v":2"#),
        // 둘 다 찼거나 둘 다 비었다.
        shown(7, command, detail),
        shown(7, "null", "null"),
        // 빠진 칸, 모르는 칸, 두 번 나온 칸, 다른 형.
        from(r#","detail":null"#, ""),
        from(r#""title":"t","#, ""),
        from(r#""skill":null,"#, ""),
        from(r#""v":1"#, r#""v":1,"more":1"#),
        from(r#""text":"ls""#, r#""text":"ls","reach":1"#),
        from(r#""v":1"#, r#""v":1,"v":1"#),
        from(r#""title":"t""#, r#""title":null"#),
        from(r#""sandbox":true"#, r#""sandbox":1"#),
        from(r#""notes":["a"]"#, r#""notes":[1]"#),
        from(r#""id":7"#, r#""id":"7""#),
        // 값이 같아도 정수 표기가 아니다.
        from(r#""id":7"#, r#""id":7.0"#),
        from(r#""id":7"#, r#""id":7e0"#),
        from(r#""v":1"#, r#""v":1.0"#),
        shown(7, "null", detail).replace(r#""command":null,"#, ""),
        shown(
            7,
            "null",
            &detail.replace(r#""notes":[]"#, r#""notes":[],"more":1"#),
        ),
        shown(
            7,
            "null",
            &detail.replace(r#""mark":"+""#, r#""mark":"+","more":1"#),
        ),
        // 칸의 차례가 맞는 배열은 어느 자리에서도 객체가 아니다.
        format!(r#"[1,7,"t","b",{command},null]"#),
        shown(7, list, "null"),
        shown(7, "null", r#"[[],["a"],[]]"#),
        shown(7, "null", &blocks),
    ] {
        assert_eq!(made(7, "s", &bad), Some(Error::Malformed("shown")), "{bad}");
    }
    let zero = shown(0, command, "null");
    assert_eq!(made(0, "s", &zero), None);
    let zero = zero.replace(r#""id":0"#, r#""id":-0"#);
    assert_eq!(made(0, "s", &zero), Some(Error::Malformed("shown")));
    let bytes = [good.as_bytes(), &[0xff]].concat();
    assert_eq!(Ask::new(7, &n, "s", &bytes), Err(Error::Malformed("shown")));
}

/// 비밀을 쥔 형은 베낄 수 없다. 베낄 수 있게 되면 아래의 `_` 가 둘로 풀려 컴파일되지 않는다.
#[test]
fn nothing_that_holds_a_secret_can_be_copied() {
    trait Once<A> {
        const HERE: bool = true;
    }
    impl<T> Once<()> for T {}
    impl<T: Clone> Once<u8> for T {}
    macro_rules! once {
        ($($t:ty),+) => { [$(<$t as Once<_>>::HERE),+] };
    }
    let all = once![
        crate::keys::Secret<32>,
        Hidden<String>,
        Hidden<Vec<u8>>,
        Identity,
        PairingQr,
        DeskWaiting,
        Phone,
        Session,
        PhoneSession
    ];
    assert_eq!(all, [true; 9]);
}

/// 비밀은 어디에도 찍히지 않는다. 상대와 로그에 보이는 글에는 까닭이 없다.
#[test]
fn nothing_secret_is_printed() {
    let (desk, phone) = (identity(), identity());
    let mut qr = PairingQr::new(&desk.public()).unwrap();
    let (hello, waiting) = Phone::pair(scanned(&qr)).unwrap();
    assert_eq!(
        format!("{qr:?} {desk:?} {waiting:?}"),
        "PairingQr(..) Identity(..) Phone(..)"
    );
    let answer = qr.answer(&desk, &hello).unwrap();
    assert_eq!(format!("{:?}", answer.1), "DeskWaiting(..)");
    let (here, there) = join(answer, waiting, &phone).unwrap();
    let (kept, text) = (
        Identity::generate().unwrap().1,
        PairingQr::new(&desk.public()),
    );
    let all = format!("{here:?} {there:?} {kept:?} {:?}", text.unwrap().fragment());
    assert_eq!(
        all,
        "Session(..) PhoneSession(..) Hidden(..) Ok(Hidden(..))"
    );
    assert_eq!(format!("{:?}", crate::keys::Secret([1; 32])), "Secret(..)");
    for e in [
        Error::Binder,
        Error::Key,
        Error::Passkey("origin"),
        Error::Malformed("id"),
    ] {
        assert_eq!(e.to_string(), "맺지 못함");
    }
}
