//! 거절해야 하는 것 — 벡터에 없는 갈래.

use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

use crate::keys::sha;
use crate::wire::{FRAME_MAX, base64url, from_base64url};
use crate::{
    Answer, DeskWaiting, Error, ID_MAX, Identity, PairingQr, Passkey, Phone, Result, Session, Site,
    ToDesk, ToPhone, resume,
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
) -> Result<(Session, Session)> {
    let ([hello, auth], desk) = desk;
    let (answer, there) = waiting.finish(phone, [&hello, &auth])?;
    Ok((desk.finish(&answer)?, there))
}

fn resumed() -> (Session, Session) {
    let (desk, phone) = (identity(), identity());
    let (hello, waiting) = Phone::resume(&ROOM, &desk.public()).unwrap();
    let answer = resume(&ROOM, &desk, &phone.public(), &hello).unwrap();
    join(answer, waiting, &phone).unwrap()
}

fn scanned(qr: &PairingQr) -> PairingQr {
    PairingQr::parse(&qr.fragment().unwrap()).unwrap()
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
    assert_eq!(here.digits(), None, "PC 에는 보이지 않는다");
    assert!(here.is_digits(digits) && !here.is_digits("") && !here.is_digits(&digits[1..]));
    for text in ["", "가", "나"] {
        let sealed = here.sealer.seal(text.as_bytes()).unwrap();
        assert_eq!(there.opener.open(&sealed).unwrap(), text.as_bytes());
        let sealed = there.sealer.seal(text.as_bytes()).unwrap();
        assert_eq!(here.opener.open(&sealed).unwrap(), text.as_bytes());
    }
}

/// 다시 이은 연결에는 여섯 자리가 없고, 빈 글도 맞다고 하지 않는다. 맺을 때마다 이름표가 다르다.
#[test]
fn a_resumed_link_has_no_digits() {
    let (here, there) = resumed();
    assert_eq!((here.digits(), there.digits()), (None, None));
    assert!(!here.is_digits("") && !here.is_digits("000000"));
    assert_ne!(here.conn, resumed().0.conn);
}

/// 바인더가 맞으면 QR 은 그 자리에서 다 쓴 것이다. 틀린 것은 10번까지 태우지 않는다.
#[test]
fn a_qr_is_used_once() {
    let desk = identity();
    let mut qr = PairingQr::new(&desk.public()).unwrap();
    let (good, _) = Phone::pair(scanned(&qr)).unwrap();
    let mut bad = good.clone();
    *bad.last_mut().unwrap() ^= 1;
    // 꼴이 다른 것은 세지 않는다.
    for _ in 0..20 {
        assert!(matches!(
            qr.answer(&desk, &good[1..]),
            Err(Error::Malformed(_))
        ));
    }
    for _ in 0..9 {
        assert_eq!(qr.answer(&desk, &bad).err(), Some(Error::Binder));
    }
    assert!(!qr.is_spent());
    assert!(qr.answer(&desk, &good).is_ok());
    assert!(qr.is_spent());
    assert_eq!(qr.answer(&desk, &good).err(), Some(Error::Spent));
    assert_eq!(qr.fragment().err(), Some(Error::Spent));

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

/// 되풀이, 건너뜀, 되돌려 보낸 것은 풀리지 않고, 한 번 어긋난 연결은 그 뒤로 아무것도 풀지 않는다.
#[test]
fn a_link_ends_at_the_first_wrong_frame() {
    for case in ["replay", "skip", "mirror", "bit"] {
        let (mut here, mut there) = resumed();
        let first = here.sealer.seal(b"1").unwrap();
        let second = here.sealer.seal(b"2").unwrap();
        let mine = there.sealer.seal(b"3").unwrap();
        let mut bent = first.clone();
        *bent.last_mut().unwrap() ^= 1;
        let bad = match case {
            "replay" => {
                assert_eq!(there.opener.open(&first).unwrap(), b"1");
                &first
            }
            "skip" => &second,
            "mirror" => &mine,
            _ => &bent,
        };
        assert_eq!(there.opener.open(bad), Err(Error::Open), "{case}");
        for next in [&first, &second] {
            assert_eq!(there.opener.open(next), Err(Error::Spent), "{case}");
        }
    }
}

/// 가장 큰 묶음은 가고, 하나 넘으면 가지 않는다. 넘긴 뒤에는 다시 잠그지 않는다 — 두 쪽의 번호가 어긋난 채로 이어지지 않는다.
#[test]
fn a_frame_too_big_ends_the_sealer() {
    let (mut here, mut there) = resumed();
    let most = FRAME_MAX - 6 - 16;
    let sealed = here.sealer.seal(&vec![0; most]).unwrap();
    assert_eq!(sealed.len(), FRAME_MAX);
    assert_eq!(there.opener.open(&sealed).unwrap().len(), most);
    assert_eq!(here.sealer.seal(&vec![0; most + 1]), Err(Error::Size));
    assert_eq!(here.sealer.seal(b"1"), Err(Error::Spent));
    assert_eq!(there.opener.open(&vec![0; FRAME_MAX + 1]), Err(Error::Size));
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
    assert_eq!(from_base64url("-_8"), Some([0xfb, 0xff]));
    assert_eq!(from_base64url("Zg"), Some(*b"f"));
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
    let text = qr.fragment().unwrap();
    assert_eq!(text.len(), 5 + 108);
    let other = format!("omk1.{}", base64url(&[2; 81]));
    let (short, long) = (&text[..text.len() - 1], format!("{}A", *text));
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
    assert_eq!(Identity::from_pkcs8(&kept).unwrap().public(), made.public());
    assert!(Identity::from_pkcs8(&kept[1..]).is_err());
}

/// 서명까지 새로 하는 인증기 — 바꾼 칸 말고는 모두 맞는 답을 만든다.
struct Authenticator {
    key: EcdsaKeyPair,
    site: Site,
    passkey: Passkey,
}

const CHALLENGE: [u8; 32] = [9; 32];

fn client(what: &str, more: &str) -> String {
    let challenge = base64url(&CHALLENGE);
    format!(
        r#"{{"type":"webauthn.{what}","challenge":"{challenge}","origin":"https://desk.example"{more}}}"#
    )
}

impl Authenticator {
    fn new() -> Authenticator {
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

    fn auth(&self, flags: u8) -> Vec<u8> {
        [&sha(self.site.rp_id.as_bytes())[..], &[flags, 0, 0, 0, 1]].concat()
    }

    fn answer(&self, auth: Vec<u8>, client: String) -> Answer {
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
const GOOD: u8 = 0x1d;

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
        Passkey::enroll(&a.site, &CHALLENGE, a.passkey.user, auth, client.as_bytes())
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
    no("text", b"\x01\xff");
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
    let ask = |id| {
        ToPhone::Ask {
            id,
            n: &n,
            session: "",
            shown: b"",
        }
        .write()
    };
    assert!(ask(ID_MAX).is_ok());
    assert_eq!(ask(ID_MAX + 1), Err(Error::Malformed("id")));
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
    assert_eq!(ToPhone::Json("가").write().unwrap(), "\u{1}가".as_bytes());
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
    let (here, _) = join(answer, waiting, &phone).unwrap();
    let all = format!("{here:?} {:?} {:?}", here.sealer, here.opener);
    assert_eq!(all, "Session(..) Sealer(..) Opener(..)");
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
