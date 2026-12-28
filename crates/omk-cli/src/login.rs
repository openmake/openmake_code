//! `login`·`status`.

use crate::config::{self, Config};
use crate::context::{self, Context, Login, Stop, fail};
use crate::text::head16;
use crate::tty::{Terminal, Tty};
use crate::{api, out};

const DEFAULT_SERVER_URL: &str = "http://localhost:52416";
const KEY_PREFIX: &str = "omk_live_";

/// 빈 입력은 저장된 값(없으면 기본값)이다. 입력이 끝났으면(EOF) 아무것도 쓰지 않고 0 — Node 판과 같다.
pub(crate) async fn login(ctx: &Context, tty: &Tty) -> Result<u8, Stop> {
    let old = config::load(&ctx.dir);
    let (old_url, old_key) = match &old {
        Some(c) => (c.server_url.as_str(), c.api_key.as_str()),
        None => (DEFAULT_SERVER_URL, ""),
    };
    let mut term = tty.dialog().await;
    let Some(url) = term.ask(&format!("서버 URL [{old_url}]: ")).await else {
        return Ok(0);
    };
    let pick = |typed: String, old: &str| {
        if typed.is_empty() {
            old.to_owned()
        } else {
            typed
        }
    };
    let url = match pick(url, old_url) {
        u if u.is_empty() => DEFAULT_SERVER_URL.to_owned(),
        u => u,
    };
    ctx.refuse_insecure_http(&url)?; // 키를 묻기 전에
    let Some(key) = term.ask("API key (omk_live_...): ").await else {
        return Ok(0);
    };
    let api_key = pick(key, old_key);
    if !api_key.starts_with(KEY_PREFIX) {
        return Err(fail(
            "\x1b[31mAPI key 형식이 올바르지 않습니다 (omk_live_ 로 시작). 설정에서 발급하세요.\x1b[0m",
        ));
    }
    let cfg = Config {
        server_url: config::trim_slashes(&url).to_owned(),
        api_key,
    };
    config::save(&ctx.dir, &cfg)?;
    out::say(&format!(
        "\x1b[32m✓ 저장됨\x1b[0m (~/.openmake/config.json, PC id={}…)",
        head16(ctx.identity()?.base(), 8)
    ));
    Ok(0)
}

pub(crate) async fn status(ctx: &Context) -> Result<u8, Stop> {
    let cfg = ctx.require_config()?;
    show(ctx, &cfg)
        .await
        .map_err(|m| fail(&format!("상태 조회 실패: {m}")))?;
    Ok(0)
}

async fn show(ctx: &Context, cfg: &Config) -> Result<(), String> {
    let s = cfg
        .client()?
        .bridge_status()
        .await
        .map_err(|e| api::reason(&e))?;
    out::say(&format!("서버: {}", cfg.server_url));
    out::say(&format!(
        "로컬 실행 기능: {}",
        if s.enabled {
            "활성"
        } else {
            "비활성(LOCAL_EXECUTOR_ENABLED=false)"
        }
    ));
    let cwd = context::cwd()?;
    out::say(&format!("이 PC id(hostId): {}", ctx.identity()?.base()));
    out::say(&format!(
        "현재 폴더의 디바이스 id: {} ({cwd})",
        ctx.device_id_for(&cwd)?
    ));
    if s.devices.is_empty() {
        out::say("접속 디바이스: 없음 — `openmake-code connect` 로 연결하세요.");
        return Ok(());
    }
    out::say("접속 디바이스:");
    for d in &s.devices {
        out::say(&format!(
            "  - {} ({}…) → {}",
            d.label,
            head16(&d.device_id, 8),
            d.folder_name
        ));
    }
    Ok(())
}
