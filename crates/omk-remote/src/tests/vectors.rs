//! 규격의 벡터를 한 줄씩 견준다. `ring` 과 브라우저의 WebCrypto 로 따로 만들어 글자까지 같았던 값이다.
//! 열쇠는 모두 `SHA-256("omk-remote v1 test vector: <이름>")` 이라 비밀이 아니다. 제품에서 쓰지 않는다.

// `ring` 이 정해 준 난수를 받는 길은 이것뿐이다. 판이 `Cargo.lock` 에 못박혀 있고 시험에서만 쓴다.
#![allow(deprecated)]

use std::collections::BTreeMap;

use ring::agreement::{ECDH_P256, EphemeralPrivateKey};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
use ring::test::rand::FixedSliceRandom;

use crate::handshake::{
    DeskWaiting, Keys, Own, Phone, Side, Trusted, agree, covered, early, resume_with,
};
use crate::keys::{Identity, Secret, derive, finish_key, mac, sha};
use crate::passkey::{LIMITS, approve_said, enroll_said, unlock_said};
use crate::session::{COUNT_MAX, Lane, PhoneSession, Session, at};
use crate::wire::{Kind, base64url, body_len, frame, head, lp};
use crate::{
    Answer, Ask, Error, ID_MAX, PairingQr, Passkey, Site, ToDesk, ToPhone, approve_challenge,
    enroll_challenge, relay_drop, relay_join, relay_peer, unlock_challenge,
};

fn table(text: &str) -> BTreeMap<&str, &str> {
    text.lines().map(|l| l.split_once('=').unwrap()).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    let at = (0..s.len()).step_by(2);
    at.map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

struct In(BTreeMap<&'static str, &'static str>);

impl In {
    fn get(&self, k: &str) -> Vec<u8> {
        unhex(self.0[k])
    }
    fn array<const N: usize>(&self, k: &str) -> [u8; N] {
        self.get(k).try_into().unwrap()
    }
    fn id(&self, k: &str) -> u64 {
        u64::from_be_bytes(self.array(k))
    }
    fn text(&self, k: &str) -> String {
        String::from_utf8(self.get(k)).unwrap()
    }

    fn identity(&self, key: &str, sig: &str) -> Identity {
        let public = self.get(&format!("{key}_pub"));
        let pair = EcdsaKeyPair::from_private_key_and_public_key(
            &ECDSA_P256_SHA256_FIXED_SIGNING,
            &self.get(key),
            &public,
            &SystemRandom::new(),
        );
        let mut identity = Identity::of(pair.unwrap()).unwrap();
        identity.fixed = Some(self.array(sig));
        identity
    }

    fn own(&self, name: &str) -> EphemeralPrivateKey {
        let bytes = self.get(name);
        EphemeralPrivateKey::generate(&ECDH_P256, &FixedSliceRandom { bytes: &bytes }).unwrap()
    }
}

/// 기대값. 견준 줄은 지워, 끝에 남은 것이 보지 않은 줄이다.
struct Want(BTreeMap<&'static str, &'static str>);

impl Want {
    fn take(&mut self, name: &str) -> Vec<u8> {
        unhex(
            self.0
                .remove(name)
                .unwrap_or_else(|| panic!("{name} 이 없거나 두 번 봤다")),
        )
    }
    #[track_caller]
    fn is(&mut self, name: &str, got: impl AsRef<[u8]>) {
        assert_eq!(self.take(name), got.as_ref(), "{name}");
    }
    #[track_caller]
    fn says<T>(&mut self, name: &str, got: Result<T, Error>) {
        let got = match got {
            Ok(_) => "ok",
            Err(Error::Malformed(name) | Error::Passkey(name)) => name,
            Err(Error::Size) => "size",
            Err(Error::Count) => "count",
            Err(Error::Key) => "key",
            Err(Error::Signature) => "signature",
            Err(Error::Finished) => "finished",
            Err(Error::Open) => "open",
            Err(e) => panic!("{name}: {e:?}"),
        };
        self.is(name, got);
    }
}

/// 맺은 두 쪽.
struct Link {
    desk: Session,
    phone: PhoneSession,
}

impl Link {
    fn desk_says(&mut self, want: &mut Want, name: &str, message: &ToPhone<'_>) -> Vec<u8> {
        let plain = message.write().unwrap();
        want.is(&format!("{name}.plain"), &plain);
        let sealed = self.desk.tell(message).unwrap();
        want.is(&format!("{name}.sealed"), &sealed);
        assert_eq!(self.phone.open(&sealed), Ok(plain));
        sealed
    }

    /// 폰의 것은 벡터의 속글을 잠가 견주고, PC 가 풀어 읽은 것을 돌려준다.
    fn phone_says(&mut self, want: &mut Want, name: &str) -> ToDesk {
        let plain = want.take(&format!("{name}.plain"));
        let sealed = self.phone.seal(&plain).unwrap();
        want.is(&format!("{name}.sealed"), &sealed);
        let heard = self.desk.hear(&sealed).unwrap();
        assert_eq!(Ok(&heard), ToDesk::read(&plain).as_ref());
        heard
    }
}

/// 맺기를 정해 준 난수와 열쇠로 돌려, 묶음과 가운데 값을 모두 견준다.
fn shake(v: &In, want: &mut Want, name: &str) -> (Link, [Vec<u8>; 2]) {
    let pairing = name == "pair";
    let own = |k: &str| match pairing {
        true => k.to_owned(),
        false => format!("resume_{k}"),
    };
    let once = |who: &str| {
        Own::fixed(
            v.own(&own(&format!("{who}_eph"))),
            v.array(&own(&format!("{who}_random"))),
        )
        .unwrap()
    };
    let desk = v.identity("d_id", &format!("{name}_desk_sig"));
    let phone = v.identity("p_id", &format!("{name}_phone_sig"));
    let is = |want: &mut Want, k: &str, got: &[u8]| want.is(&format!("{name}.{k}"), got);

    let (hello, waiting, psk);
    let sent: ([Vec<u8>; 2], DeskWaiting);
    if pairing {
        let all = [
            vec![1],
            v.get("room"),
            sha(&desk.public()).to_vec(),
            v.get("psk"),
        ]
        .concat();
        let fragment = format!("omk1.{}", base64url(&all));
        let mut qr = PairingQr::parse(&fragment).unwrap();
        assert_eq!(qr.fragment().unwrap().text(), fragment);
        (hello, waiting) =
            Phone::pair_with(PairingQr::parse(&fragment).unwrap(), once("p")).unwrap();
        is(want, "binder", &hello[hello.len() - 32..]);
        sent = qr.answer_with(&desk, &hello, || Ok(once("d"))).unwrap();
        assert!(qr.is_spent());
        psk = Some(Secret(v.array("psk")));
    } else {
        let room = v.array("next_room");
        (hello, waiting) = Phone::resume_with(&room, &desk.public(), once("p")).unwrap();
        sent = resume_with(&room, &desk, &phone.public(), &hello, once("d")).unwrap();
        psk = None;
    }
    let ([desk_hello, desk_auth], desk_waits) = sent;
    is(want, "phone_hello", &hello);
    is(want, "desk_hello", &desk_hello);
    is(want, "desk_auth", &desk_auth);
    let (phone_auth, phone_side) = waiting.finish(&phone, [&desk_hello, &desk_auth]).unwrap();
    is(want, "phone_auth", &phone_auth);
    let desk_side = desk_waits.finish(&phone_auth).unwrap();
    is(want, "conn", &desk_side.conn);
    assert_eq!(phone_side.conn, desk_side.conn);
    assert_eq!(
        (desk_side.peer, phone_side.peer),
        (phone.public(), desk.public())
    );

    // 가운데 값
    let agreed = agree(v.own(&own("p_eph")), &v.array(&own("d_eph_pub"))).unwrap();
    is(want, "ecdhe", &agreed.0);
    let keys = Keys::new(early(psk.as_ref()), agreed, &hello, &desk_hello).unwrap();
    is(want, "p_hs", &keys.phone.0);
    is(want, "d_hs", &keys.desk.0);
    let mut said = keys.said.clone();
    for (who, side, traffic, auth, public) in [
        ("desk", Side::Desk, &keys.desk, &desk_auth, desk.public()),
        (
            "phone",
            Side::Phone,
            &keys.phone,
            &phone_auth,
            phone.public(),
        ),
    ] {
        let kind = [Kind::DeskAuth, Kind::PhoneAuth][usize::from(who == "phone")];
        let plain = Lane::new(traffic).unwrap().open(kind, auth).unwrap();
        said.extend(public);
        is(want, &format!("{who}_signed"), &covered(side, &said));
        said.extend(v.get(&format!("{name}_{who}_sig")));
        let finished = mac(&finish_key(traffic).unwrap(), &sha(&said));
        is(want, &format!("{who}_finished"), &finished);
        said.extend(finished);
        assert_eq!(plain, said[said.len() - 161..]);
        if who == "desk" {
            for (k, label) in [("p_ap", "p ap traffic"), ("d_ap", "d ap traffic")] {
                is(
                    want,
                    k,
                    &derive(&keys.master, label, &sha(&said)).unwrap().0,
                );
            }
        }
    }
    if pairing {
        let digits = phone_side.digits().unwrap();
        is(want, "digits", digits.as_bytes());
        assert!(desk_side.is_digits(digits));
    }
    let link = Link {
        desk: desk_side,
        phone: phone_side,
    };
    (link, [desk_hello, desk_auth])
}

#[test]
fn every_line_of_the_vectors() {
    let v = In(table(include_str!("../../vectors/inputs.txt")));
    let mut want = Want(table(include_str!("../../vectors/vectors.txt")));
    let all = want.0.len();
    let want = &mut want;
    let site = Site {
        origin: v.text("origin"),
        rp_id: v.text("rp_id"),
    };
    let secret = |name: &str| {
        Secret(
            unhex(table(include_str!("../../vectors/vectors.txt"))[name])
                .try_into()
                .unwrap(),
        )
    };

    // 짝짓기
    let (mut pair, [_, old_auth]) = shake(&v, want, "pair");
    let (n, user) = (v.array("enroll_n"), v.array("user_id"));
    pair.desk_says(want, "enroll", &ToPhone::Enroll { n: &n, user: &user });
    want.is("enroll.message", enroll_said(&pair.desk.conn, &n).unwrap());
    let ToDesk::Enrolled { n: back, made } = pair.phone_says(want, "enrolled") else {
        panic!("다른 갈래");
    };
    assert_eq!(back, n);
    let challenge = enroll_challenge(&pair.desk.conn, &n).unwrap();
    let passkey = Passkey::enroll(&site, &challenge, user, &made).unwrap();
    assert_eq!(
        (&passkey.id, passkey.public),
        (&v.get("cred_id"), v.array("passkey_pub"))
    );
    assert!(!passkey.backed);
    pair.desk_says(want, "paired", &ToPhone::Paired(&v.array("next_room")));
    assert_eq!(pair.phone_says(want, "paired_ok"), ToDesk::PairedOk);

    // 다시 이은 연결의 첫 물음
    let (mut back, [_, desk_auth]) = shake(&v, want, "resume");
    let conn = back.desk.conn;
    back.desk_says(want, "ready", &ToPhone::Ready);
    let (id, n, session, shown) = (
        v.id("ask"),
        v.array("approve_n"),
        v.text("session"),
        v.get("shown"),
    );
    back.desk_says(
        want,
        "ask",
        &ToPhone::Ask(Ask::new(id, &n, &session, &shown).unwrap()),
    );
    let shown = sha(&shown);
    assert_eq!(
        back.phone_says(want, "drawn"),
        ToDesk::Drawn { id, n, shown }
    );
    want.is(
        "approve.message",
        approve_said(&conn, &session, id, &shown, &n).unwrap(),
    );
    let approve = unhex(want.0["approve.plain"]);
    let ToDesk::Approve {
        id: got,
        n: with,
        answer,
    } = back.phone_says(want, "approve")
    else {
        panic!("다른 갈래");
    };
    assert_eq!((got, with), (id, n));
    assert_eq!(answer.user, v.get("user_id"));
    let challenge = approve_challenge(&conn, &session, id, &shown, &n).unwrap();
    assert_eq!(passkey.verify(&site, &challenge, &answer), Ok(()));
    back.desk_says(
        want,
        "result",
        &ToPhone::Result {
            id,
            n: &n,
            taken: true,
        },
    );

    // 잠겼다 풀린다
    let n = v.array("unlock_n");
    back.desk_says(want, "locked", &ToPhone::Locked(&n));
    want.is("unlock.message", unlock_said(&conn, &n).unwrap());
    let ToDesk::Unlock {
        n: with,
        answer: unlock,
    } = back.phone_says(want, "unlock")
    else {
        panic!("다른 갈래");
    };
    assert!(with == n && unlock.user.is_empty());
    let challenge = unlock_challenge(&conn, &n).unwrap();
    assert_eq!(passkey.verify(&site, &challenge, &unlock), Ok(()));
    assert_eq!(
        passkey.verify(&site, &challenge, &answer),
        Err(Error::Passkey("challenge"))
    );
    back.desk_says(want, "ready_again", &ToPhone::Ready);

    // 다음 물음은 거절한다
    let (id, n, shown) = (v.id("ask_next"), v.array("deny_n"), v.get("shown_next"));
    back.desk_says(
        want,
        "ask_next",
        &ToPhone::Ask(Ask::new(id, &n, &session, &shown).unwrap()),
    );
    let shown = sha(&shown);
    assert_eq!(
        back.phone_says(want, "drawn_next"),
        ToDesk::Drawn { id, n, shown }
    );
    assert_eq!(back.phone_says(want, "deny"), ToDesk::Deny { id, n });
    back.desk_says(
        want,
        "deny_result",
        &ToPhone::Result {
            id,
            n: &n,
            taken: true,
        },
    );

    counts(want, &secret("resume.d_ap"));
    limits(want, &approve, &answer);

    want.is("relay.join", relay_join(&v.array("room")).unwrap());
    want.is("relay.drop", relay_drop().unwrap());
    assert_eq!(relay_peer(&want.take("relay.peer_on")), Ok(true));
    assert_eq!(relay_peer(&want.take("relay.peer_off")), Ok(false));

    refusals(&v, want, &desk_auth, &old_auth);

    // 허락의 상태는 `approvals.rs` 가 본다. 그 밖에 보지 않은 줄이 없다.
    let left: Vec<_> = want.0.keys().filter(|k| !k.starts_with("state.")).collect();
    assert!(left.is_empty(), "{left:?}");
    assert_eq!((all, want.0.len()), (141, 24));
}

/// 받는 쪽의 번호는 풀린 뒤에만 오른다. 보내는 쪽은 잠글 때마다 오른다.
#[test]
fn a_number_goes_up_only_when_a_frame_opens() {
    let traffic = Secret([3; 32]);
    let (mut sends, mut opens) = (Lane::new(&traffic).unwrap(), Lane::new(&traffic).unwrap());
    let mut seal = |plain: &[u8]| sends.seal(Kind::Sealed, plain).unwrap();
    let (first, second) = (seal(b"1"), seal(b"2"));
    assert_eq!(opens.open(Kind::Sealed, &second), Err(Error::Open));
    assert_eq!(opens.open(Kind::Sealed, &first).unwrap(), b"1");
    assert_eq!(opens.open(Kind::Sealed, &first), Err(Error::Open));
    assert_eq!(opens.open(Kind::Sealed, &second).unwrap(), b"2");
}

/// 번호와 그 상한. 받는 쪽은 상한에 닿으면 풀어 보지 않는다.
fn counts(want: &mut Want, traffic: &Secret<32>) {
    for n in [0, 1, 255, 256, COUNT_MAX - 1, 1 << 32, ID_MAX] {
        want.is(&format!("nonce.{n}"), at::nonce(traffic, n));
    }
    let end = || at::lanes(traffic, COUNT_MAX - 1);
    let (mut sends, mut opens) = (end(), end());
    let last = at::seal(&mut sends, &[0x20]).unwrap();
    want.is("last.sealed", &last);
    want.says("limit.count_max", at::open(&mut opens, &last));
    assert_eq!(at::seal(&mut sends, &[0x20]), Err(Error::Count));
    let over = want.take("over.sealed");
    want.says("limit.count_over", at::open(&mut opens, &over));
}

/// 크기의 경계. 큰 입력은 벡터에 해시만 있어, 적힌 대로 만들어 먼저 해시를 견준다.
fn limits(want: &mut Want, approve: &[u8], answer: &Answer) {
    for (name, len) in [("frame_max", 262_138_u32), ("frame_over", 262_139)] {
        let bytes = [&[1, 0x10][..], &len.to_be_bytes()].concat();
        want.is(&format!("limit.{name}.head"), &bytes);
        want.says(
            &format!("limit.{name}"),
            body_len(&bytes.try_into().unwrap(), Kind::Sealed),
        );
        assert_eq!(
            head(Kind::Sealed, len as usize).is_ok(),
            name == "frame_max"
        );
    }
    let mut read = |name: &str, plain: &[u8]| {
        want.is(&format!("limit.{name}.sha"), sha(plain));
        want.says(&format!("limit.{name}"), ToDesk::read(plain));
    };
    for (name, id) in [("id_max", ID_MAX), ("id_over", ID_MAX + 1)] {
        read(name, &[&[3], &id.to_be_bytes()[..], &approve[9..]].concat());
    }
    let whole = [
        &answer.id,
        &answer.auth,
        &answer.client,
        &answer.signature,
        &answer.user,
    ];
    for (i, name) in ["credential", "auth", "client", "signature", "user"]
        .iter()
        .enumerate()
    {
        for (end, len) in [("max", LIMITS[i]), ("over", LIMITS[i] + 1)] {
            let mut plain = approve[..41].to_vec();
            for (at, part) in whole.iter().enumerate() {
                let long = vec![0x5a; len];
                lp(&mut plain, if at == i { &long } else { part }).unwrap();
            }
            read(&format!("{name}_{end}"), &plain);
        }
    }
    read("rest", &[approve, &[0]].concat());
}

/// 폰이 거절해야 하는 `DESK_AUTH`.
fn refusals(v: &In, want: &mut Want, good: &[u8], old: &[u8]) {
    let mut known = table(include_str!("../../vectors/vectors.txt"));
    let mut bytes = |name: &str| unhex(known.remove(name).unwrap());
    let d_hs = Secret(bytes("resume.d_hs").try_into().unwrap());
    let (hello, desk_hello) = (bytes("resume.phone_hello"), bytes("resume.desk_hello"));
    let flip = |b: &[u8], i: usize| {
        let mut b = b.to_vec();
        b[i] ^= 1;
        b
    };
    let plain = Lane::new(&d_hs)
        .unwrap()
        .open(Kind::DeskAuth, good)
        .unwrap();
    let again = |i| {
        Lane::new(&d_hs)
            .unwrap()
            .seal(Kind::DeskAuth, &flip(&plain, i))
            .unwrap()
    };
    let desk = v.array("d_id_pub");
    for (name, auth, trusted) in [
        ("good", good.to_vec(), desk),
        ("tag", flip(good, good.len() - 1), desk),
        ("other_desk", good.to_vec(), v.array("p_id_pub")),
        ("signature", again(70), desk),
        ("finished", again(160), desk),
        ("transcript", good.to_vec(), desk),
        ("replayed", old.to_vec(), desk),
    ] {
        let agreed = agree(v.own("resume_p_eph"), &v.array("resume_d_eph_pub")).unwrap();
        let mut keys = Keys::new(early(None), agreed, &hello, &desk_hello).unwrap();
        if name == "transcript" {
            keys.said = flip(&keys.said, 10);
        }
        let got = keys.check(Side::Desk, &auth, Trusted::Public(&trusted));
        want.says(&format!("refuse.{name}"), got);
    }
}

/// 앞머리의 꼴은 하나다.
#[test]
fn a_frame_has_one_shape() {
    let made = frame(Kind::Peer, &[&[1]]).unwrap();
    assert_eq!(made, [1, 0x81, 0, 0, 0, 1, 1]);
    for (i, name) in [(0, "version"), (1, "kind"), (5, "length")] {
        let mut bad = made.clone();
        bad[i] ^= 2;
        assert_eq!(relay_peer(&bad), Err(Error::Malformed(name)));
    }
    assert_eq!(relay_peer(&made[..5]), Err(Error::Malformed("head")));
    let mut two = made;
    two[6] = 2;
    assert_eq!(relay_peer(&two), Err(Error::Malformed("peer")));
}
