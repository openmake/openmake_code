//! suite `exec-cache` — 연결 폴더마다의 전용 캐시 자리와 도구에 알려 주는 환경변수.
// 경로를 POSIX 표기로 적는다 — Windows 에는 전용 캐시를 쓰는 샌드박스가 없다.
#![cfg(unix)]

use std::collections::BTreeMap;

use omk_bridge_core::exec_cache;
use serde_json::json;

use super::{each_case, load};

#[test]
fn exec_cache() {
    let doc = load("exec-cache");
    each_case(&doc, "exec-cache", "base", |ctx, i, e| {
        let got = exec_cache::base(i["home"].as_str().unwrap(), i["override"].as_str());
        assert_eq!(got, e.as_str().unwrap(), "{ctx}");
    });
    each_case(&doc, "exec-cache", "dir", |ctx, i, e| {
        let got = exec_cache::dir(i["base"].as_str().unwrap(), i["root"].as_str().unwrap());
        assert_eq!(got, e.as_str().unwrap(), "{ctx}");
    });
    each_case(&doc, "exec-cache", "env", |ctx, i, e| {
        let got: BTreeMap<_, _> = exec_cache::env(i["dir"].as_str().unwrap())
            .into_iter()
            .collect();
        assert_eq!(&json!(got), e, "{ctx}");
    });
}
