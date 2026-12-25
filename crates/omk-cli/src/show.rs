//! `show` — 서버에 남은 작업 기록을 다시 본다. 실행도 연결도 없다.

use omk_api::types::{SubagentStep, SubagentTrace, Task, TaskStep};
use omk_bridge_conn::js_string;

use crate::context::{Context, Stop};
use crate::out;
use crate::text::{head16, len16, one_line, percent, short_id, when};

pub(crate) async fn show(ctx: &Context, id: &str, steps: bool, diff: bool) -> Result<u8, Stop> {
    let api = ctx.require_config()?.client()?;
    let task = api.get_task(id).await?.task;
    // 기록을 못 읽어도 작업은 보인다.
    let log = api
        .list_steps(id)
        .await
        .map(|l| l.steps)
        .unwrap_or_default();
    let diffs: Vec<&TaskStep> = log.iter().filter(|s| s.step_type == "diff").collect();
    summary(&task, &log, diffs.len());
    if steps {
        out::say("\n\x1b[1m진행 기록\x1b[0m");
        let lines: Vec<String> = log.iter().filter_map(step_line).collect();
        out::say(&if lines.is_empty() {
            "  (표시할 기록 없음)".to_owned()
        } else {
            lines.join("\n")
        });
        subagents(&api.list_subagents(id).await.unwrap_or_default());
    }
    if diff {
        out::say("\n\x1b[1m변경분\x1b[0m");
        out::say(&if diffs.is_empty() {
            "  (변경분 없음 — worktree 격리가 없었거나 변경이 없었다)".to_owned()
        } else {
            diffs
                .iter()
                .map(|d| d.content.as_deref().unwrap_or(""))
                .collect::<Vec<_>>()
                .join("\n")
        });
    }
    if !steps && !diff && !log.is_empty() {
        out::say("\n\x1b[2m--steps 로 진행 기록, --diff 로 변경분을 볼 수 있습니다.\x1b[0m");
    }
    Ok(0)
}

fn some(s: Option<&String>) -> Option<&str> {
    s.map(String::as_str).filter(|s| !s.is_empty())
}

fn summary(task: &Task, log: &[TaskStep], diffs: usize) {
    let tone = match task.status.as_str() {
        "completed" => "\x1b[32m",
        "running" => "\x1b[36m",
        _ => "\x1b[31m",
    };
    out::say(&format!(
        "\x1b[1m{}\x1b[0m  {tone}{}\x1b[0m {}%  {}",
        short_id(&task.id),
        task.status,
        percent(task.progress),
        when(task.created_at.as_deref())
    ));
    if let Some(g) = some(task.goal.as_ref()) {
        let g = one_line(g);
        let len = len16(&g);
        out::say(&if len > 200 {
            format!("목표: {}… ({len}자)", head16(&g, 200))
        } else {
            format!("목표: {g}")
        });
    }
    if let Some(f) = some(task.folder_rel.as_ref()) {
        out::say(&format!("폴더: {f}"));
    }
    if task.executor.as_deref() == Some("local") {
        out::say(&format!("브랜치: omk-task/{}", head16(&task.id, 8)));
    }
    let count = |kind: &str| log.iter().filter(|s| s.step_type == kind).count();
    let mut line = format!(
        "\x1b[2m스텝 {}개 · 도구 호출 {}회",
        log.len(),
        count("assistant_tool_call")
    );
    match count("retry") {
        0 => {}
        n => line.push_str(&format!(" · 재시도 {n}회")),
    }
    if diffs > 0 {
        line.push_str(&format!(" · diff {diffs}건"));
    }
    out::say(&format!("{line}\x1b[0m"));
    if let Some(r) = some(task.result.as_ref()) {
        out::say(&format!("\n\x1b[1m결과\x1b[0m\n{r}"));
    }
    // 완료인데 오류가 남은 옛 행은 실패처럼 보이지 않게 흐리게 적는다.
    if let Some(e) = some(task.error.as_ref()) {
        out::say(&if task.status == "completed" {
            format!("\n\x1b[2m(이전 시도 사유: {e})\x1b[0m")
        } else {
            format!("\n\x1b[31m오류: {e}\x1b[0m")
        });
    }
}

/// 스텝 요약 한 줄 — 도구 호출·계획·diff 는 따로 세거나 낸다(`None`). 모르는 종류도 넘긴다.
fn step_line(s: &TaskStep) -> Option<String> {
    let c = one_line(s.content.as_deref().unwrap_or(""));
    let c = js_string::trim(&c);
    Some(match s.step_type.as_str() {
        "tool_result" if c.is_empty() => return None,
        "tool_result" => format!(
            "  {}: {}",
            s.tool_name.as_deref().unwrap_or("tool"),
            head16(c, 100)
        ),
        "judge" => format!("  \x1b[35m판정\x1b[0m: {}", head16(c, 140)),
        "retry" => format!("  \x1b[33m재시도\x1b[0m: {}", head16(c, 100)),
        "hitl_degrade" => "  \x1b[33m승인 무응답 강등\x1b[0m".to_owned(),
        "deliver_first" => {
            format!("  \x1b[33m산출물부터 만들기\x1b[0m: {}", head16(c, 140))
        }
        "final_turn" => format!("  \x1b[33m마무리\x1b[0m: {}", head16(c, 140)),
        "steering" => format!("  \x1b[36m지시 추가\x1b[0m: {}", head16(c, 100)),
        "artifact" => format!("  \x1b[32m아티팩트\x1b[0m: {}", head16(c, 100)),
        _ => return None,
    })
}

/// 서브에이전트 활동 — 부모 기록에는 결과만 남아 따로 보인다.
fn subagents(traces: &[SubagentTrace]) {
    if traces.is_empty() {
        return;
    }
    out::say(&format!(
        "\n\x1b[1m서브에이전트 활동\x1b[0m ({}건)",
        traces.len()
    ));
    for t in traces {
        let head = if t.origin == "spawn_agents" {
            format!("병렬 서브 #{}", t.sub_index + 1)
        } else {
            "전문가 위임".to_owned()
        };
        let label = some(t.label.as_ref()).map_or(String::new(), |l| format!(" · {l}"));
        out::say(&format!(
            "  \x1b[36m{head}\x1b[0m{label} ({}단계)",
            t.steps.len()
        ));
        for s in &t.steps {
            out::say(&subagent_line(s));
        }
    }
}

fn subagent_line(s: &SubagentStep) -> String {
    let tone = match s.step_type.as_str() {
        "error" => "\x1b[31m",
        "final" => "\x1b[32m",
        _ => "\x1b[2m",
    };
    format!(
        "    {tone}{}\x1b[0m: {}",
        s.tool.as_ref().unwrap_or(&s.step_type),
        head16(&one_line(s.content.as_deref().unwrap_or("")), 120)
    )
}
