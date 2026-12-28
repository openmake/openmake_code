//! `tasks` — 이 폴더(기기 id 가 폴더별이다)에서 만든 작업 목록.

use omk_api::types::Task;

use crate::context::{self, Context, Login, Stop};
use crate::out;
use crate::run::is_live;
use crate::text::{head16, one_line, pad_end, pad_start, percent, when};

pub(crate) async fn tasks(ctx: &Context, all: bool, dir: &str) -> Result<u8, Stop> {
    let cfg = ctx.require_config()?;
    let folder = context::resolve(dir)?;
    let device = ctx.device_id_for(&folder)?;
    let real = context::realpath(&folder)?;
    let list = cfg.client()?.list_tasks(Some(&device), None).await?.tasks;
    // 완료는 --all 일 때만 — 실패·취소는 재개 후보라 늘 보인다.
    let rows: Vec<&Task> = list
        .iter()
        .filter(|t| all || t.status != "completed")
        .collect();
    if rows.is_empty() {
        out::say(&if all {
            format!("이 폴더({real})의 로컬 작업이 없습니다.")
        } else {
            format!(
                "이 폴더({real})에 미종료·재개 가능한 로컬 작업이 없습니다. (`--all` 로 종료 작업 포함, 다른 폴더는 `--dir`)"
            )
        });
        return Ok(0);
    }
    out::say(&format!(
        "이 폴더({real}, 디바이스 {}…)의 로컬 작업 {}건{}:",
        head16(&device, 8),
        rows.len(),
        if all {
            ""
        } else {
            " — 종료 작업은 --all"
        }
    ));
    for t in rows {
        out::say(&row(t));
        if let Some(g) = t.goal.as_deref().filter(|g| !g.is_empty()) {
            out::say(&format!("             {}", head16(&one_line(g), 60)));
        }
    }
    Ok(0)
}

fn row(t: &Task) -> String {
    let flag = if t.resumable == Some(true) {
        " \x1b[32m[resume 가능]\x1b[0m"
    } else if is_live(&t.status) {
        " \x1b[36m[진행 중]\x1b[0m"
    } else {
        ""
    };
    let folder = match t.folder_rel.as_deref() {
        Some(f) if !f.is_empty() => format!(" · 폴더 {f}"),
        _ => String::new(),
    };
    // `show`·`resume`·`share` 는 전체 ID 로만 찾는다 — 옮겨 적을 수 있게 줄이지 않고, 좁은 터미널에서도 끊기지 않게 맨 앞에 둔다.
    format!(
        "  {} {} {}%  {}  omk-task/{}{folder}{flag}",
        pad_end(&t.id, 10),
        pad_end(&t.status, 9),
        pad_start(&percent(t.progress), 3),
        when(t.created_at.as_deref()),
        head16(&t.id, 8)
    )
}
