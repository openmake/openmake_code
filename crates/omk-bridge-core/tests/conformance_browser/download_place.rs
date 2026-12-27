//! suite `browser-download-place` — `place_download(root, {root, dirs: []}, name, staged)` 결과와 호출 뒤 `{{TMP}}` 전체.

use omk_bridge_core::browser::download_place::{PlaceError, place_download};
use omk_bridge_core::closed::Closed;
use omk_bridge_core::git_trust::GitGuard;
use serde_json::{Value, json};

use super::{cases, groups, load};
use crate::support::TmpDir;
use crate::support::browser_fs::{apply_fs_setup, fill, fill_str, runnable, walk};

const SUITE: &str = "browser-download-place";
/// 이 OS 에서 뺀 사례와 이유 — Windows 는 41건 중 39건을 돈다.
const SKIPS: &[(&str, &str)] = if cfg!(windows) {
    &[
        (
            "trailing-dot-collide",
            "Win32 경로는 이름 끝의 점을 뗀다 — `a.` 라는 파일을 만들 수 없다",
        ),
        (
            "spaces-name",
            "Win32 경로는 이름 끝의 공백을 뗀다 — 공백뿐인 이름은 폴더 자신이다",
        ),
    ]
} else {
    &[]
};

/// 너무 긴 이름의 오류 — Windows 는 잘못된 이름(`ERROR_INVALID_NAME`)으로 답하고 libuv(TS)는 그것을 `ENOENT` 로 옮긴다.
fn os_error(mut want: Value) -> Value {
    if cfg!(windows)
        && let Some(e) = want["failed"].as_str()
    {
        want["failed"] = json!(e.replace(
            "ENAMETOOLONG: name too long",
            "ENOENT: no such file or directory"
        ));
    }
    want
}

#[test]
fn download_place_suite() {
    let doc = load(SUITE);
    // 묶음은 `cases` 하나 — 표(`spec`)에 묶음을 더하면 여기서 실패한다(조용히 건너뛰지 않는다)
    assert_eq!(groups(SUITE), ["cases"]);
    let mut failed = Vec::new();
    for (ctx, c) in runnable(cases(&doc, SUITE, "cases"), SKIPS) {
        let tmp = TmpDir::new();
        for d in ["root", "staging", "outside"] {
            std::fs::create_dir_all(tmp.join(d)).unwrap();
        }
        apply_fs_setup(&tmp, &c["setup"]);
        let staged = fill_str("{{TMP}}/staging/guid-1", &tmp);
        if let Some(content) = c["input"]["staged"].as_str() {
            std::fs::write(&staged, content).unwrap();
        }
        let root = fill_str("{{TMP}}/root", &tmp);
        let guard = GitGuard {
            root: root.clone(),
            dirs: vec![],
        };
        let got: Value = match place_download(
            &root,
            &guard,
            &Closed::default(),
            c["input"]["name"].as_str().unwrap(),
            &staged,
        ) {
            Ok(saved) => json!({"savedAs": saved}),
            Err(PlaceError::Rejected(e)) => json!({"rejected": e}),
            Err(PlaceError::Failed(e)) => json!({"failed": e}),
        };
        let want = os_error(fill(&c["expect"], &tmp));
        if got != want {
            failed.push(format!("{ctx}: 기대 {want} 실제 {got}"));
        }
        let after = walk(&tmp);
        if after != c["after"] {
            failed.push(format!("{ctx}/after: 기대 {} 실제 {after}", c["after"]));
        }
    }
    assert!(
        failed.is_empty(),
        "{}건 실패:\n{}",
        failed.len(),
        failed.join("\n")
    );
}
