//! ReDoS 가두기(D-62) — grep 판정은 한도를 둔 엔진(regress 사본, `vendor/regress/OMK-PATCHES.md`)으로 돌아
//! 한 줄 안에서도 시간 예산(잘림)과 역추적 스택 상한(요청 오류)에 멈춘다. 그래서 code_nav 전용 관문(2칸)의 스레드가
//! 묶인 채 남지 않는다 — 실제 예산은 관문 시간 제한의 4/5 이하라(D-3) 판정 스레드는 관문보다 먼저 예산 시각에 칸을 돌려준다.
//! 시나리오마다 판정이 예산 동안 CPU 코어 하나를 쓰므로 시간 단언이 서로 끼어들지 않게 한 테스트 안에서 차례로 돈다.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use omk_bridge_core::core::{BridgeCore, BridgeCoreOptions, ToolTimeouts};
use omk_bridge_core::msg::BridgeMsg;
use serde_json::{Value, json};
use support::TmpDir;

/// 관문 시간 제한 `gate_ms`, code_nav 예산 `budget_ms` 인 코어.
fn core(folder: &str, gate_ms: u64, budget_ms: u64) -> BridgeCore {
    BridgeCore::new(BridgeCoreOptions {
        folder: folder.to_owned(),
        fs_timeout_ms: gate_ms,
        on_task_end: None,
    })
    .unwrap()
    .with_tool_timeouts(ToolTimeouts {
        code_nav_ms: budget_ms,
        diag_ms: 15_000,
    })
}

fn grep(pattern: &str) -> BridgeMsg {
    BridgeMsg::from_json(&json!({"kind": "code_nav", "op": "grep", "pattern": pattern}))
}

fn send(rt: &tokio::runtime::Runtime, c: &BridgeCore, m: &BridgeMsg) -> Value {
    rt.block_on(c.handle_exec(m)).to_json()
}

/// 끝나지 않는 판정(`a`×40+`!` 대 `(a+)+$`)과 정상 줄이 든 폴더.
fn evil_folder(tmp: &TmpDir) -> String {
    let dir = tmp.join("evil");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(tmp.join("evil/evil.txt"), format!("{}!\n", "a".repeat(40))).unwrap();
    std::fs::write(tmp.join("evil/hello.txt"), "world\n").unwrap();
    dir
}

fn world() -> Value {
    json!({"ok": true, "codeNav": {"matches": ["hello.txt:1:world"], "truncated": false}})
}

/// ① 예산 300ms(관문 15초): 끝나지 않는 판정은 예산에서 잘림으로 답한다. 세 번 연달아 보낸 뒤에도 칸이 돌아와
/// 같은 폴더의 정상 grep 이 매치를 돌려준다.
fn endless_match_stops_at_budget_and_returns_the_permit() {
    let tmp = TmpDir::new();
    let c = core(&evil_folder(&tmp), 15_000, 300);
    let rt = support::runtime();
    for _ in 0..3 {
        let t = Instant::now();
        assert_eq!(
            send(&rt, &c, &grep("(a+)+$")),
            json!({"ok": true, "codeNav": {"matches": [], "truncated": true}})
        );
        assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    }
    assert_eq!(send(&rt, &c, &grep("world")), world());
}

/// ② 역추적 스택 상한: 깊은 중첩은 요청 오류로 곧바로 답하고, 뒤이은 정상 grep 은 그대로다.
fn deep_nesting_is_a_request_error() {
    let tmp = TmpDir::new();
    let c = core(&evil_folder(&tmp), 15_000, 15_000);
    let rt = support::runtime();
    let t = Instant::now();
    assert_eq!(
        send(&rt, &c, &grep("((a?){9999}){9999}")),
        json!({
            "ok": false,
            "error": "정규식 판정이 너무 깊어 중단했습니다 (역추적 한도 초과) — 패턴을 단순하게 바꾸세요"
        })
    );
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    assert_eq!(send(&rt, &c, &grep("world")), world());
}

/// ③ 관문 3초·설정 예산 12초: 실제 예산은 관문의 4/5(2.4초)로 묶인다(설계 2026-11-15 D-3) — 끝나지 않는 판정 둘은
/// 관문 오류가 아니라 잘림(`truncated`)으로 관문보다 먼저 답하고, 두 칸이 풀려 뒤이은 동시 두 요청이 정상이다.
/// (옛 성질 "관문이 먼저 답해도 스레드는 예산에 풀린다"는 예산 > 관문을 공개 API 로 만들 수 없어 닿지 않게 됐다.)
fn budget_answers_before_gate_and_frees_both_permits() {
    let tmp = TmpDir::new();
    let c = Arc::new(core(&evil_folder(&tmp), 3_000, 12_000));
    let rt = support::runtime();
    let cut = json!({"ok": true, "codeNav": {"matches": [], "truncated": true}});
    // 같은 요청 둘을 동시에 보내고 두 답을 받는다.
    let pair = |pattern: &str| {
        let m = grep(pattern);
        rt.block_on(async {
            let one = |c: Arc<BridgeCore>, m: BridgeMsg| {
                tokio::spawn(async move { c.handle_exec(&m).await.to_json() })
            };
            let (a, b) = (one(Arc::clone(&c), m.clone()), one(Arc::clone(&c), m));
            (a.await.unwrap(), b.await.unwrap())
        })
    };
    // 두 칸을 모두 끝나지 않는 판정으로 — 예산에 잘려 답한다(관문이 먼저였다면 시간 초과 오류다). 둘의 사이가 0.6초라 바쁜 기계에서도
    // 차례가 바뀌지 않는다.
    assert_eq!(pair("(a+)+$"), (cut.clone(), cut));
    // 묶인 스레드가 남았다면 두 요청 모두 관문 시간 초과다.
    assert_eq!(pair("world"), (world(), world()));
}

/// ④ 관문 자리를 기다린 시간도 예산에 든다(D-63). 두 칸을 끝나지 않는 판정으로 예산(1.5초)까지 묶어 두고 200ms 뒤에 같은 요청을 하나 더 보낸다.
/// 기다린 시간을 세면 보낸 때부터 1.5초쯤에, 세지 않으면 칸을 얻은 때부터 다시 세어 2.8초쯤에 잘린다.
fn waiting_for_a_permit_counts_toward_the_budget() {
    let tmp = TmpDir::new();
    let c = Arc::new(core(&evil_folder(&tmp), 15_000, 1_500));
    let rt = support::runtime();
    let (got, took) = rt.block_on(async {
        let endless = |c: Arc<BridgeCore>| {
            tokio::spawn(async move { c.handle_exec(&grep("(a+)+$")).await.to_json() })
        };
        let blockers = [endless(Arc::clone(&c)), endless(Arc::clone(&c))];
        // 막는 둘이 폴더를 확인하고 칸을 잡을 시간.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let t = Instant::now();
        let got = endless(c).await.unwrap();
        let took = t.elapsed();
        for b in blockers {
            b.await.unwrap();
        }
        (got, took)
    });
    assert_eq!(
        got,
        json!({"ok": true, "codeNav": {"matches": [], "truncated": true}})
    );
    assert!(took < Duration::from_millis(2_300), "{took:?}");
}

#[test]
fn code_nav_gate_contains_slow_matches() {
    waiting_for_a_permit_counts_toward_the_budget();
    endless_match_stops_at_budget_and_returns_the_permit();
    deep_nesting_is_a_request_error();
    budget_answers_before_gate_and_frees_both_permits();
}
