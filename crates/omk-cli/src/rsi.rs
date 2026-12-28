//! `agent rsi` — 자기개선(RSI)에 무엇을 켰고 지금 무엇이 쌓이고 들어가는지. 서버에 묻지 않고 이 PC 에 있는 것만 본다.

use omk_bridge_host::visible;
use time::OffsetDateTime;

use crate::context::{self, Context, Stop};
use crate::guidance::Cache;
use crate::sessions::stamp;
use crate::upload::{Rest, Waiting};
use crate::{agent_config, config, evidence, out, text};

/// 보일 지침 글의 길이.
const TEXT_SHOWN: usize = 120;

fn when(unix: Option<i64>) -> String {
    let t = unix.and_then(|t| OffsetDateTime::from_unix_timestamp(t).ok());
    text::when(t.map(stamp).as_deref())
}

fn uploads(w: &Waiting, now: i64) -> String {
    let (count, s) = (w.count, w.state);
    let held = match w.stuck && count > 0 {
        false => format!("대기 {count}건"),
        true => format!(
            "앞서 모은 {count}건을 아직 버리지 못해 멈춤(올리지 않습니다. 다음 질문 때 다시 버립니다)"
        ),
    };
    let mut line = format!("켜짐 — {held}, 마지막으로 올린 때 {}", when(s.sent_at));
    if let (Some(why), Some((_, until))) = (s.rest(now), s.rest) {
        line.push_str(&format!(
            ", {}. {} 이후 다시 확인)",
            match why {
                Rest::Refused =>
                    "서버가 받지 않아 쉬는 중(서버가 모으지 않거나 계정에서 수집을 껐습니다",
                Rest::NotCollecting => "쉬는 중(웹에서 고지를 확인하지 않았거나 수집을 껐습니다",
            },
            when(Some(until))
        ));
    }
    if s.wait.fails > 0 && s.wait.next_at > now {
        line.push_str(&format!(
            ", 실패 {}번(다음 시도 {} 이후)",
            s.wait.fails,
            when(Some(s.wait.next_at))
        ));
    }
    line
}

/// 이 폴더의 상태를 찍는다. 로그인하지 않아도 된다.
pub(crate) fn status(ctx: &Context, dir: &str) -> Result<u8, Stop> {
    let folder = context::realpath(&context::resolve(dir)?)?;
    let (settings, notice) = agent_config::load(&ctx.dir, &folder, &crate::agent::var)?;
    if let Some(n) = notice {
        out::err(&format!("주의: {n}"));
    }
    let on = settings.rsi;
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let server = config::load(&ctx.dir);
    let kept = evidence::look(&ctx.dir, server.as_ref());
    let waiting = kept.upload.unwrap_or_default();
    let out_of_it = on.upload && waiting.state.rest(now) == Some(Rest::NotCollecting);
    out::say(&match on.record {
        false => "증거 기록: 꺼짐".to_owned(),
        true => format!(
            "증거 기록: 켜짐 — 오늘 {}건(~/.openmake/evidence){}",
            kept.today,
            if out_of_it {
                ", 서버가 모으지 않아 쌓지 않는 중"
            } else {
                ""
            }
        ),
    });
    out::say(&match on.upload {
        false => "증거 올리기: 꺼짐".to_owned(),
        true => format!("증거 올리기: {}", uploads(&waiting, now)),
    });
    if !on.inject {
        out::say("지침 받기: 꺼짐");
        return Ok(0);
    }
    let cache = Cache::load(&ctx.dir, &server.map(|c| c.account()).unwrap_or_default());
    let mut line = format!("지침 받기: 켜짐 — 마지막 동기화 {}", when(cache.synced_at));
    if let Some(r) = &cache.revision {
        line.push_str(&format!(", revision {}", visible::line(r)));
    }
    if cache.killed && cache.synced_at.is_some() {
        line.push_str(" — 서버가 지침을 껐습니다");
    }
    out::say(&line);
    let Some(chosen) = cache.chosen(now) else {
        out::say("주입 중인 지침이 없습니다.");
        return Ok(0);
    };
    out::say(&format!(
        "주입 중인 지침 {}개({}, {}):",
        chosen.notes().count(),
        visible::line(&cache.agent),
        visible::line(&cache.model)
    ));
    let items = cache.usable(now);
    for (id, note) in chosen.notes() {
        let until = items.iter().find(|i| i.id == id);
        out::say(&format!(
            "  {}  (기한 {})  {}",
            visible::line(id),
            text::when(until.map(|i| i.expires_at.as_str())),
            visible::line(&text::head16(note, TEXT_SHOWN))
        ));
    }
    Ok(0)
}
