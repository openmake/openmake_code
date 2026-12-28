//! `share` — 작업 결과를 읽기 전용 링크로 공유한다. 게시는 해제할 수 있어도 이미 본 사람은 되돌릴 수 없다 — 늘 미리보기를 먼저 보이고,
//! 터미널이면 y/N 을 묻고 아니면 `--yes` 를 요구한다.

use omk_api::ApiClient;
use omk_api::types::{ShareDocument, ShareState};
use omk_bridge_host::visible;

use crate::context::{Context, Login, Stop, fail};
use crate::text::len16;
use crate::tty::{self, Terminal, Tty};
use crate::{api, out};

/// 미리보기에 보이는 기록 수.
const PREVIEW_STEPS: usize = 20;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ShareOptions {
    pub(crate) link: bool,
    pub(crate) steps: bool,
    pub(crate) diff: bool,
    pub(crate) artifacts: bool,
    pub(crate) off: bool,
    pub(crate) preview_only: bool,
    pub(crate) open_artifacts: bool,
    pub(crate) republish: bool,
    pub(crate) yes: bool,
}

pub(crate) async fn share(
    ctx: &Context,
    tty: &Tty,
    id: &str,
    o: &ShareOptions,
) -> Result<u8, Stop> {
    let cfg = ctx.require_config()?;
    let api = cfg.client()?;
    if o.off {
        out::say(if api.unshare(id).await? {
            "\x1b[32m✓ 공유를 해제했습니다 — 링크는 더 이상 열리지 않습니다.\x1b[0m"
        } else {
            "공유 중이 아닙니다."
        });
        return Ok(0);
    }
    let current = api.get_share(id).await.unwrap_or(None);
    if o.open_artifacts {
        let Some(s) = current else {
            return Err(fail(
                "공유 중이 아닙니다 — 먼저 `openmake-code share <taskId>` 로 게시하세요.",
            ));
        };
        return open_artifacts(&api, &s).await;
    }
    if let Some(s) = &current
        && !o.preview_only
        && !o.republish
    {
        // 다시 게시하면 내용이 바뀐다 — 링크만 다시 보인다.
        out::say(&format!(
            "\x1b[32m이미 공유 중\x1b[0m ({}{})",
            s.visibility,
            if s.include_diff { ", diff 포함" } else { "" }
        ));
        out::say(&format!("  {}{}", cfg.server_url, s.path));
        out::say(
            "\x1b[2m산출물 열람: `--open` · 최신 내용으로 다시 게시: `--republish` · 해제: `--off`\x1b[0m",
        );
        return Ok(0);
    }
    let doc = api.preview_share(id, o.steps, o.diff, o.artifacts).await?;
    preview(&doc);
    if o.preview_only {
        out::say("\x1b[2m(미리보기만 — 게시되지 않았습니다)\x1b[0m");
        return Ok(0);
    }
    let again = current.filter(|_| o.republish);
    if again.is_some() {
        out::say("\x1b[2m재게시 — 기존 링크는 그대로 유지되고 내용만 갱신됩니다.\x1b[0m");
    }
    let visibility = match again {
        _ if o.link => "link".to_owned(),
        Some(s) => s.visibility,
        None => "authenticated".to_owned(),
    };
    // 문구는 옵션이 아니라 정해진 공개 범위에서 뽑는다 — 공개 링크를 다시 내면서 "로그인 사용자"라고 말하지 않게.
    let scope = if visibility == "link" {
        "링크를 아는 누구나(로그인 불필요)"
    } else {
        "이 서버에 로그인한 사용자"
    };
    if !o.yes {
        if !tty::interactive() {
            return Err(fail(&format!(
                "\n비대화형에서는 --yes 가 필요합니다 (공개 범위: {scope})."
            )));
        }
        let line = format!("\n위 내용을 {scope}에게 공개합니다. 게시할까요? (y/N): ");
        let a = tty.dialog().await.ask(&line).await.unwrap_or_default();
        if !matches!(a.to_lowercase().as_str(), "y" | "yes") {
            out::say("취소했습니다.");
            return Ok(0);
        }
    }
    let r = api
        .publish_share(id, &visibility, o.steps, o.diff, o.artifacts)
        .await?;
    out::say(&format!("\x1b[32m✓ 공유됨\x1b[0m ({scope})"));
    out::say(&format!("  {}{}", cfg.server_url, r.path));
    if !doc.artifacts.is_empty() {
        out::say(&format!(
            "\x1b[2m산출물 {}건 열람 URL: openmake-code share {id} --open\x1b[0m",
            doc.artifacts.len()
        ));
    }
    out::say(&format!(
        "\x1b[2m해제: openmake-code share {id} --off\x1b[0m"
    ));
    Ok(0)
}

fn body(b: Option<&String>) -> Option<usize> {
    b.filter(|b| !b.is_empty()).map(|b| len16(b))
}

async fn open_artifacts(api: &ApiClient, s: &ShareState) -> Result<u8, Stop> {
    let token = s.share_token.as_deref();
    let doc = api.get_shared_task(&s.share_id, token).await?.document;
    if doc.artifacts.is_empty() {
        out::say("산출물이 없습니다.");
        return Ok(0);
    }
    out::say("\x1b[1m산출물 열람 URL\x1b[0m \x1b[2m(발급 토큰은 유효기간이 있습니다)\x1b[0m");
    for (i, a) in (0u32..).zip(&doc.artifacts) {
        let (title, kind) = (&a.title, &a.kind);
        // 뷰어가 없으면(뷰어 기능 꺼짐·본문 없음) 공유 페이지의 본문을 안내한다.
        if a.viewer_id.as_ref().is_none_or(String::is_empty) {
            let there = body(a.body.as_ref())
                .map_or(String::new(), |n| format!(", 본문 {n}자는 공유 페이지에서"));
            out::say(&format!(
                "  {i}. {title} \x1b[2m({kind} — 뷰어 없음{there})\x1b[0m"
            ));
            continue;
        }
        out::say(
            &match api.open_shared_artifact(&s.share_id, i, token).await {
                Ok(l) => format!("  {i}. {title} \x1b[2m({kind})\x1b[0m\n     {}", l.url),
                Err(e) => format!(
                    "  {i}. {title} \x1b[31m— URL 발급 실패: {}\x1b[0m",
                    api::reason(&e)
                ),
            },
        );
    }
    Ok(0)
}

/// 무엇이 공개되는지를 게시 전에 그대로 보인다.
/// 게시할지 이 글을 보고 정한다 — `visible` 을 거쳐 찍는다.
fn preview(doc: &ShareDocument) {
    out::say("\x1b[1m─ 공개될 내용 ─────────────────────────\x1b[0m");
    let s = &doc.summary;
    let mut line = format!(
        "상태: {} · 턴 {} · 도구 호출 {}회",
        visible::line(&doc.status),
        s.turns,
        s.tool_calls
    );
    if s.retries != 0 {
        line.push_str(&format!(" · 재시도 {}회", s.retries));
    }
    if s.diffs != 0 {
        line.push_str(&format!(" · diff {}건", s.diffs));
    }
    out::say(&line);
    if !doc.goal.is_empty() {
        out::say(&format!(
            "\n\x1b[1m목표\x1b[0m\n{}",
            visible::text(&doc.goal)
        ));
    }
    if !doc.result.is_empty() {
        out::say(&format!(
            "\n\x1b[1m결과\x1b[0m\n{}",
            visible::text(&doc.result)
        ));
    }
    if !doc.steps.is_empty() {
        out::say(&format!(
            "\n\x1b[1m진행 기록\x1b[0m ({}건)",
            doc.steps.len()
        ));
        for st in doc.steps.iter().take(PREVIEW_STEPS) {
            out::say(&format!(
                "  \x1b[2m{}\x1b[0m {}: {}",
                st.n,
                visible::line(st.tool.as_ref().unwrap_or(&st.step_type)),
                visible::text(&st.text)
            ));
        }
        if doc.steps.len() > PREVIEW_STEPS {
            out::say(&format!(
                "  \x1b[2m… 외 {}건\x1b[0m",
                doc.steps.len() - PREVIEW_STEPS
            ));
        }
    }
    if !doc.artifacts.is_empty() {
        out::say(&format!(
            "\n\x1b[1m산출물\x1b[0m ({}건)",
            doc.artifacts.len()
        ));
        for a in &doc.artifacts {
            let what =
                body(a.body.as_ref()).map_or("본문 제외".to_owned(), |n| format!("본문 {n}자"));
            out::say(&format!(
                "  {} \x1b[2m({}, {what})\x1b[0m",
                visible::line(&a.title),
                visible::line(&a.kind)
            ));
        }
    }
    if !doc.diffs.is_empty() {
        out::say(&format!(
            "\n\x1b[1m변경분\x1b[0m {}건 ({}자)",
            doc.diffs.len(),
            doc.diffs.iter().map(|d| len16(d)).sum::<usize>()
        ));
    }
    out::say("\x1b[1m──────────────────────────────────────\x1b[0m");
    out::say(
        "\x1b[2m경로·자격증명은 자동 정화되지만 완전하지 않습니다 — 위 내용을 직접 확인하세요.\x1b[0m",
    );
}
