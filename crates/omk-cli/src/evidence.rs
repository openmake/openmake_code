//! 증거의 로컬 기록 — `~/.openmake/evidence/<날짜>.jsonl`, 한 줄에 이벤트 하나. 무엇을 싣는지는 `omk-agent` 의 `Evidence` 가 정한다.
//!
//! 설정(`rsi.record_evidence`)이 켜졌을 때만 만든다 — 꺼져 있으면 폴더도 생기지 않는다. 폴더 0700, 파일 0600. 여러 창이 같은 날짜 파일에 한
//! 줄씩 덧붙인다. 식별자를 해시하는 열쇠(`key`)도 여기 있고 밖으로 나가지 않는다.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use omk_agent::{Evidence, EvidenceSink, Mask};
use omk_api::rsi::EvidenceEvent;
use time::{Duration, OffsetDateTime};

use crate::config::{self, Config};
use crate::private_file::{append_to, folder_ok, private_dir, read_text};
use crate::sessions::{day, now, stamp};
use crate::upload::{self, Queue, Rest, Turn, Uploader, outdated};
use crate::{out, tty};

const DIR_NAME: &str = "evidence";
const KEY_FILE: &str = "key";
const EXT: &str = ".jsonl";
/// 이보다 오래된 날짜 파일은 지운다.
const KEEP_DAYS: i64 = 30;
/// 하루의 상한(bytes) — 넘으면 그날은 더 쌓지 않는다.
const DAY_MAX: u64 = 1 << 20;
/// 날짜 파일을 모두 더한 상한(bytes) — 넘으면 오래된 날부터 지운다.
const TOTAL_MAX: u64 = 8 << 20;

/// 날짜 파일들 — (이름, 크기), 오래된 것부터.
fn days(dir: &Path) -> Vec<(String, u64)> {
    let mut all: Vec<(String, u64)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let date = name.strip_suffix(EXT)?;
            let dated = date.len() == 10 && date.bytes().all(|b| b.is_ascii_digit() || b == b'-');
            dated.then(|| (name, e.metadata().map_or(0, |m| m.len())))
        })
        .collect();
    all.sort();
    all
}

/// 오래된 날과, 합이 상한을 넘게 하는 날을 지운다. 지우지 못한 것은 다음에 다시 본다.
fn prune(dir: &Path, oldest: &str) {
    let all = days(dir);
    let mut total: u64 = all.iter().map(|(_, len)| len).sum();
    for (name, len) in all {
        if name.as_str() >= oldest && total <= TOTAL_MAX {
            break;
        }
        if fs::remove_file(dir.join(&name)).is_ok() {
            total -= len;
        }
    }
}

struct Store {
    dir: PathBuf,
    /// 마지막으로 쓴 날 — 바뀌면 오래된 것을 치운다.
    today: String,
}

impl Store {
    fn add(&mut self, e: &EvidenceEvent) -> Result<(), String> {
        let today = e.ts.get(..10).unwrap_or_default();
        if self.today != today {
            private_dir(&self.dir)?;
            let oldest = OffsetDateTime::now_utc() - Duration::days(KEEP_DAYS);
            prune(&self.dir, &day(oldest));
            today.clone_into(&mut self.today);
        }
        let line = serde_json::to_string(e).map_err(|e| e.to_string())?;
        append_to(
            &self.dir.join(format!("{today}{EXT}")),
            &format!("{line}\n"),
            DAY_MAX,
        )
    }
}

/// 실패하면 처음 한 번만 알리고, 다음 이벤트부터 이어서 해 본다 — 읽는 쪽이 열고 있어 잠깐 막힌 것일 수 있다(Windows). `queue` 는 올릴 것을
/// 모으는 곳이고, 적지 못한 것을 들고 있다가 다음에 적는다. 서버가 이 사용자의 신호를 모으지 않으면 이 PC 에도 쌓지 않는다.
fn sink(dir: PathBuf, queue: Option<Queue>) -> EvidenceSink {
    let mut store = Store {
        dir,
        today: String::new(),
    };
    let (mut missed, mut late) = (false, false);
    Box::new(move |e| {
        if queue.as_ref().and_then(Queue::rest) == Some(Rest::NotCollecting) {
            return;
        }
        if let Err(why) = store.add(e)
            && !std::mem::replace(&mut missed, true)
        {
            out::err(&format!(
                "주의: 증거를 기록하지 못했습니다 — {why}. 다음 것부터 다시 해 봅니다(이 알림은 한 번만)."
            ));
        }
        if let Some(Err(why)) = queue.as_ref().map(|q| q.push(e))
            && !std::mem::replace(&mut late, true)
        {
            out::err(&format!(
                "주의: 올릴 증거를 아직 모으지 못했습니다 — {why}. 다음에 다시 해 봅니다(이 알림은 한 번만)."
            ));
        }
    })
}

/// 올릴 것을 모으는 폴더의 앞머리와, 계정을 가리지 않던 앞 판의 것.
const SEND_DIR: &str = "send-";
const OLD_SEND_DIR: &str = "upload-";

fn send_dir(dir: &Path, mask: &Mask, cfg: &Config) -> PathBuf {
    dir.join(format!("{SEND_DIR}{}", mask.id("account", &cfg.account())))
}

/// 쓰지 않는 대기열을 버린다. 앞 판의 것은 누구의 것인지 알 수 없고, `keep` 이 아닌 것은 오래 그대로면 올릴 것이 남아 있지 않다. `off` 면
/// (사용자가 올리기를 껐다) 오래되지 않은 것도다 — 다시 켰을 때 끄기 전의 것이 올라가지 않는다.
fn drop_queues(dir: &Path, keep: Option<&Path>, off: bool) {
    if !folder_ok(dir).unwrap_or(false) {
        return;
    }
    // 안의 파일이 모두 오래됐다.
    let idle = |p: &Path| {
        let mut files = fs::read_dir(p).into_iter().flatten().flatten();
        files.all(|f| f.metadata().is_ok_and(|m| outdated(&m)))
    };
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let (p, name) = (e.path(), e.file_name());
        let name = name.to_string_lossy();
        let other = name.starts_with(SEND_DIR) && keep != Some(&p);
        if name.starts_with(OLD_SEND_DIR) || other && (off || idle(&p)) {
            // 지우지 못한 것은 다음에 다시 본다. 지우다 만 뒤에 허락을 없앤다 — 먼저 하면, 허락을 지우지 못해 적어 둔 것까지 지운다.
            if fs::remove_dir_all(&p).is_err() && other && off {
                upload::revoke(&p);
            }
        }
    }
}

/// 올리지 않는다 — 사용자가 껐으면(`off`) 모아 둔 것을 버린다. 설정을 읽지 않아 꺼진 것이면 사용자의 뜻을 모르므로 오래된 것만 버린다. 새 폴더는
/// 만들지 않는다. 열려 있는 창도 번호가 없어져 더 올리지 않는다.
pub(crate) fn forget_queues(base: &Path, off: bool) {
    if off && let Err(why) = Turn::off(base) {
        out::err(&format!(
            "주의: 열려 있는 다른 창이 증거를 더 올리지 않게 하지 못했습니다 — {why}. 그 창들을 닫아 주세요."
        ));
    }
    drop_queues(&base.join(DIR_NAME), None, off);
}

/// 이 작업 폴더의 기록을 연다. `base` 는 `~/.openmake`, `server` 는 올릴 곳(올리지 않으면 `None`)이다.
pub(crate) fn open(
    base: &Path,
    folder: &str,
    server: Option<&Config>,
) -> Result<(Evidence, Option<Arc<Uploader>>), String> {
    let dir = base.join(DIR_NAME);
    private_dir(&dir)?;
    let key = config::ensure_id(&dir, KEY_FILE, "증거 열쇠", true, || {})?;
    let mask = Mask::new(key);
    let upload = match server {
        Some(cfg) => match Turn::on(base) {
            Ok(turn) => {
                let queue = send_dir(&dir, &mask, cfg);
                drop_queues(&dir, Some(&queue), false);
                let client = cfg.client_with(upload::LIMITS)?;
                Some(Arc::new(Uploader::new(Queue::new(queue, turn), client)))
            }
            Err(why) => {
                out::err(&format!("주의: 증거를 올리지 않습니다 — {why}"));
                None
            }
        },
        None => None,
    };
    let put = sink(dir, upload.as_ref().map(|u| u.queue.clone()));
    let clock = || {
        let t = OffsetDateTime::now_utc();
        (t.unix_timestamp(), stamp(t))
    };
    let evidence = Evidence::new(mask, folder, tty::interactive(), clock, put);
    Ok((evidence, upload))
}

/// 이 PC 에 있는 것 — 보기만 하고 아무것도 만들지 않는다.
#[derive(Default)]
pub(crate) struct Kept {
    /// 오늘 쌓은 수.
    pub(crate) today: usize,
    /// 올리기를 기다리는 수와 상태.
    pub(crate) upload: Option<upload::Waiting>,
}

pub(crate) fn look(base: &Path, server: Option<&Config>) -> Kept {
    let dir = base.join(DIR_NAME);
    let Ok(Some(key)) = read_text(&dir, KEY_FILE, 4096, true) else {
        return Kept::default();
    };
    let mask = Mask::new(key.trim().to_owned());
    let file = format!("{}{EXT}", &now()[..10]);
    let today = read_text(&dir, &file, DAY_MAX, false).ok().flatten();
    Kept {
        today: today.map_or(0, |t| t.lines().count()),
        upload: server.map(|c| Queue::new(send_dir(&dir, &mask, c), Turn::look(base)).peek()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::fs;
    use std::path::PathBuf;

    use omk_api::rsi::{EvidenceEvent, Scope, ScopeType, SignalOutcome, SignalType, Surface};

    use omk_agent::Mask;

    use super::{DAY_MAX, Store, TOTAL_MAX, days, drop_queues, forget_queues, send_dir, sink};
    use crate::config::Config;
    use crate::sessions::now;

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// 아직 없는 `evidence` 폴더의 자리.
    fn tmp(tag: &str) -> Tmp {
        let d = std::env::temp_dir().join(format!("omk-cli-evidence-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        Tmp(d)
    }

    fn event(ts: &str) -> EvidenceEvent {
        EvidenceEvent {
            id: None,
            ts: ts.into(),
            signal_type: SignalType::ToolError,
            outcome: SignalOutcome::Failure,
            surface: Surface::CodeAgent,
            scope: Scope {
                kind: ScopeType::Repo,
                id: "r".into(),
            },
            agent_id: Some("build".into()),
            model_id: "m".into(),
            task_ref: "t".into(),
            detail: serde_json::Map::new(),
        }
    }

    fn store(t: &Tmp) -> Store {
        Store {
            dir: t.0.join("evidence"),
            today: String::new(),
        }
    }

    #[test]
    fn lines_can_be_read_back_and_only_by_me() {
        let t = tmp("lines");
        let (mut a, mut b) = (store(&t), store(&t));
        let e = event(&now());
        a.add(&e).unwrap();
        b.add(&e).unwrap();
        a.add(&e).unwrap();
        let file = a.dir.join(format!("{}.jsonl", &e.ts[..10]));
        let text = fs::read_to_string(&file).unwrap();
        let read = text.lines().map(serde_json::from_str::<EvidenceEvent>);
        assert_eq!(read.map(Result::unwrap).collect::<Vec<_>>(), vec![e; 3]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &std::path::Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode(&a.dir), mode(&file)), (0o700, 0o600));
        }
    }

    #[test]
    fn old_days_and_too_much_are_removed_and_a_day_is_limited() {
        let t = tmp("limits");
        let dir = t.0.join("evidence");
        fs::create_dir(&dir).unwrap();
        let e = event(&now());
        let year = &e.ts[..4];
        let big = vec![b'\n'; usize::try_from(TOTAL_MAX / 2).unwrap()];
        for (name, bytes) in [
            ("2001-01-01.jsonl", &b"x"[..]),
            // 내일 이후의 날짜 — 오래되지 않았지만 합이 넘는다.
            (&format!("{year}-12-32.jsonl"), &big),
            (&format!("{year}-12-33.jsonl"), &big),
            (&format!("{year}-12-34.jsonl"), b"x"),
            ("key", b"k"),
            ("notes.jsonl", b"x"),
        ] {
            fs::write(dir.join(name), bytes).unwrap();
        }
        let mut s = store(&t);
        s.add(&e).unwrap();
        let left: Vec<String> = days(&dir).into_iter().map(|(n, _)| n).collect();
        let today = format!("{}.jsonl", &e.ts[..10]);
        assert_eq!(
            left,
            [
                today.clone(),
                format!("{year}-12-33.jsonl"),
                format!("{year}-12-34.jsonl")
            ]
        );
        assert!(dir.join("key").exists() && dir.join("notes.jsonl").exists());

        let full = vec![b'\n'; usize::try_from(DAY_MAX).unwrap()];
        fs::write(dir.join(&today), &full).unwrap();
        s.add(&e).unwrap();
        assert_eq!(fs::metadata(dir.join(&today)).unwrap().len(), DAY_MAX);
    }

    #[test]
    fn each_account_has_its_own_queue() {
        let at = |url: &str, key: &str| {
            let cfg = Config {
                server_url: url.into(),
                api_key: key.into(),
            };
            send_dir("e".as_ref(), &Mask::new("k".into()), &cfg)
        };
        let mine = at("https://example.com", "omk_live_A");
        assert_eq!(mine, at("https://example.com", "omk_live_A"));
        assert_ne!(mine, at("https://example.com", "omk_live_B"));
        assert_ne!(mine, at("https://example.org", "omk_live_A"));
    }

    /// 다른 계정의 것은 올릴 것이 남아 있을 동안만 둔다. 설정을 읽지 않아 꺼진 동안에도 그렇다. 계정을 가리지 않던 앞 판의 것과, 사용자가 올리기를 끈
    /// 뒤의 것은 바로 버린다.
    #[test]
    fn queues_nobody_will_send_are_dropped() {
        let t = tmp("queues");
        let dir = t.0.join("evidence");
        let week = std::time::Duration::from_secs(8 * 24 * 60 * 60);
        for (name, old) in [
            ("send-mine", true),
            ("send-other", false),
            ("send-left", true),
            ("upload-older", false),
        ] {
            fs::create_dir_all(dir.join(name)).unwrap();
            let f = fs::File::create(dir.join(name).join("queue.jsonl")).unwrap();
            if old {
                f.set_modified(std::time::SystemTime::now() - week).unwrap();
            }
        }
        fs::write(dir.join("key"), "k").unwrap();
        fs::write(dir.join("2026-01-01.jsonl"), "x").unwrap();
        let names = || {
            let mut all: Vec<_> = fs::read_dir(&dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            all.sort();
            all
        };
        drop_queues(&dir, Some(&dir.join("send-mine")), false);
        let kept = ["2026-01-01.jsonl", "key"];
        assert_eq!(names(), [&kept[..], &["send-mine", "send-other"]].concat());
        forget_queues(&t.0, false);
        assert_eq!(names(), [&kept[..], &["send-other"]].concat());
        forget_queues(&t.0, true);
        assert_eq!(names(), kept);
        // 없으면 만들지 않는다.
        forget_queues(&t.0.join("none"), true);
        assert!(!t.0.join("none").exists());
    }

    /// 사용자가 껐는데 대기열을 지우지 못했어도 허락은 없앤다 — 다시 켰을 때 버리고 시작한다.
    #[cfg(unix)]
    #[test]
    fn a_queue_that_could_not_be_dropped_is_closed() {
        use std::os::unix::fs::PermissionsExt;
        let t = tmp("undropped");
        let dir = t.0.join("evidence");
        let left = dir.join("send-left");
        fs::create_dir_all(&left).unwrap();
        for name in ["queue.jsonl", "pass"] {
            fs::write(left.join(name), "x").unwrap();
        }
        let mode = |m: u32| fs::set_permissions(&left, PermissionsExt::from_mode(m)).unwrap();
        let read = |name| fs::read_to_string(left.join(name)).unwrap();
        for (off, pass) in [(false, "x"), (true, "")] {
            mode(0o500);
            drop_queues(&dir, None, off);
            mode(0o700);
            assert_eq!(
                (read("queue.jsonl").as_str(), read("pass").as_str()),
                ("x", pass)
            );
        }
        forget_queues(&t.0, true);
        assert!(!left.exists());
    }

    /// 쓸 수 없어도 본작업은 모른다 — 다시 쓸 수 있게 되면 그 이벤트부터 쌓인다.
    #[test]
    fn a_failure_loses_only_what_came_then() {
        let t = tmp("fail");
        let dir = t.0.join("evidence");
        fs::write(&dir, "폴더가 아니다").unwrap();
        let mut put = sink(dir.clone(), None);
        put(&event(&now()));
        fs::remove_file(&dir).unwrap();
        put(&event(&now()));
        let all = days(&dir);
        assert_eq!(all.len(), 1);
        let text = fs::read_to_string(dir.join(&all[0].0)).unwrap();
        assert_eq!(text.lines().count(), 1);
    }
}
