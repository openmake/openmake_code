//! 새 판을 어디에, 언제 묻나 — 서버를 쓰면 서버에만, 쓰지 않으면 허락한 뒤에 공개 릴리스에.

use std::time::{SystemTime, UNIX_EPOCH};

use omk_app_core::agent::{End, Msg};
use omk_app_core::chat::model::NewVersion;
use omk_app_core::identity::DEFAULT_SERVER;

use super::chat::{done, head};
use super::*;

const DAILY: &str = "하루에 한 번 GitHub 에서 새 버전을 확인할까요?";
const FOUND: &str = "새 버전 v0.9.0 이 있습니다 (현재 v0.8.0)";
const HOUR: Duration = Duration::from_secs(3600);
const DAY: Duration = Duration::from_secs(24 * 3600);
/// 자동 확인이 나갈 때(기동 뒤 300ms)를 넉넉히 넘긴다.
const PAST_DELAY: Duration = Duration::from_millis(700);

fn seconds(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).unwrap().as_secs()
}

impl App {
    /// 서버 주소도 키도 없는 앱을 켠다.
    fn serverless(saved: Settings, edit: impl FnOnce(&mut World)) -> App {
        let a = App::with(&[], None, Hooks::default(), DAY, |w| {
            w.saved = Some(saved);
            edit(w);
        });
        a.handle.launch();
        a.fake.wait("notifications");
        a
    }

    /// 앞의 창에서 묻고 답을 하나 받는다.
    fn answered(&self, end: End) {
        if self.fake.at("show chat").is_none() {
            self.handle.chat_folder("/c".into());
            self.fake.wait("show chat");
            self.talk(Msg::Opened(head()));
            self.handle.chat_visible(true);
        }
        let sent = self.rt.block_on(self.handle.chat_send("질문".into(), None));
        assert_eq!(sent.unwrap().text, None);
        self.talk(done(end));
        self.chat();
    }

    fn asked(&self) -> Vec<String> {
        self.chat();
        let all = self.fake.all();
        all.into_iter()
            .filter(|l| l.starts_with("check "))
            .collect()
    }

    /// `update_check` 는 사용자가 설정 창에서 고른 것이다.
    fn set(&self, server: &str, key: &str, update_check: impl Into<Option<bool>>) {
        let f = SettingsForm {
            server: server.into(),
            key: key.into(),
            clear_key: false,
            browser_enabled: false,
            allow_insecure: false,
            update_check: update_check.into(),
        };
        self.rt.block_on(self.handle.save(f)).unwrap();
    }
}

#[test]
fn a_server_address_or_a_key_keeps_the_question_with_the_server() {
    let https = "https://a:1";
    for (server, key, unreadable, want) in [
        ("", None, false, "check releases"),
        // 설정 창은 빈 칸을 기본 주소로 채워 저장한다.
        (DEFAULT_SERVER, None, false, "check releases"),
        (https, None, false, "check https://a:1"),
        (https, Some(KEY), false, "check https://a:1"),
        ("", Some(KEY), false, "check http://localhost:52416"),
        // 키가 있는지 모르면 서버를 쓰는 것으로 본다.
        ("", Some(KEY), true, "check http://localhost:52416"),
    ] {
        let saved = Settings {
            server: server.into(),
            update_check: Some(true),
            update_asked_at: Some(seconds(SystemTime::now())),
            ..Settings::default()
        };
        let a = App::with(&[], key, Hooks::default(), HOUR, |w| {
            w.saved = Some(saved);
            // 서버가 답하지 않아도 다른 곳에 묻지 않는다.
            w.check_fails = Some(Text::key("update.network"));
        });
        a.store.lock().refuse_read = unreadable;
        a.handle.launch();
        a.fake.wait("notifications");
        a.handle.pick(Pick::CheckUpdates);
        a.fake.wait(want);
        std::thread::sleep(PAST_DELAY);
        let asked = a.asked();
        assert!(
            asked.iter().all(|l| l == want),
            "{server} {key:?} {asked:?}"
        );
    }
}

#[test]
fn nothing_is_asked_of_github_before_the_user_agrees() {
    let a = App::serverless(Settings::default(), |_| {});
    std::thread::sleep(PAST_DELAY);
    assert_eq!(a.asked(), Vec::<String>::new());
    // 창을 보고 있지 않거나 답이 끝까지 가지 않았으면 아직 묻지 않는다.
    a.answered(End::Finished);
    a.handle.focused(true);
    a.answered(End::Failed);
    a.answered(End::Stopped);
    assert_eq!(a.front(), None);
    a.answered(End::Finished);
    assert_eq!(a.front().as_deref(), Some(DAILY));
    assert_eq!(a.settings.get().update_check, None);
    // 닫는 것도 거절이다. 다시 묻지 않는다.
    a.press(Button::Close);
    a.answered(End::Finished);
    assert_eq!(a.front(), None);
    assert_eq!(a.settings.get().update_check, Some(false));
    assert_eq!(a.asked(), Vec::<String>::new());
    // 메뉴로 묻는 것은 그 한 번의 허락이다.
    a.handle.pick(Pick::CheckUpdates);
    a.fake.wait("check releases");
    assert_eq!(a.settings.get().update_check, Some(false));
}

#[test]
fn after_the_user_agrees_github_is_asked_once_a_day() {
    // GitHub 에 닿았지만 새 판을 알지 못했다 — 그래도 하루를 기다린다.
    let a = App::serverless(Settings::default(), |w| {
        w.check_fails = Some(Text::key("update.github.moved"));
    });
    a.handle.focused(true);
    a.answered(End::Finished);
    let before = seconds(SystemTime::now());
    a.press(Button::Choice(0));
    a.fake.wait("check releases");
    a.until("답을 받음", |a| {
        a.settings.get().update_asked_at.unwrap() >= before
    });
    let saved = a.settings.get();
    assert_eq!(saved.update_check, Some(true));
    assert_eq!(a.front(), None, "자동 확인의 실패는 알리지 않는다");
    // 다시 켜도 그날은 묻지 않는다.
    let b = App::serverless(saved.clone(), |_| {});
    std::thread::sleep(PAST_DELAY);
    b.handle.focused(true);
    b.answered(End::Finished);
    assert_eq!((b.asked(), b.front()), (vec![], None));
    // 때가 지났으면 켜고 나서 곧 묻는다.
    let old = Settings {
        update_asked_at: Some(before - DAY.as_secs() - 1),
        ..saved
    };
    let c = App::serverless(old, |w| w.update = Some(Choice::Update(block())));
    c.fake.wait("check releases");
    assert_eq!(c.title(), FOUND);
    c.press(Button::Choice(0));
    c.fake.wait("fetch releases OpenMake-Code-0.9.0.dmg");
}

/// 인터넷 없이 켜는 일이 되풀이되어도 새 판을 안다.
#[test]
fn a_github_that_was_not_reached_is_asked_again_in_an_hour() {
    let allowed = Settings {
        update_check: Some(true),
        ..Settings::default()
    };
    let a = App::serverless(allowed, |w| {
        w.check_fails = Some(Text::key("update.github.network"));
    });
    a.fake.wait("check releases");
    std::thread::sleep(PAST_DELAY);
    assert_eq!((a.checks("releases"), a.front()), (1, None));
    // 바로 다시 켜면 묻지 않는다.
    let saved = a.settings.get();
    let b = App::serverless(saved.clone(), |_| {});
    std::thread::sleep(PAST_DELAY);
    assert_eq!(b.asked(), Vec::<String>::new());
    let hour_later = Settings {
        update_asked_at: saved.update_asked_at.map(|t| t - HOUR.as_secs()),
        ..saved
    };
    let c = App::serverless(hour_later, |_| {});
    c.fake.wait("check releases");
}

#[test]
fn entering_a_server_drops_what_github_said() {
    let a = App::serverless(Settings::default(), |w| {
        w.update = Some(Choice::Update(block()));
    });
    a.handle.pick(Pick::CheckUpdates);
    assert_eq!(a.title(), FOUND);
    a.fake.lock().update = None;
    // 주소는 그대로이고 키만 넣었다.
    a.set("", KEY, false);
    assert_eq!(a.front(), None);
    assert!(!a.update_item().contains("0.9.0"));
    assert_eq!(a.settings.get().update_found, None);
    a.fake.wait("check http://localhost:52416");
    assert_eq!(a.checks("releases"), 1);
    // 허락을 묻던 창도 거둔다.
    let b = App::serverless(Settings::default(), |_| {});
    b.handle.focused(true);
    b.answered(End::Finished);
    assert_eq!(b.front().as_deref(), Some(DAILY));
    b.set("https://a:1", "", false);
    assert_eq!(b.front(), None);
    assert_eq!(b.settings.get().update_check, None);
}

/// 켜자마자 메뉴에서 고르면 서버를 쓰는지 안 뒤에 묻는다.
#[test]
fn a_question_before_the_migration_ends_waits_for_it() {
    for (key, want) in [
        (None, "check releases"),
        (Some(KEY), "check http://localhost:52416"),
    ] {
        let (tx, rx) = std::sync::mpsc::channel();
        let a = App::with(&[], key, Hooks::default(), HOUR, |w| {
            w.saved = Some(Settings::default());
            w.migrate_wait = Some(rx);
        });
        a.handle.launch();
        a.handle.pick(Pick::CheckUpdates);
        assert_eq!(a.asked(), Vec::<String>::new());
        tx.send(()).unwrap();
        a.fake.wait(want);
        assert_eq!(a.title(), "업데이트 없음");
        assert_eq!(a.asked()[0], want);
    }
}

/// 서버에 묻던 것을 서버를 뺐다고 GitHub 에 잇지 않는다.
#[test]
fn leaving_a_server_does_not_ask_github() {
    let (tx, rx) = std::sync::mpsc::channel();
    let a = App::with(&[], None, Hooks::default(), HOUR, |w| {
        w.check_wait = Some(rx)
    });
    a.handle.launch();
    a.fake.wait("notifications");
    a.handle.pick(Pick::CheckUpdates);
    a.fake.wait("check https://a:1");
    a.set("", "", false);
    tx.send(()).unwrap();
    std::thread::sleep(PAST_DELAY);
    assert_eq!(a.checks("releases"), 0);
    // 사용자가 물은 것은 말없이 사라지지 않는다.
    let v = a.rt.block_on(a.handle.dialog()).expect("답이 없다");
    assert_eq!(v.title, "업데이트 확인 실패");
    assert!(v.body.contains("다시 확인하면 GitHub"), "{}", v.body);
    a.press(Button::Close);
    a.handle.pick(Pick::CheckUpdates);
    a.fake.wait("check releases");
}

/// 서버를 빼면서 날마다의 확인을 켰으면 묻던 것을 잇는다. 사용자가 묻지 않은 것은 말하지 않는다.
#[test]
fn leaving_a_server_goes_on_only_with_consent() {
    for (picked, on) in [(true, Some(true)), (false, None)] {
        let (tx, rx) = std::sync::mpsc::channel();
        let a = App::with(&[], None, Hooks::default(), HOUR, |w| {
            w.check_wait = Some(rx)
        });
        a.handle.launch();
        if picked {
            a.fake.wait("notifications");
            a.handle.pick(Pick::CheckUpdates);
        }
        a.fake.wait("check https://a:1");
        a.set("", "", on);
        tx.send(()).unwrap();
        if picked {
            a.fake.wait("check releases");
            assert_eq!(a.title(), "업데이트 없음");
        } else {
            std::thread::sleep(PAST_DELAY);
            assert_eq!((a.checks("releases"), a.front()), (0, None));
        }
    }
}

/// 키를 읽지 못하면 서버를 쓰는지 모른다 — 서버 주소를 넣으라고 하지 않는다.
#[test]
fn a_key_that_could_not_be_read_is_told() {
    for (unreadable, body) in [
        (false, "설정에서 서버 주소를"),
        (true, "저장된 키를 읽지 못해"),
    ] {
        let a = App::with(&[], Some(KEY), Hooks::default(), HOUR, |w| {
            w.saved = Some(Settings::default());
            w.check_fails = Some(Text::key("update.network"));
        });
        a.store.lock().refuse_read = unreadable;
        a.handle.launch();
        a.fake.wait("notifications");
        a.handle.pick(Pick::CheckUpdates);
        assert_eq!(a.title(), "업데이트 확인 실패");
        let v = a.rt.block_on(a.handle.dialog()).unwrap();
        assert!(v.body.contains(body), "{unreadable} {}", v.body);
        assert_eq!(a.checks("releases"), 0);
    }
}

/// 설정 창을 열어 둔 채 묻는 창에서 답했다. 그 뒤 설정 창에서 다른 것을 저장해도 답은 남는다.
#[test]
fn an_answer_given_while_the_settings_are_open_is_kept() {
    let a = App::serverless(Settings::default(), |_| {});
    a.handle.focused(true);
    a.answered(End::Finished);
    assert!(a.fake.at("settings changed").is_none());
    a.press(Button::Choice(0));
    a.fake.wait("check releases");
    a.set("", "", None);
    assert_eq!(a.settings.get().update_check, Some(true));
    let v = a.rt.block_on(a.handle.settings()).unwrap();
    assert!(v.update_check);
    // 열려 있는 설정 창도 다시 읽는다.
    a.fake.wait("settings changed");
}

#[test]
fn the_daily_check_can_be_changed_in_the_settings() {
    let a = App::serverless(Settings::default(), |_| {});
    let shown = || a.rt.block_on(a.handle.settings()).unwrap().update_check;
    // 다른 것만 저장하면 답하지 않은 채로 남는다.
    a.set("", "", false);
    assert_eq!((shown(), a.settings.get().update_check), (false, None));
    a.set("", "", true);
    assert_eq!((shown(), a.settings.get().update_check), (true, Some(true)));
    a.fake.wait("check releases");
    a.set("", "", false);
    assert_eq!(
        (shown(), a.settings.get().update_check),
        (false, Some(false))
    );
    a.handle.focused(true);
    a.answered(End::Finished);
    assert_eq!((a.front(), a.checks("releases")), (None, 1));
}

/// 대화 창은 창을 띄우지 않고 새 판을 말하고, 누르면 메뉴처럼 먼저 묻는다.
#[test]
fn the_chat_window_tells_the_new_version_and_asks_before_fetching() {
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let a = App::with(&[], Some(KEY), Hooks::default(), HOUR, |w| {
        w.update = Some(newer("0.9.0"));
        w.fetch_wait = Some(wait);
        w.fetch_fails = Some(Text::key("update.network"));
    });
    assert_eq!(a.chat().update, None);
    a.handle.launch();
    assert_eq!(a.title(), FOUND);
    let told = |fetching| {
        Some(NewVersion {
            version: "0.9.0".into(),
            fetching,
        })
    };
    assert_eq!(a.chat().update, told(false));
    assert!(a.fake.at("chat changed").is_some(), "화면에 알리지 않았다");
    // 이미 묻고 있으면 그 창을 앞으로 가져온다.
    a.handle.chat_update();
    a.fake.wait("raise dialog");
    a.press(Button::Choice(1));
    assert_eq!((a.front(), a.chat().update), (None, told(false)));
    a.handle.chat_update();
    a.until("다시 물음", |a| a.front().is_some());
    assert_eq!(a.title(), FOUND);
    assert!(!a.fake.all().iter().any(|l| l.starts_with("fetch")));
    a.press(Button::Choice(0));
    a.fake.wait("fetch https://a:1 OpenMake-Code-0.9.0.dmg");
    assert_eq!(a.chat().update, told(true));
    go.send(()).unwrap();
    a.until("받지 못함", |a| a.chat().update == told(false));
}

#[test]
fn a_new_version_found_while_working_does_not_open_a_window() {
    let every = Duration::from_millis(100);
    let a = App::with(&[], Some(KEY), Hooks::default(), every, |_| {});
    a.handle.launch();
    a.handle.chat_folder("/c".into());
    a.fake.wait("show chat");
    a.talk(Msg::Opened(head()));
    let sent = a.rt.block_on(a.handle.chat_send("질문".into(), None));
    assert_eq!(sent.unwrap().text, None);
    a.fake.lock().update = Some(newer("0.9.0"));
    a.until("새 판을 앎", |a| a.chat().update.is_some());
    let n = a.checks("https://a:1");
    a.until("거듭 확인", |a| a.checks("https://a:1") >= n + 3);
    assert_eq!(a.front(), None, "일하는 중에 창을 띄웠다");
    // 일이 끝난 뒤의 확인은 묻는다.
    a.talk(done(End::Finished));
    a.until("물음", |a| a.front().as_deref() == Some(FOUND));
}

/// 기동 때의 자동 확인이 나갈 때를 넘긴다 — 뒤에 켠 앱이 물을 때까지 기다린다.
fn after_the_first_look() {
    let due = Settings {
        update_check: Some(true),
        ..Settings::default()
    };
    App::serverless(due, |_| {}).fake.wait("check releases");
}

/// "나중에" 한 새 판은 앱을 다시 켜도 GitHub 에 묻지 않고 메뉴와 대화 창에 남는다.
#[test]
fn a_version_put_off_is_still_there_after_restarting() {
    let allowed = Settings {
        update_check: Some(true),
        ..Settings::default()
    };
    let a = App::serverless(allowed, |w| w.update = Some(newer("0.9.0")));
    assert_eq!(a.title(), FOUND);
    a.press(Button::Choice(1));
    let saved = a.settings.get();
    assert_eq!(saved.update_found.as_deref(), Some("0.9.0"));
    let b = App::serverless(saved, |w| w.update = Some(newer("0.9.1")));
    b.until("메뉴에 남음", |b| b.update_item().contains("0.9.0"));
    let told = NewVersion {
        version: "0.9.0".into(),
        fetching: false,
    };
    assert_eq!(b.chat().update, Some(told));
    after_the_first_look();
    assert_eq!((b.asked(), b.front()), (vec![], None));
    // 적힌 이름만 믿고 받지 않는다 — 누르면 다시 확인하고, 그때의 판을 묻는다.
    b.handle.pick(Pick::CheckUpdates);
    assert_eq!(b.title(), "새 버전 v0.9.1 이 있습니다 (현재 v0.8.0)");
    assert_eq!(b.checks("releases"), 1);
    assert!(!b.fake.all().iter().any(|l| l.starts_with("fetch")));
    assert_eq!(b.settings.get().update_found.as_deref(), Some("0.9.1"));
}

#[test]
fn what_is_not_a_newer_version_is_not_shown_after_restarting() {
    let long = format!("0.9.{}", "1".repeat(17));
    for odd in [
        "0.8.0", "0.7.9", "v0.9.0", "0.9.0-rc", "0.9.0\n", "９.0", "1..2", ".9", ".", " ", &long,
    ] {
        let saved = Settings {
            update_found: Some(odd.into()),
            ..Settings::default()
        };
        let a = App::serverless(saved, |_| {});
        a.until("지움", |a| a.settings.get().update_found.is_none());
        assert_eq!(a.chat().update, None, "{odd}");
    }
}

/// 서버를 쓰면 GitHub 에서 찾아 둔 것을 말하지 않는다. 바꿔 넣을 수 없는 자리에서도 설치를 약속하지 않는다.
#[test]
fn a_noted_version_is_only_for_a_serverless_app_that_can_be_replaced() {
    let noted = |server: &str| Settings {
        server: server.into(),
        update_found: Some("0.9.0".into()),
        ..Settings::default()
    };
    let a = App::serverless(noted("https://a:1"), |w| {
        w.check_fails = Some(Text::key("update.network"));
    });
    a.fake.wait("check https://a:1");
    let b = App::serverless(noted(""), |w| w.place = Some(Place::ReadOnly));
    after_the_first_look();
    for x in [a, b] {
        assert_eq!(x.chat().update, None);
        assert_eq!(x.settings.get(), noted(&x.settings.get().server));
    }
}

#[test]
fn github_taking_a_version_back_clears_what_was_noted() {
    for said in [
        Choice::None,
        Choice::Latest,
        Choice::Refused("0.9.0".into()),
    ] {
        let saved = Settings {
            update_found: Some("0.9.0".into()),
            ..Settings::default()
        };
        let a = App::serverless(saved, |w| w.update = Some(said));
        a.until("메뉴에 남음", |a| a.chat().update.is_some());
        a.handle.pick(Pick::CheckUpdates);
        a.until("지움", |a| a.settings.get().update_found.is_none());
        assert_eq!(a.chat().update, None);
    }
}

/// 답이 오기 전에 앱을 껐다 켜면 한 시간 뒤에 다시 묻는다. 답을 받은 날에는 더 묻지 않는다.
#[test]
fn quitting_before_github_answers_does_not_lose_the_day() {
    let (go, wait) = std::sync::mpsc::channel();
    let allowed = Settings {
        update_check: Some(true),
        ..Settings::default()
    };
    let before = seconds(SystemTime::now());
    let a = App::serverless(allowed, |w| w.check_wait = Some(wait));
    a.fake.wait("check releases");
    let early = a.settings.get();
    let at = early.update_asked_at.unwrap();
    let hour_left = before - (DAY - HOUR).as_secs();
    assert!(
        (hour_left..hour_left + 60).contains(&at),
        "{at} {hour_left}"
    );
    go.send(()).unwrap();
    a.until("온전한 때", |a| {
        a.settings.get().update_asked_at.unwrap() >= before
    });
    let hour_later = Settings {
        update_asked_at: Some(at - HOUR.as_secs()),
        ..early
    };
    App::serverless(hour_later, |_| {})
        .fake
        .wait("check releases");
}

/// 쓰던 글이 있으면 날마다 확인할지 묻지 않고 다음 답까지 미룬다.
#[test]
fn writing_holds_the_daily_question() {
    let a = App::serverless(Settings::default(), |_| {});
    a.handle.focused(true);
    a.answered(End::Failed);
    assert_eq!(a.say("질문"), None);
    a.handle.writing(true);
    a.talk(done(End::Finished));
    a.chat();
    assert_eq!(a.front(), None);
    // 화면이 아직 비우지 못한 보낸 글은 쓰던 글이 아니다 — 답이 화면보다 먼저 와도 묻는다.
    a.answered(End::Finished);
    assert_eq!(a.front().as_deref(), Some(DAILY));
}
