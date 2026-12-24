//! 업데이트 서명 — 서버가 준 값을 배포한 사람이 서명했는지 본다. 서버가 뚫려도 서명 없는 앱이 업데이트로 나가지 않게 한다.
//!
//! 서명은 Ed25519 이고 `tools/release.mjs sign` 이 만든다. 서명하는 바이트는 아래 여섯 줄이다(ASCII, 줄마다 끝에 LF 하나, 다른 빈칸 없음).
//!
//! ```text
//! openmake-code-update-v1
//! <판>              매니페스트의 글자 그대로(숫자와 점)
//! <OS>              macos | windows
//! <파일 이름>
//! <sha256>          소문자 16진 64자
//! <크기>            바이트 수, 10진(앞자리 0 없음)
//! ```
//!
//! 판·OS·이름이 함께 들어 있어 옛 판의 서명을 새 판의 것이라고 하거나 다른 OS 의 파일에 붙이지 못한다. 값에는 LF 가 들어갈 수 없다
//! ([`crate::update::decide`] 가 꼴을 본다).

use ring::signature::{ED25519, UnparsedPublicKey};

use crate::update::UpdateBlock;

const CONTEXT: &str = "openmake-code-update-v1";

/// 서명한 바이트. 크기를 모르면 서명을 볼 수 없다.
fn message(b: &UpdateBlock) -> Option<String> {
    let (os, size) = (b.os.block(), b.size?);
    let (version, file, sha256) = (&b.version, &b.file, &b.sha256);
    Some(format!(
        "{CONTEXT}\n{version}\n{os}\n{file}\n{sha256}\n{size}\n"
    ))
}

/// 써도 되는 업데이트인가. `keys` 가 비어 있으면 서명을 요구하지 않는다(아직 켜지 않은 배포). 하나라도 있으면, 서명 중 하나가 키 중 하나로
/// 맞아야 한다 — 읽을 수 없는 키만 있어도 거절한다.
pub(crate) fn accepts(b: &UpdateBlock, keys: &[&str]) -> bool {
    if keys.is_empty() {
        return true;
    }
    let Some(message) = message(b) else {
        return false;
    };
    let signatures: Vec<[u8; 64]> = b.signatures.iter().filter_map(|s| hex(s)).collect();
    keys.iter().filter_map(|k| hex::<32>(k)).any(|key| {
        let key = UnparsedPublicKey::new(&ED25519, key);
        signatures
            .iter()
            .any(|s| key.verify(message.as_bytes(), s).is_ok())
    })
}

/// 16진 글 → 꼭 `N` 바이트.
fn hex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != N * 2 || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; N];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used)]
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use serde_json::Value;

    use super::{accepts, hex, message};
    use crate::identity::UPDATE_PUBLIC_KEYS;
    use crate::update::{Os, UpdateBlock};

    /// 시험 안에서 만든 키쌍 — (키, 공개 키의 16진).
    pub(crate) fn pair(seed: u8) -> (Ed25519KeyPair, String) {
        let k = Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap();
        let public = text(k.public_key().as_ref());
        (k, public)
    }

    pub(crate) fn text(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub(crate) fn sign(b: &mut UpdateBlock, k: &Ed25519KeyPair) {
        let m = message(b).unwrap();
        b.signatures.push(text(k.sign(m.as_bytes()).as_ref()));
    }

    fn block() -> UpdateBlock {
        UpdateBlock {
            os: Os::Mac,
            version: "0.9.0".into(),
            file: "OpenMake-Code-0.9.0-arm64.dmg".into(),
            sha256: "ab".repeat(32),
            size: Some(7),
            signatures: vec![],
        }
    }

    #[test]
    fn without_a_key_nothing_is_required() {
        let mut b = block();
        b.size = None;
        assert!(accepts(&b, &[]));
        b.signatures = vec!["junk".into()];
        assert!(accepts(&b, &[]));
    }

    #[test]
    fn with_a_key_only_its_signature_over_every_field_counts() {
        let ((k, public), (other, other_public)) = (pair(1), pair(2));
        let keys = [public.as_str()];
        assert!(!accepts(&block(), &keys), "서명 없음");
        let mut b = block();
        sign(&mut b, &other);
        assert!(!accepts(&b, &keys), "다른 키");
        // 키를 바꾸는 동안 — 서명도 키도 여럿이고 하나만 맞으면 된다.
        assert!(accepts(&b, &[&public, &other_public]));
        sign(&mut b, &k);
        assert!(accepts(&b, &keys));
        assert!(accepts(&b, &[&public.to_uppercase()]));
        // 읽을 수 없는 키만 있어도 검증이 꺼지지 않는다.
        for bad in ["", "00", &format!("{public}00"), &"zz".repeat(32)] {
            assert!(!accepts(&b, &[bad]), "{bad}");
        }
        type Change = fn(&mut UpdateBlock);
        let changes: [(&str, Change); 7] = [
            ("판", |b| b.version = "0.9.1".into()),
            ("OS", |b| b.os = Os::Windows),
            ("이름", |b| {
                b.file = "OpenMake-Code-0.9.1-arm64.dmg".into()
            }),
            ("sha256", |b| b.sha256 = "ac".repeat(32)),
            ("크기", |b| b.size = Some(8)),
            ("크기 없음", |b| b.size = None),
            ("서명", |b| {
                for s in &mut b.signatures {
                    s.truncate(126);
                }
            }),
        ];
        for (what, change) in changes {
            let mut c = b.clone();
            change(&mut c);
            assert!(!accepts(&c, &keys), "{what}");
        }
    }

    /// `tools/release.test.mjs` 와 같은 파일을 본다 — 서명하는 쪽과 보는 쪽의 바이트가 같다.
    #[test]
    fn the_release_tool_signs_the_same_bytes() {
        let v: Value =
            serde_json::from_str(include_str!("../tests/update-signature.json")).unwrap();
        let s = |k: &str| v[k].as_str().unwrap().to_owned();
        let k = Ed25519KeyPair::from_seed_unchecked(&hex::<32>(&s("seed")).unwrap()).unwrap();
        assert_eq!(text(k.public_key().as_ref()), s("publicKey"));
        for c in v["cases"].as_array().unwrap() {
            let s = |k: &str| c[k].as_str().unwrap().to_owned();
            let mut b = UpdateBlock {
                os: if c["os"] == "macos" {
                    Os::Mac
                } else {
                    Os::Windows
                },
                version: s("version"),
                file: s("file"),
                sha256: s("sha256"),
                size: c["size"].as_u64(),
                signatures: vec![],
            };
            assert_eq!(message(&b).unwrap(), s("message"));
            sign(&mut b, &k);
            assert_eq!(b.signatures, [s("signature")]);
            assert!(accepts(&b, &[&text(k.public_key().as_ref())]));
        }
    }

    /// 잘못 붙여 넣은 키로 릴리스하면 그 판은 아무 업데이트도 받지 못한다. 저장소에 개인 키가 있는 시험 키도 안 된다.
    #[test]
    fn the_embedded_keys_are_usable() {
        let v: Value =
            serde_json::from_str(include_str!("../tests/update-signature.json")).unwrap();
        assert!(
            !UPDATE_PUBLIC_KEYS.is_empty(),
            "비면 서명 확인이 조용히 꺼진다"
        );
        for k in UPDATE_PUBLIC_KEYS {
            assert!(hex::<32>(k).is_some(), "{k}");
            assert!(!k.eq_ignore_ascii_case(v["publicKey"].as_str().unwrap()));
        }
    }
}
