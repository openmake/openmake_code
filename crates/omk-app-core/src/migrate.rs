//! macOS 첫 실행 이전 — 0.4.x 앱(OpenMake Companion)의 설정과 키를 옮기고 정리한다. 규칙은 0.7.2 `LegacyMigration` 과 같다.
//!
//! - 새 앱에 이미 있는 값은 덮지 않는다. 옛 키는 새 자리에 저장된 것을 다시 읽어 확인한 뒤에만 지운다.
//! - 0.4.x 의 교체 스크립트가 아직 도는 동안(표식 `successor-pending`)에는 지우기를 미룬다.
//! - 옛 앱이 돌면 끝내 달라고 하고 기다린다. 끝나지 않으면 아무것도 하지 않고 이번 실행은 연결하지 않는다.
//! - 로그에는 상태 이름만 남긴다.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use plist::{Dictionary, Value};

use crate::controller::Migration as Outcome;
use crate::identity::{LEGACY_APP_NAME, LEGACY_BUNDLE_ID};
use crate::keys::{KeyStore, ReadResult, Secret};
use crate::settings::Defaults;

/// 이전 상태를 적는 설정 키(0.7.2 와 같다 — 이미 이전한 PC 는 다시 하지 않는다).
const STATE_KEY: &str = "migration.v1";
const COPIED_KEYS: [&str; 5] = [
    "server",
    "backend",
    "lastFolders",
    "lastFolder",
    "browserEnabled",
];
/// 0.4.x 의 교체 스크립트 이름.
const BRIDGE_SCRIPT: &str = "successor-replace.sh";
/// 옛 앱이 끝나기를 기다리는 간격과 횟수(5초).
const QUIT_POLL: Duration = Duration::from_millis(500);
const QUIT_POLLS: usize = 10;

// ── 교체 표식 ──

/// 프로세스 하나의 조회 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Process {
    NotFound,
    Failed,
    /// 시작 시각(epoch 초)과 그것이 0.4.x 의 교체 스크립트인지.
    Found {
        started: Option<i64>,
        script: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Marker {
    Absent,
    /// 스크립트가 돌고 있거나 알 수 없다 — 지우기를 미룬다.
    Pending,
    Ended,
}

/// `<pid> <시작 epoch 초>` 한 줄.
fn parse_marker(s: &str) -> Option<(u32, i64)> {
    let (pid, start) = s.strip_suffix('\n').unwrap_or(s).split_once(' ')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    if !digits(pid) || !digits(start) {
        return None;
    }
    let (pid, start) = (pid.parse().ok()?, start.parse().ok()?);
    (pid > 0 && start > 0).then_some((pid, start))
}

/// 끝남 = 그 프로세스가 없거나, 시작 시각이 1초 넘게 다르고 교체 스크립트도 아니다(번호가 다시 쓰였다). 그 밖은 미룬다.
fn judge(content: Option<&str>, look: impl Fn(u32) -> Process) -> Marker {
    let Some((pid, recorded)) = content.and_then(parse_marker) else {
        return Marker::Pending;
    };
    match look(pid) {
        Process::NotFound => Marker::Ended,
        Process::Found {
            started: Some(s),
            script: false,
        } if s.abs_diff(recorded) > 1 => Marker::Ended,
        _ => Marker::Pending,
    }
}

/// `/bin/ps` 로 본다(커널 조회 함수는 안전한 Rust 로 부를 수 없다).
pub fn look_up(pid: u32) -> Process {
    let ps = |field: &str| {
        Command::new("/bin/ps")
            .args(["-ww", "-o", field, "-p", &pid.to_string()])
            .env_clear()
            .env("LC_ALL", "C")
            .env("TZ", "UTC")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
    };
    let (Ok(start), Ok(args)) = (ps("lstart="), ps("args=")) else {
        return Process::Failed;
    };
    let start = String::from_utf8_lossy(&start.stdout).trim().to_owned();
    if start.is_empty() {
        return Process::NotFound;
    }
    let args = String::from_utf8_lossy(&args.stdout).into_owned();
    Process::Found {
        started: parse_lstart(&start),
        script: args.contains(BRIDGE_SCRIPT),
    }
}

/// `Tue Dec 22 01:19:20 2026`(UTC) → epoch 초.
fn parse_lstart(s: &str) -> Option<i64> {
    let mut f = s.split_whitespace().skip(1);
    let month = f.next()?;
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|m| *m == month)?;
    let month = i64::try_from(month).ok()? + 1;
    let day: i64 = f.next()?.parse().ok()?;
    let hms: Vec<i64> = f
        .next()?
        .split(':')
        .filter_map(|p| p.parse().ok())
        .collect();
    let [h, m, sec] = hms[..] else { return None };
    let year: i64 = f.next()?.parse().ok()?;
    // 3월을 첫 달로 두는 그레고리력 날짜 세기.
    let (y, mp) = if month > 2 {
        (year, month - 3)
    } else {
        (year - 1, month + 9)
    };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * mp + 2) / 5 + day - 719_469;
    Some(days * 86_400 + h * 3600 + m * 60 + sec)
}

// ── 이전 ──

/// 이전이 만지는 것들.
pub struct Deps<'a> {
    pub support: &'a Path,
    pub defaults: &'a Defaults,
    pub legacy_defaults: &'a Defaults,
    pub store: &'a dyn KeyStore,
    pub legacy_store: &'a dyn KeyStore,
    /// 새 앱 옆의 옛 앱([`legacy_bundle`]).
    pub legacy_bundle: Option<PathBuf>,
    pub legacy_running: &'a dyn Fn() -> bool,
    pub quit_legacy: &'a dyn Fn(),
    pub sleep: &'a dyn Fn(Duration),
    pub look_up: &'a dyn Fn(u32) -> Process,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyCopy {
    NotNeeded,
    NoLegacyKey,
    Copied,
    Failed,
}

/// 새 앱과 같은 폴더의 옛 앱 — 번들 ID 가 옛것일 때만. 다른 자리의 사본은 찾지 않는다.
pub fn legacy_bundle(app: &Path) -> Option<PathBuf> {
    let old = app.parent()?.join(format!("{LEGACY_APP_NAME}.app"));
    let info = Value::from_file(old.join("Contents/Info.plist")).ok()?;
    (info
        .as_dictionary()?
        .get("CFBundleIdentifier")?
        .as_string()?
        == LEGACY_BUNDLE_ID)
        .then_some(old)
}

pub fn run(d: &Deps<'_>) -> Outcome {
    let marker_path = d.support.join("successor-pending");
    let marker = if marker_path.exists() {
        judge(
            std::fs::read_to_string(&marker_path).ok().as_deref(),
            d.look_up,
        )
    } else {
        Marker::Absent
    };
    if (d.legacy_running)() {
        (d.quit_legacy)();
        let quit = (0..QUIT_POLLS).any(|_| {
            (d.sleep)(QUIT_POLL);
            !(d.legacy_running)()
        });
        if !quit {
            eprintln!("migration: legacy app did not quit");
            return Outcome::Blocked;
        }
    }
    let pending = marker == Marker::Pending;
    let new = d.defaults.export();
    let state = new.get(STATE_KEY).and_then(Value::as_string);
    let state = state.filter(|s| {
        matches!(
            *s,
            "nothing" | "done" | "keychain-skipped" | "cleanup-pending"
        )
    });
    let cleanup = marker == Marker::Ended;
    let result = match state {
        None => first_run(d, &new, pending),
        // 미뤄 둔 지우기 — 새 자리에 키가 있을 때만.
        Some("cleanup-pending") if !pending && persisted(d.store).is_some() => {
            d.legacy_store.delete();
            record(d, "done");
            Outcome::Proceed {
                trash: d.legacy_bundle.clone(),
                key: None,
            }
        }
        Some(_) => Outcome::Proceed {
            trash: None,
            key: None,
        },
    };
    if cleanup {
        let _ = std::fs::remove_file(&marker_path);
    }
    result
}

fn first_run(d: &Deps<'_>, new: &Dictionary, pending: bool) -> Outcome {
    let had_key = persisted(d.store).is_some();
    let old = d.legacy_defaults.export();
    let mut found = false;
    for k in COPIED_KEYS {
        if let Some(v) = old.get(k) {
            found = true;
            if !new.contains_key(k) {
                d.defaults.write(k, &plain(v));
            }
        }
    }
    let (copy, key) = if had_key {
        (KeyCopy::NotNeeded, None)
    } else {
        match d.legacy_store.read() {
            ReadResult::NotFound => (KeyCopy::NoLegacyKey, None),
            ReadResult::Failed => (KeyCopy::Failed, None),
            ReadResult::Value(v) => {
                let saved = d.store.save(&v).is_ok() && persisted(d.store).as_ref() == Some(&v);
                let copy = if saved {
                    KeyCopy::Copied
                } else {
                    KeyCopy::Failed
                };
                (copy, Some(v))
            }
        }
    };
    let mut trash = None;
    if pending {
        record(d, "cleanup-pending");
    } else {
        if had_key || copy == KeyCopy::Copied {
            d.legacy_store.delete();
        }
        trash = d.legacy_bundle.clone();
        record(
            d,
            match copy {
                KeyCopy::Failed => "keychain-skipped",
                KeyCopy::NoLegacyKey if !found && trash.is_none() => "nothing",
                _ => "done",
            },
        );
    }
    eprintln!("migration: pending {pending} settings {found} key {copy:?}");
    Outcome::Proceed { trash, key }
}

fn persisted(s: &dyn KeyStore) -> Option<Secret> {
    match s.read() {
        ReadResult::Value(v) => Some(v),
        _ => None,
    }
}

fn record(d: &Deps<'_>, state: &str) {
    d.defaults
        .write(STATE_KEY, &Value::String(state.to_owned()));
}

/// 옛 앱이 숫자로 적은 참거짓은 참거짓으로 옮긴다(`defaults` 로 쓸 수 있는 타입만 쓴다).
fn plain(v: &Value) -> Value {
    match v.as_signed_integer() {
        Some(n) => Value::Boolean(n != 0),
        None => v.clone(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::cell::Cell;
    use std::path::PathBuf;

    use plist::Value;

    use super::{Deps, Marker, Outcome, Process, judge, legacy_bundle, look_up, parse_lstart, run};
    use crate::keys::testing::MemoryStore;
    use crate::settings::{Defaults, SettingsStore};

    struct Pc {
        dir: PathBuf,
        new: Defaults,
        old: Defaults,
        domains: [String; 2],
        store: MemoryStore,
        legacy: MemoryStore,
        bundle: Option<PathBuf>,
        process: Process,
        /// 옛 앱이 몇 번 물을 때까지 돌고 있는가.
        running: Cell<usize>,
        asked: Cell<usize>,
    }

    impl Pc {
        fn new(tag: &str) -> Pc {
            let id = std::process::id();
            let dir = std::env::temp_dir().join(format!("omk-app-mig-{tag}-{id}"));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let domains = [
                format!("cc.openmake.code.test.{tag}.{id}"),
                format!("cc.openmake.companion.test.{tag}.{id}"),
            ];
            Pc {
                dir,
                new: Defaults::new(&domains[0]),
                old: Defaults::new(&domains[1]),
                domains,
                store: MemoryStore::default(),
                legacy: MemoryStore::default(),
                bundle: None,
                process: Process::NotFound,
                running: Cell::new(0),
                asked: Cell::new(0),
            }
        }

        fn run(&self) -> Outcome {
            run(&Deps {
                support: &self.dir,
                defaults: &self.new,
                legacy_defaults: &self.old,
                store: &self.store,
                legacy_store: &self.legacy,
                legacy_bundle: self.bundle.clone(),
                legacy_running: &|| {
                    let n = self.running.get();
                    self.running.set(n.saturating_sub(1));
                    n > 0
                },
                quit_legacy: &|| self.asked.set(self.asked.get() + 1),
                sleep: &|_| {},
                look_up: &|_| self.process.clone(),
            })
        }

        fn state(&self) -> Option<String> {
            let d = self.new.export();
            d.get("migration.v1")?.as_string().map(str::to_owned)
        }

        fn mark(&self, s: &str) {
            std::fs::write(self.dir.join("successor-pending"), s).unwrap();
        }

        fn marked(&self) -> bool {
            self.dir.join("successor-pending").exists()
        }
    }

    impl Drop for Pc {
        fn drop(&mut self) {
            self.new.delete_domain();
            self.old.delete_domain();
            let prefs = std::env::home_dir().unwrap().join("Library/Preferences");
            for d in &self.domains {
                let _ = std::fs::remove_file(prefs.join(format!("{d}.plist")));
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn settings_and_key_move_and_the_old_key_goes_last() {
        let mut pc = Pc::new("move");
        pc.bundle = Some("/A/OpenMake Companion.app".into());
        pc.old.save_folders(&["/a".into()]);
        pc.old
            .write("server", &Value::String("http://old:1".into()));
        pc.old.write("browserEnabled", &Value::Boolean(true));
        pc.old.write("other", &Value::String("x".into()));
        // 새 앱에 이미 있는 값은 덮지 않는다.
        pc.new
            .write("server", &Value::String("http://new:1".into()));
        pc.legacy.lock().value = crate::keys::Secret::new("omk_live_old");
        let Outcome::Proceed { trash, key } = pc.run() else {
            panic!("막힘");
        };
        assert_eq!(trash, pc.bundle);
        assert_eq!(key.unwrap().expose(), "omk_live_old");
        assert_eq!(pc.store.value().as_deref(), Some("omk_live_old"));
        assert_eq!(pc.legacy.value(), None);
        assert_eq!(pc.state().as_deref(), Some("done"));
        let mut new = Defaults::new(&pc.domains[0]);
        let s = new.load();
        assert_eq!(s.server, "http://new:1");
        assert_eq!(s.folders, ["/a"]);
        assert!(s.browser_enabled && !pc.new.export().contains_key("other"));
        // 두 번째 실행은 아무것도 하지 않는다 — 다시 묻지 않는다.
        pc.legacy.lock().value = crate::keys::Secret::new("again");
        assert_eq!(
            pc.run(),
            Outcome::Proceed {
                trash: None,
                key: None
            }
        );
        assert_eq!(pc.legacy.value().as_deref(), Some("again"));
    }

    #[test]
    fn a_key_that_was_not_stored_is_not_deleted() {
        let pc = Pc::new("refuse");
        pc.legacy.lock().value = crate::keys::Secret::new("k");
        pc.store.lock().refuse_save = true;
        let Outcome::Proceed { key, .. } = pc.run() else {
            panic!("막힘");
        };
        assert_eq!(key.unwrap().expose(), "k");
        assert_eq!(pc.legacy.value().as_deref(), Some("k"));
        assert_eq!(pc.state().as_deref(), Some("keychain-skipped"));
    }

    #[test]
    fn a_new_machine_has_nothing_to_move() {
        let pc = Pc::new("fresh");
        assert_eq!(
            pc.run(),
            Outcome::Proceed {
                trash: None,
                key: None
            }
        );
        assert_eq!(pc.state().as_deref(), Some("nothing"));
    }

    #[test]
    fn a_running_replacement_delays_the_cleanup() {
        let mut pc = Pc::new("pending");
        pc.bundle = Some("/A/OpenMake Companion.app".into());
        pc.legacy.lock().value = crate::keys::Secret::new("k");
        pc.mark("12 1000\n");
        pc.process = Process::Found {
            started: Some(1000),
            script: true,
        };
        assert!(matches!(pc.run(), Outcome::Proceed { trash: None, .. }));
        assert_eq!(pc.state().as_deref(), Some("cleanup-pending"));
        assert_eq!(pc.legacy.value().as_deref(), Some("k"));
        assert!(pc.marked());
        pc.process = Process::NotFound;
        assert!(matches!(pc.run(), Outcome::Proceed { trash: Some(_), .. }));
        assert_eq!(pc.state().as_deref(), Some("done"));
        assert_eq!(pc.legacy.value(), None);
        assert!(!pc.marked());
    }

    #[test]
    fn an_old_app_that_stays_blocks_without_touching_anything() {
        let pc = Pc::new("stay");
        pc.legacy.lock().value = crate::keys::Secret::new("k");
        pc.running.set(100);
        assert_eq!(pc.run(), Outcome::Blocked);
        assert_eq!(
            (pc.asked.get(), pc.state(), pc.store.value()),
            (1, None, None)
        );
        pc.running.set(3);
        assert!(matches!(pc.run(), Outcome::Proceed { .. }));
        assert_eq!(pc.store.value().as_deref(), Some("k"));
    }

    #[test]
    fn a_marker_ends_only_when_it_is_sure() {
        let found = |started, script| Process::Found { started, script };
        for (content, p, want) in [
            ("12 1000", Process::NotFound, Marker::Ended),
            ("12 1000\n", found(Some(1002), false), Marker::Ended),
            ("12 1000", found(Some(1001), false), Marker::Pending),
            ("12 1000", found(Some(5000), true), Marker::Pending),
            ("12 1000", found(None, false), Marker::Pending),
            ("12 1000", Process::Failed, Marker::Pending),
            ("12", Process::NotFound, Marker::Pending),
            ("12 +1000", Process::NotFound, Marker::Pending),
            ("0 1000", Process::NotFound, Marker::Pending),
        ] {
            assert_eq!(judge(Some(content), |_| p.clone()), want, "{content} {p:?}");
        }
        assert_eq!(judge(None, |_| Process::NotFound), Marker::Pending);
    }

    #[test]
    fn processes_are_read_from_the_system() {
        assert_eq!(
            parse_lstart("Tue Dec 22 01:19:20 2026"),
            Some(1_797_902_360)
        );
        assert_eq!(
            parse_lstart("Thu Feb 29 00:00:00 2024"),
            Some(1_709_164_800)
        );
        assert_eq!(parse_lstart("Thu Jan  1 00:00:00 1970"), Some(0));
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let Process::Found {
            started: Some(s),
            script: false,
        } = look_up(std::process::id())
        else {
            panic!("이 프로세스를 못 찾음");
        };
        assert!(now.abs_diff(u64::try_from(s).unwrap()) < 3600);
        assert_eq!(look_up(99_999_999), Process::NotFound);
    }

    #[test]
    fn only_the_neighbour_with_the_old_id_is_the_old_app() {
        let pc = Pc::new("bundle");
        let app = pc.dir.join("OpenMake Code.app");
        assert_eq!(legacy_bundle(&app), None);
        let old = pc.dir.join("OpenMake Companion.app");
        std::fs::create_dir_all(old.join("Contents")).unwrap();
        for (id, want) in [
            ("cc.other", None),
            ("cc.openmake.companion", Some(old.clone())),
        ] {
            let mut d = plist::Dictionary::new();
            d.insert("CFBundleIdentifier".into(), Value::String(id.into()));
            Value::Dictionary(d)
                .to_file_xml(old.join("Contents/Info.plist"))
                .unwrap();
            assert_eq!(legacy_bundle(&app), want);
        }
    }
}
