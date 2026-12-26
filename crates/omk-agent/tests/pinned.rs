//! 서버 저장소와 함께 바꾸는 고정 자산 넷이 그대로인지 본다 — 한 글자라도 바뀌면 실패한다.

use omk_bridge_conn::sha256_hex;

/// 줄 끝을 `\n` 으로 맞춘다 — Windows 에서 받은 사본(`\r\n`)도 같은 값이어야 한다.
fn normalized(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'\r' && bytes.get(at + 1) == Some(&b'\n') {
            at += 1;
        }
        out.push(bytes[at]);
        at += 1;
    }
    out
}

#[test]
fn the_four_pinned_files_are_untouched() {
    let files: [(&str, &[u8], &str); 4] = [
        (
            "spec.rs",
            include_bytes!("../src/spec.rs"),
            "eeba6fea9f32d31068bef87961cf2836e3050041db4c85832cd18de659008dca",
        ),
        (
            "prompt.md",
            include_bytes!("../src/prompt.md"),
            "e8819d5378eae968119eafbbc6f6d547f041d30ce99c46d0429d5e02c1f27abd",
        ),
        (
            "plan.md",
            include_bytes!("../src/plan.md"),
            "25a6cb5f02f0e53804182a730bd96e56f6e7086137ef3060c398e2e996cd3cc9",
        ),
        (
            "guidance.rs",
            include_bytes!("../src/guidance.rs"),
            "36dd41f5447a3d3919342f092b86673a14afe245ef46fa93421dbd010e57e39e",
        ),
    ];
    for (name, bytes, want) in files {
        assert_eq!(
            sha256_hex(&normalized(bytes)),
            want,
            "{name} — 서버 저장소와 함께 바꾸는 파일이다"
        );
    }
}

#[test]
fn a_crlf_copy_has_the_same_hash() {
    let bytes = normalized(include_bytes!("../src/spec.rs"));
    let mut crlf = Vec::with_capacity(bytes.len());
    for b in &bytes {
        if *b == b'\n' {
            crlf.push(b'\r');
        }
        crlf.push(*b);
    }
    assert_eq!(sha256_hex(&normalized(&crlf)), sha256_hex(&bytes));
}
