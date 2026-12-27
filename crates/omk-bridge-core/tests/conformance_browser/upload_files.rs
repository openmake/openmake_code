//! suite `browser-upload-files` — `resolve_upload_files(base, files)`, 상한은 기본값.

use omk_bridge_core::browser::constants::BROWSER_UPLOAD_MAX_FILE_BYTES;
use omk_bridge_core::browser::upload_files::resolve_upload_files;
use omk_bridge_core::closed::Closed;
use serde_json::{Value, json};

use super::{cases, groups, load};
use crate::support::TmpDir;
use crate::support::browser_fs::{apply_fs_setup, fill, fill_str, os_path};

const SUITE: &str = "browser-upload-files";
const ESCAPE: &str = "심링크 스코프 탈출 거부: ";

/// 이 문구의 경로는 받은 이름이 아니라 코어가 이 OS 의 구분자로 다시 이은 것이다(TS `segments.join(path.sep)`).
fn os_escape(mut want: Value) -> Value {
    if let Some(rel) = want["error"].as_str().and_then(|e| e.strip_prefix(ESCAPE)) {
        want["error"] = json!(format!("{ESCAPE}{}", os_path(rel)));
    }
    want
}

#[test]
fn upload_files_suite() {
    let doc = load(SUITE);
    // 묶음은 `cases` 하나 — 표(`spec`)에 묶음을 더하면 여기서 실패한다(조용히 건너뛰지 않는다)
    assert_eq!(groups(SUITE), ["cases"]);
    let mut failed = Vec::new();
    for (ctx, c) in cases(&doc, SUITE, "cases") {
        let tmp = TmpDir::new();
        apply_fs_setup(&tmp, &doc["baseSetup"]);
        apply_fs_setup(&tmp, &c["setup"]);
        let i = &c["input"];
        let base = fill_str(i["base"].as_str().unwrap(), &tmp);
        let got: Value = match resolve_upload_files(
            &base,
            Some(&i["files"]),
            BROWSER_UPLOAD_MAX_FILE_BYTES,
            &Closed::default(),
        ) {
            Ok(paths) => json!({"paths": paths}),
            Err(e) => json!({"error": e}),
        };
        let want = os_escape(fill(&c["expect"], &tmp));
        if got != want {
            failed.push(format!("{ctx}: 기대 {want} 실제 {got}"));
        }
    }
    assert!(
        failed.is_empty(),
        "{}건 실패:\n{}",
        failed.len(),
        failed.join("\n")
    );
}
