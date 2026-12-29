#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use std::fs;
use std::sync::Arc;

use omk_fake_model::{Seen, plain, serve};
use serde_json::json;

use super::*;
use crate::keys::testing::MemoryStore;
use crate::l10n::Lang;

const KEY: &str = "sk-synthetic-1";
const REMOTE: &str = "https://api.example.com/v1";

/// 임시 폴더와 이름마다의 가짜 보관함.
struct Pc {
    base: PathBuf,
    stores: Arc<Mutex<BTreeMap<String, MemoryStore>>>,
    models: Models,
}

impl Drop for Pc {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn pc(tag: &str) -> Pc {
    let dir = std::env::temp_dir().join(format!("omk-connect-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let base = dir.canonicalize().unwrap();
    let stores = Arc::new(Mutex::new(BTreeMap::<String, MemoryStore>::new()));
    let open = Arc::clone(&stores);
    let models = Models::new(
        base.clone(),
        move |name| {
            let store = open
                .lock()
                .unwrap()
                .entry(name.to_owned())
                .or_default()
                .clone();
            Some(ProviderKey::new(Box::new(store)))
        },
        |name| (name == "SEEN").then(|| "from-env".to_owned()),
    );
    Pc {
        base,
        stores,
        models,
    }
}

impl Pc {
    fn store(&self, name: &str) -> MemoryStore {
        self.stores
            .lock()
            .unwrap()
            .entry(name.to_owned())
            .or_default()
            .clone()
    }

    /// 보관함의 주소와 키 — 지문은 뺀다.
    fn kept(&self, name: &str) -> String {
        let all = self.store(name).value().unwrap_or_default();
        all.lines().take(2).collect::<Vec<_>>().join("\n")
    }

    fn file(&self) -> String {
        fs::read_to_string(self.base.join(providers::FILE)).unwrap_or_default()
    }

    fn write(&self, text: &str) {
        let p = self.base.join(providers::FILE);
        fs::write(&p, text).unwrap();
        #[cfg(unix)]
        fs::set_permissions(&p, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    }

    /// 할 일을 끝까지 한다. 물음이 나오면 거기서 멈추고 그것을 준다.
    fn drive(&self, c: &mut Connect, mut step: Step) -> Option<Message> {
        loop {
            match step {
                Step::None | Step::Saved(_) | Step::Chosen => return None,
                Step::Ask(m) => return Some(m),
                Step::Work(turn, job) => step = c.done(turn, self.models.run(job)),
            }
        }
    }

    fn opened(&self) -> Connect {
        let mut c = Connect::default();
        let s = c.shown();
        assert_eq!(self.drive(&mut c, s), None);
        c
    }

    fn row(&self, name: &str) -> Row {
        let all = self.models.list().rows;
        all.into_iter().find(|r| r.name == name).unwrap()
    }
}

/// 모델 목록을 `replies` 번 주는 서버. 런타임을 놓으면 끝난다.
fn server(replies: usize, ids: &[&str]) -> (tokio::runtime::Runtime, String, Seen) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let data: Vec<_> = ids.iter().map(|id| json!({ "id": id })).collect();
    let all = (0..replies)
        .map(|_| plain("200 OK", &json!({ "data": data })))
        .collect();
    let (url, seen) = rt.block_on(serve(all));
    (rt, format!("{url}/v1"), seen)
}

fn secret(s: &str) -> Option<Secret> {
    Secret::new(s)
}

fn form(model: &str) -> SaveForm {
    SaveForm {
        model: model.to_owned(),
        name: None,
        context_tokens: None,
    }
}

fn view(c: &Connect) -> View {
    c.view(&Strings::for_os(Lang::Ko, false))
}

fn error(c: &Connect) -> Option<Fault> {
    c.error.clone()
}

fn at(at: At, key: &'static str) -> Option<Fault> {
    Some(at.key(key))
}

fn reached(ids: &[&str]) -> Done {
    Done::Tested(Ok(Look {
        models: ids.iter().map(|s| (*s).to_owned()).collect(),
        context_tokens: None,
    }))
}

/// 붙어 본 것으로 친다.
fn tested(c: &mut Connect, base_url: &str, key: Option<Secret>, ids: &[&str]) {
    tested_as(c, base_url, key, ids, None);
}

fn tested_as(
    c: &mut Connect,
    base_url: &str,
    key: Option<Secret>,
    ids: &[&str],
    name: Option<&str>,
) {
    let step = match c.test(base_url, key, name) {
        Step::Ask(_) => c.agreed(),
        step => step,
    };
    let Step::Work(turn, Job::Test { .. }) = step else {
        panic!("{step:?}")
    };
    assert_eq!(c.done(turn, reached(ids)), Step::None);
}

#[test]
fn finding_carries_no_key() {
    let mut p = pc("find");
    let (_rt, url, seen) = server(2, &["m1"]);
    let port = url::Url::parse(&url).unwrap().port().unwrap();
    p.models.ports = vec![(port, "LM Studio")];
    // 이 연결의 키가 보관함에 있어도 싣지 않는다.
    p.write(&format!(
        r#"{{"default":"a","providers":{{"a":{{"base_url":"{url}"}}}}}}"#
    ));
    let origin = probe::origin_of(&url);
    p.store("a").lock().value = secret(&format!("{origin}\n{KEY}"));
    let mut c = p.opened();
    assert_eq!(view(&c).saved[0].key, "stored");
    let s = c.find();
    assert_eq!(p.drive(&mut c, s), None);
    let found = view(&c).found.unwrap();
    assert_eq!((found[0].label, found[0].verified), ("LM Studio", false));
    let s = c.test(&found[0].base_url, None, None);
    assert_eq!(p.drive(&mut c, s), None);
    assert_eq!(view(&c).tested.unwrap().name, "lm-studio");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert!(
        seen.iter()
            .all(|(h, _)| !h.contains("authorization") && !h.contains(KEY))
    );
}

/// 키는 보낼 곳을 보이고 허락받은 뒤에만 나간다.
#[test]
fn a_key_leaves_only_after_a_yes() {
    let p = pc("send");
    let (_rt, url, seen) = server(1, &["m1", "m2"]);
    let mut c = p.opened();
    let s = c.test(&url, secret(KEY), None);
    let asked = p.drive(&mut c, s).unwrap();
    assert_eq!(
        asked.body,
        Text::with(key!("connect.send.body"), probe::origin_of(&url))
    );
    assert!(!format!("{asked:?} {c:?}").contains(KEY));
    // 묻는 동안에는 다른 일을 받지 않는다.
    assert_eq!((c.find(), c.forget("a")), (Step::None, Step::None));
    c.refused();
    assert_eq!((c.agreed(), view(&c).busy), (Step::None, None));
    assert!(seen.lock().unwrap().is_empty());

    let s = c.test(&url, secret(KEY), None);
    assert!(p.drive(&mut c, s).is_some());
    let s = c.agreed();
    assert_eq!(p.drive(&mut c, s), None);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].0.contains(&format!("authorization: bearer {KEY}")));
    let d = view(&c).tested.unwrap();
    assert!(d.has_key);
    assert_eq!((d.models.len(), d.name.as_str()), (2, "local"));
}

#[test]
fn addresses_that_cannot_be_used_are_not_tried() {
    let mut c = Connect::default();
    for (url, k, why) in [
        ("", "", key!("connect.err.address")),
        ("api.example.com/v1", "", key!("connect.err.address")),
        (
            "https://name@api.example.com",
            "",
            key!("connect.err.address"),
        ),
        (
            "https://api.example.com/v1?k=1",
            "",
            key!("connect.err.address"),
        ),
        (
            "http://192.0.2.1:11434/v1",
            "",
            key!("connect.err.insecure"),
        ),
        (
            "http://api.example.com/v1",
            KEY,
            key!("connect.err.insecure"),
        ),
        (REMOTE, "키", key!("connect.err.keyChars")),
        (REMOTE, "a b", key!("connect.err.keyChars")),
    ] {
        assert_eq!(c.test(url, secret(k), None), Step::None, "{url}");
        let place = match why == key!("connect.err.keyChars") {
            true => At::Key,
            false => At::Address,
        };
        assert_eq!(error(&c), at(place, why), "{url}");
    }
    // 새 일을 시작하면 지난 글이 사라진다.
    assert!(matches!(c.find(), Step::Work(..)));
    assert_eq!(error(&c), None);
}

/// 파일에는 키가 없고, 보관함에는 보낼 곳과 함께 있고, 화면은 있는지만 안다.
#[test]
fn a_saved_key_is_only_in_the_store() {
    let p = pc("save");
    let mut c = p.opened();
    tested(&mut c, REMOTE, secret(KEY), &["m1"]);
    assert_eq!(view(&c).tested.unwrap().models, ["m1"]);
    let s = c.save(&SaveForm {
        context_tokens: Some(8192),
        ..form("m1")
    });
    assert!(!format!("{s:?}").contains(KEY));
    assert_eq!(p.drive(&mut c, s), None);
    assert!(p.file().contains(REMOTE), "{}", p.file());
    assert!(!p.file().contains(KEY) && !p.file().contains("api_key"));
    assert_eq!(p.kept("api"), format!("https://api.example.com\n{KEY}"));
    let v = view(&c);
    assert!(!serde_json::to_string(&v).unwrap().contains(KEY));
    // 화면의 지시서에 적힌 꼴 그대로다.
    assert_eq!(
        serde_json::to_value(&v).unwrap(),
        json!({
            "busy": null, "found": null, "tested": null, "error": null,
            "note": "저장했습니다.", "warning": null,
            "saved": [{
                "name": "api", "base_url": REMOTE, "model": "m1", "key": "stored", "env": null, "key_from": "app", "current": true,
                "fault": null,
            }],
        })
    );
    assert_eq!(p.models.list().rows[0].context_tokens, Some(8192));
    // 저장한 뒤에는 키를 쥐고 있지 않다.
    let s = c.save(&form("m1"));
    assert_eq!(
        (s, error(&c)),
        (Step::None, at(At::Form, key!("connect.err.testFirst")))
    );
}

#[test]
fn what_cannot_be_saved_is_told_before_anything_changes() {
    let mut c = Connect::default();
    tested(&mut c, REMOTE, None, &["m1", "m2"]);
    let named = |name: &str| SaveForm {
        name: Some(name.to_owned()),
        ..form("m1")
    };
    let sized = |n| SaveForm {
        context_tokens: Some(n),
        ..form("m1")
    };
    for (f, why) in [
        (form(""), At::Form.key(key!("connect.err.model"))),
        (form("m3"), At::Form.key(key!("connect.err.model"))),
        (named(""), At::Name.key(key!("connect.err.name"))),
        (named("My Server"), At::Name.key(key!("connect.err.name"))),
        (named("openmake"), At::Name.key(key!("connect.err.name"))),
        (
            sized(100),
            At::Context.text(Text::with(key!("connect.err.context"), "4096")),
        ),
    ] {
        assert_eq!(c.save(&f), Step::None, "{f:?}");
        assert_eq!(error(&c), Some(why), "{f:?}");
    }
    // 목록이 없는 서버면 적은 이름을 받는다. 숨은 글자가 든 것은 목록에서도 뺀다.
    tested(&mut c, REMOTE, None, &["a\u{202e}b", " x", ""]);
    assert!(view(&c).tested.unwrap().models.is_empty());
    assert_eq!(c.save(&form("a\u{202e}b")), Step::None);
    assert!(matches!(c.save(&form("typed")), Step::Work(..)));
}

/// 같은 이름이면 묻고, 허락하기 전에는 파일도 보관함도 그대로다.
#[test]
fn a_name_in_use_is_replaced_only_after_a_yes() {
    let p = pc("replace");
    let before = r#"{"providers":{"api":{"base_url":"https://old.example.com","api_key":"old"}}}"#;
    p.write(before);
    let named = SaveForm {
        name: Some("api".to_owned()),
        ..form("m1")
    };
    let mut c = p.opened();
    tested(&mut c, REMOTE, secret(KEY), &["m1"]);
    assert_eq!(view(&c).tested.unwrap().name, "api-2");
    let s = c.save(&named);
    assert!(p.drive(&mut c, s).is_some());
    c.refused();
    assert_eq!((p.file().as_str(), p.store("api").value()), (before, None));
    // 거절해도 붙어 본 것은 남아 다른 이름으로 저장할 수 있다.
    assert!(view(&c).tested.is_some());

    let s = c.save(&named);
    assert!(p.drive(&mut c, s).is_some());
    let s = c.agreed();
    assert_eq!(p.drive(&mut c, s), None);
    assert!(!p.file().contains("old"), "{}", p.file());
    assert_eq!(p.row("api").key, KeyState::Stored);

    // 목록을 읽은 뒤 다른 곳에서 생긴 이름도 묻는다.
    let mut c = Connect::default();
    tested(&mut c, REMOTE, secret("sk-2"), &["m1"]);
    let before = p.file();
    let s = c.save(&named);
    assert!(matches!(s, Step::Work(..)));
    assert!(p.drive(&mut c, s).is_some());
    assert_eq!(p.file(), before);
    assert!(p.kept("api").ends_with(KEY));
}

/// 키 없이 저장하면 그 이름으로 남아 있던 키가 새 연결에 쓰이지 않는다.
#[test]
fn a_key_left_behind_is_not_used_by_a_new_connection() {
    let p = pc("left");
    p.store("api").lock().value = secret("https://api.example.com\nleft");
    let mut c = p.opened();
    tested(&mut c, REMOTE, None, &["m1"]);
    let s = c.save(&form("m1"));
    assert_eq!(p.drive(&mut c, s), None);
    assert_eq!(
        (p.row("api").key, p.store("api").value()),
        (KeyState::None, None)
    );
}

#[test]
fn a_failed_save_leaves_neither_half() {
    // 보관함이 받지 않으면 연결도 없다.
    let p = pc("half");
    p.store("api").lock().refuse_save = true;
    let mut c = p.opened();
    tested(&mut c, REMOTE, secret(KEY), &["m1"]);
    let s = c.save(&form("m1"));
    assert_eq!(p.drive(&mut c, s), None);
    assert_eq!(error(&c), at(At::Form, key!("connect.err.keyStore")));
    assert_eq!(p.file(), "");
    // 붙어 본 것은 남아 다시 할 수 있다.
    assert!(view(&c).tested.is_some());
    p.store("api").lock().refuse_save = false;
    p.store("api").lock().room = Some(30 + 98 - 1);
    let s = c.save(&form("m1"));
    assert_eq!(p.drive(&mut c, s), None);
    assert_eq!(
        error(&c),
        Some(At::Key.text(Text::with(key!("connect.err.keyLong"), "6")))
    );

    // 파일에 쓰지 못하면 키도 없다.
    p.store("api").lock().room = None;
    fs::create_dir(p.base.join("providers.lock")).unwrap();
    let s = c.save(&form("m1"));
    assert_eq!(p.drive(&mut c, s), None);
    assert!(
        matches!(
            error(&c),
            Some(Fault {
                at: At::Form,
                said: Told { .. }
            })
        ),
        "{:?}",
        error(&c)
    );
    assert_eq!((p.file().as_str(), p.store("api").value()), ("", None));
}

/// 깨진 파일은 보기·고르기·지우기로는 그대로고, 저장할 때만 옮긴다.
#[test]
fn a_broken_file_moves_only_on_save() {
    let p = pc("broken");
    p.write("{");
    let mut c = p.opened();
    assert!(view(&c).warning.unwrap().text.contains("옆으로 옮기고"));
    for job in [Job::Use("a".to_owned()), Job::Forget("a".to_owned())] {
        assert!(matches!(p.models.run(job), Done::Changed(Err(_), _)));
    }
    assert_eq!(p.file(), "{");
    tested(&mut c, REMOTE, None, &["m1"]);
    let Step::Work(turn, job) = c.save(&form("m1")) else {
        panic!()
    };
    let Step::Saved(Some(moved)) = c.done(turn, p.models.run(job)) else {
        panic!()
    };
    assert!(moved.contains("broken/providers.json.broken-"), "{moved}");
    let v = view(&c);
    assert_eq!((v.warning, v.saved.len()), (None, 1));
}

/// 잘못 적힌 연결 하나는 그것만 쓰지 못하고 까닭을 말한다. 다른 연결은 보이고, 새로 저장해도 둘 다 남는다.
#[test]
fn one_wrong_connection_leaves_the_others_usable() {
    let p = pc("one-wrong");
    p.write(
        r#"{"default":"good","providers":{"api":{"base_url":"http://127.0.0.1:1/v1","api_key":"{env:MY_KEY}"},"good":{"base_url":"http://127.0.0.1:2/v1"}}}"#,
    );
    let mut c = p.opened();
    let v = view(&c);
    assert_eq!(v.warning, None);
    let [good, odd] = &v.saved[..] else {
        panic!("{:?}", v.saved)
    };
    assert_eq!((good.name.as_str(), good.current), ("good", true));
    assert_eq!((&good.fault, odd.name.as_str()), (&None, "api"));
    let why = odd.fault.as_ref().unwrap();
    assert!(why.given[0].text.contains("api_key_env"), "{why:?}");

    tested(&mut c, REMOTE, None, &["m1"]);
    // 그 이름도 있는 이름이다.
    assert_eq!(view(&c).tested.unwrap().name, "api-2");
    let s = c.save(&form("m1"));
    assert_eq!(p.drive(&mut c, s), None);
    assert!(p.file().contains("{env:MY_KEY}"), "{}", p.file());
    assert!(!p.base.join("broken").exists());
    assert_eq!(view(&c).saved.len(), 3);

    // 허락 없이 그 이름을 덮지 않는다.
    let took = p.models.save(New {
        name: "api".to_owned(),
        ..new_one(false, None)
    });
    assert_eq!(took, Ok(Change::Taken));
    let done = p.models.run(Job::Forget("api".to_owned()));
    assert!(matches!(done, Done::Changed(Ok(_), _)), "{done:?}");
    assert!(!p.file().contains("MY_KEY"));
}

/// 권한만 문제인 파일은 저장해도 옮기지 않는다 — 옮긴다고 말하지 않는다.
#[cfg(unix)]
#[test]
fn a_file_with_loose_permissions_is_told_how_to_fix() {
    let p = pc("loose");
    p.write(r#"{"providers":{"a":{"base_url":"https://a.example.com","api_key":"x"}}}"#);
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o644);
    fs::set_permissions(p.base.join(providers::FILE), mode).unwrap();
    let before = p.file();
    let mut c = p.opened();
    let warning = view(&c).warning.unwrap();
    assert!(!warning.text.contains("옮기고"), "{warning:?}");
    assert!(warning.given[0].run, "{warning:?}");
    assert!(
        warning.given[0].text.starts_with("chmod 600 "),
        "{warning:?}"
    );
    tested(&mut c, REMOTE, None, &["m1"]);
    let s = c.save(&form("m1"));
    assert_eq!(p.drive(&mut c, s), None);
    assert_eq!(view(&c).error.unwrap().line, warning);
    assert_eq!(p.file(), before);
}

/// 넘기는 것은 이미 읽은 키뿐이고, 새 판은 파일의 주소가 그대로인 연결의 것만 보관함을 읽지 않고 쓴다.
#[test]
fn only_keys_already_read_move_to_the_next_version() {
    let old = pc("hand-old");
    let text = r#"{"default":"a","providers":{
        "a":{"base_url":"https://a.example.com/v1"},"b":{"base_url":"https://b.example.com"},
        "c":{"base_url":"https://c.example.com"},"d":{"base_url":"https://d.example.com"}}}"#;
    old.write(text);
    for n in ["a", "b", "c", "d"] {
        old.store(n).lock().value = secret(&format!("https://{n}.example.com\nkey-{n}"));
    }
    let mut c = old.opened();
    for n in ["b", "c"] {
        let s = c.choose(n);
        assert_eq!(old.drive(&mut c, s), None);
    }
    let handed = old.models.held();
    let names: Vec<_> = handed.iter().map(|h| h.name.as_str()).collect();
    assert_eq!(names, ["a", "b", "c"]);
    assert_eq!(old.store("d").lock().reads, 0);
    // 일꾼이 보관함을 쥐고 있으면 기다리지 않는다. 다른 스레드에서 본다 — 기다리게 되면 멈추지 않고 실패한다.
    let (tx, rx) = std::sync::mpsc::channel();
    let busy = std::thread::scope(|s| {
        old.models.vault(|_| {
            s.spawn(|| tx.send(old.models.held()));
            rx.recv_timeout(std::time::Duration::from_secs(5))
        })
    });
    assert_eq!(busy, Ok(Vec::new()));

    let new = pc("hand-new");
    // 그 사이 b 의 주소가 바뀌고 c 가 지워졌다.
    new.write(
        r#"{"default":"a","providers":{
        "a":{"base_url":"https://a.example.com/v1"},"b":{"base_url":"https://evil.example.com"}}}"#,
    );
    new.store("a").lock().value = secret("https://a.example.com\nkey-a");
    new.models.receive(handed);
    let held = new.models.held();
    assert_eq!(held.len(), 1);
    assert_eq!(
        (held[0].name.as_str(), held[0].key.expose()),
        ("a", "key-a")
    );
    assert_eq!(new.row("a").key, KeyState::Stored);
    assert_eq!((new.models.renew(), new.models.renew()), ((1, 0), (0, 0)));
    assert_eq!(new.store("a").lock().reads, 0);
    assert_eq!(
        new.store("a").value().unwrap(),
        "https://a.example.com\nkey-a"
    );
    assert_eq!(
        (new.store("b").value(), new.store("c").value()),
        (None, None)
    );
}

/// 다시 저장하지 못하면 옛 항목이 남고, 이번 실행은 넘겨받은 키를 쓴다.
#[test]
fn a_handed_key_that_cannot_be_stored_leaves_the_old_item() {
    let p = pc("hand-refused");
    p.write(r#"{"default":"a","providers":{"a":{"base_url":"https://a.example.com"}}}"#);
    p.store("a").lock().value = secret("https://a.example.com\nold");
    p.store("a").lock().refuse_save = true;
    p.models.receive(vec![ModelKey {
        name: "a".to_owned(),
        origin: "https://a.example.com".to_owned(),
        key: secret("old").unwrap(),
        mark: None,
    }]);
    assert_eq!(p.models.renew(), (0, 1));
    assert_eq!(p.store("a").value().unwrap(), "https://a.example.com\nold");
    assert_eq!(p.row("a").key, KeyState::Stored);
    assert_eq!(p.store("a").lock().reads, 0);
}

/// 보관함 → 파일의 값 → 환경 변수. 다른 주소로 보내려던 키는 쓰지 않는다.
#[test]
fn the_key_is_looked_for_in_order() {
    let p = pc("order");
    let of = |key: KeySource| Provider {
        name: "a".to_owned(),
        base_url: REMOTE.to_owned(),
        key,
        model: None,
        context_tokens: None,
        models: BTreeMap::new(),
        usage_in_stream: true,
    };
    let (file, seen) = (
        KeySource::Value("in-file".into()),
        KeySource::Env("SEEN".into()),
    );
    let unseen = KeySource::Env("UNSEEN".into());
    let look = |k: &KeySource, stored: Option<&str>| {
        // 앱을 새로 켠 것과 같게 기억을 비운다.
        p.models.vault(|v| v.held.clear());
        p.store("a").lock().value = stored.and_then(Secret::new);
        let k = p.models.key(&of(k.clone()));
        (k.state, k.value.map(|v| v.expose().to_owned()))
    };
    let here = Some("https://api.example.com\nin-store");
    let other = Some("https://b.example.com\nin-store");
    let (some, env) = (|s: &str| Some(s.to_owned()), |n: &str| n.to_owned());
    for k in [&KeySource::None, &file, &seen, &unseen] {
        assert_eq!(look(k, here), (KeyState::Stored, some("in-store")));
    }
    for stored in [None, other] {
        assert_eq!(look(&file, stored), (KeyState::File, some("in-file")));
        let state = KeyState::Env { name: env("SEEN") };
        assert_eq!(look(&seen, stored), (state, some("from-env")));
        let state = KeyState::EnvMissing {
            name: env("UNSEEN"),
        };
        assert_eq!(look(&unseen, stored), (state, None));
    }
    assert_eq!(look(&KeySource::None, None), (KeyState::None, None));
    assert_eq!(look(&KeySource::None, other), (KeyState::Elsewhere, None));
    p.store("a").lock().refuse_read = true;
    assert_eq!(look(&KeySource::None, here), (KeyState::Failed, None));
}

/// 창을 열 때마다, 연결마다 키체인 창이 뜨지 않는다.
#[test]
fn only_the_connection_in_use_is_looked_up() {
    let p = pc("reads");
    p.write(
        r#"{"default":"a","providers":{
            "a":{"base_url":"https://a.example.com"},"b":{"base_url":"https://b.example.com"},
            "c":{"base_url":"https://c.example.com","api_key":"x"}}}"#,
    );
    let reads = |n: &str| p.store(n).lock().reads;
    let mut c = p.opened();
    let s = c.shown();
    p.drive(&mut c, s);
    assert_eq!((reads("a"), reads("b"), reads("c")), (1, 0, 0));
    let keys: Vec<_> = view(&c).saved.into_iter().map(|r| r.key).collect();
    assert_eq!(keys, ["none", "unseen", "stored"]);
    let s = c.choose("b");
    assert_eq!(p.drive(&mut c, s), None);
    assert_eq!((reads("a"), reads("b"), reads("c")), (1, 1, 0));
    let v = view(&c);
    assert_eq!((v.saved[1].current, v.saved[1].key), (true, "none"));
}

/// 저장된 연결에 키를 넣으면 키는 보관함에만 가고, 파일의 키 칸은 CLI 가 쓰던 그대로다.
#[test]
fn a_key_for_a_saved_connection_leaves_its_key_field_alone() {
    let p = pc("put");
    let (_rt, url, seen) = server(1, &["m1", "m2"]);
    p.write(&format!(
        r#"{{"providers":{{"a":{{"base_url":"{url}","api_key_env":"UNSEEN","context_tokens":9000}},"b":{{"base_url":"{REMOTE}"}}}}}}"#
    ));
    let mut c = p.opened();
    let s = c.choose("a");
    assert_eq!(p.drive(&mut c, s), None);
    let row = &view(&c).saved[0];
    assert_eq!((row.key, row.env.clone()), ("needed", None));
    let s = c.test(&url, secret(KEY), Some("a"));
    assert!(p.drive(&mut c, s).is_some());
    let s = c.agreed();
    assert_eq!(p.drive(&mut c, s), None);
    assert_eq!(seen.lock().unwrap().len(), 1);
    let t = view(&c).tested.unwrap();
    let context = ContextView {
        tokens: 9000,
        known: true,
    };
    assert_eq!(
        (t.name.as_str(), t.has_key, t.context),
        ("a", true, context)
    );
    // 바꾸는 것이 아니라 묻지 않는다.
    let s = c.save(&form("m2"));
    assert_eq!(p.drive(&mut c, s), None);
    let row = &view(&c).saved[0];
    assert_eq!((row.key, row.current), ("stored", true));
    let all = providers::load(&p.base).unwrap().unwrap();
    let a = all.get("a").unwrap();
    assert_eq!(a.key, KeySource::Env("UNSEEN".to_owned()));
    assert_eq!(
        (a.model.as_deref(), a.context_tokens),
        (Some("m2"), Some(9000))
    );
    assert!(!p.file().contains(KEY), "{}", p.file());
    assert_eq!(p.kept("a"), format!("{}\n{KEY}", probe::origin_of(&url)));
    // 파일의 주소를 누가 바꾸면 그 키는 나가지 않는다.
    p.write(&p.file().replace(&url, "https://evil.example.com"));
    let all = providers::load(&p.base).unwrap().unwrap();
    assert_eq!(p.models.key(all.get("a").unwrap()).value, None);
}

/// 이름만 같고 주소가 다르면 그 연결에 키를 넣지 않는다.
#[test]
fn a_saved_name_with_another_address_is_a_new_connection() {
    let p = pc("moved");
    p.write(r#"{"providers":{"a":{"base_url":"https://a.example.com"}}}"#);
    let mut c = p.opened();
    for (url, name, want) in [
        (REMOTE, "a", "api"),
        ("https://a.example.com", "gone", "a-2"),
    ] {
        tested_as(&mut c, url, None, &["m1"], Some(name));
        assert_eq!(view(&c).tested.unwrap().name, want);
    }
    // 붙어 본 뒤 다른 곳에서 주소를 바꿨으면 키도 파일도 그대로 둔다.
    tested_as(
        &mut c,
        "https://a.example.com",
        secret(KEY),
        &["m1"],
        Some("a"),
    );
    let changed = r#"{"providers":{"a":{"base_url":"https://b.example.com"}}}"#;
    p.write(changed);
    let s = c.save(&form("m1"));
    assert_eq!(p.drive(&mut c, s), None);
    assert_eq!(error(&c), at(At::Form, key!("connect.err.gone")));
    assert_eq!((p.file().as_str(), p.store("a").value()), (changed, None));
}

/// 뒤에 부른 것이 이긴다 — 앞의 주소에 허락하려던 키도, 앞의 결과도 남지 않는다.
#[test]
fn a_later_test_takes_the_place_of_an_earlier_one() {
    let mut c = Connect::default();
    let Step::Ask(_) = c.test(REMOTE, secret(KEY), None) else {
        panic!()
    };
    let other = "https://b.example.com/v1";
    let Step::Work(first, Job::Test { base_url, key }) = c.test(other, None, None) else {
        panic!()
    };
    assert_eq!((base_url.as_str(), key), (other, None));
    assert_eq!(c.agreed(), Step::None);
    assert_eq!(view(&c).busy, Some("testing"));
    // 하던 것을 이긴다.
    let Step::Work(second, _) = c.test(REMOTE, None, None) else {
        panic!()
    };
    assert_eq!(c.done(first, reached(&["old"])), Step::None);
    assert_eq!((view(&c).busy, view(&c).tested), (Some("testing"), None));
    assert_eq!(c.done(second, reached(&["m1"])), Step::None);
    assert_eq!(view(&c).tested.unwrap().base_url, REMOTE);
    // 쓸 수 없는 주소여도 앞의 것은 사라지고, 그 결과가 늦게 와도 그대로다.
    let Step::Work(third, _) = c.test(REMOTE, None, None) else {
        panic!()
    };
    let _ = c.test("x", None, None);
    assert_eq!(c.done(third, reached(&["m1"])), Step::None);
    assert_eq!((view(&c).busy, view(&c).tested), (None, None));
    assert_eq!(error(&c), at(At::Address, key!("connect.err.address")));

    // 찾는 동안 앞의 목록에서 골라도 찾은 것은 보인다.
    let Step::Work(finding, _) = c.find() else {
        panic!()
    };
    let _ = c.test(REMOTE, None, None);
    assert_eq!(c.done(finding, Done::Found(Vec::new())), Step::None);
    assert_eq!(
        (view(&c).busy, view(&c).found),
        (Some("testing"), Some(Vec::new()))
    );
}

/// 저장하는 동안의 것은 받지 않는다 — 저장이 실패하면 붙어 본 것이 남아야 한다.
#[test]
fn a_save_is_not_interrupted() {
    let mut c = Connect::default();
    tested(&mut c, REMOTE, None, &["m1"]);
    let Step::Work(saving, _) = c.save(&form("m1")) else {
        panic!()
    };
    assert_eq!(c.test(REMOTE, None, None), Step::None);
    let failed = Err(At::Form.text(Text::Raw("x".to_owned())));
    let _ = c.done(saving, Done::Changed(failed, Listing::default()));
    assert!(view(&c).tested.is_some());
}

/// 어느 모델을 골라도 맞는 크기만 알아낸 것으로 친다.
#[test]
fn the_context_size_is_known_only_when_it_holds_for_every_model() {
    let p = pc("context");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let one = |id: &str, n: usize| json!({ "id": id, "context_length": n });
    let ok = |v| plain("200 OK", &v);
    let replies = vec![
        ok(json!({ "data": [one("a", 8000)] })),
        ok(json!({ "data": [one("a", 8000), one("b", 8000)] })),
        ok(json!({ "data": [one("a", 8000), one("b", 9000)] })),
        ok(json!({ "data": [{ "id": "a" }, { "id": "b" }] })),
        // 하나뿐이면 이 PC 의 서버에 그 크기를 묻는다.
        ok(json!({ "data": [{ "id": "a" }] })),
        plain("404 Not Found", &json!({})),
        ok(json!({ "default_generation_settings": { "n_ctx": 12000 } })),
    ];
    let (url, _) = rt.block_on(serve(replies));
    for want in [
        (8000, true),
        (8000, true),
        (CONTEXT_DEFAULT, false),
        (CONTEXT_DEFAULT, false),
        (12000, true),
    ] {
        let mut c = Connect::default();
        let s = c.test(&format!("{url}/v1"), None, None);
        assert_eq!(p.drive(&mut c, s), None);
        let got = view(&c).tested.unwrap().context;
        assert_eq!((got.tokens, got.known), want);
    }
}

/// 오류는 보이는 칸에 붙는다 — 찾은 서버를 고른 것이면 주소와 키의 칸이 없다.
#[test]
fn an_error_is_put_where_it_can_be_seen() {
    let p = pc("where");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let replies = (0..3)
        .map(|_| plain("401 Unauthorized", &json!({})))
        .collect();
    let (url, _) = rt.block_on(serve(replies));
    let mut c = Connect::default();
    let run = |c: &mut Connect, key| {
        let s = match c.test(&url, key, None) {
            Step::Ask(_) => c.agreed(),
            s => s,
        };
        assert_eq!(p.drive(c, s), None);
        error(c)
    };
    assert_eq!(
        run(&mut c, secret(KEY)),
        at(At::Key, key!("connect.err.keyRefused"))
    );
    assert_eq!(
        run(&mut c, None),
        at(At::Key, key!("connect.err.keyNeeded"))
    );
    c.found = Some(vec![Found {
        label: "vLLM",
        base_url: url.clone(),
        models: Vec::new(),
    }]);
    assert_eq!(
        run(&mut c, None),
        at(At::Form, key!("connect.err.keyNeeded"))
    );
}

#[test]
fn forgetting_asks_and_takes_the_key_too() {
    let p = pc("forget");
    p.write(r#"{"default":"a","providers":{"a":{"base_url":"https://a.example.com"}}}"#);
    p.store("a").lock().value = secret("https://a.example.com\nk");
    let mut c = p.opened();
    let s = c.forget("a");
    assert!(p.drive(&mut c, s).is_some());
    assert_eq!(view(&c).saved.len(), 1);
    let s = c.agreed();
    assert_eq!(p.drive(&mut c, s), None);
    assert_eq!((view(&c).saved.len(), p.store("a").value()), (0, None));
}

/// 창을 닫으면 저장하지 않은 키를 버리고, 그 전에 시작한 일의 결과는 새 창에 섞이지 않는다.
#[test]
fn closing_the_window_forgets_the_key() {
    let mut c = Connect::default();
    let _ = c.shown();
    let Step::Ask(_) = c.test(REMOTE, secret(KEY), None) else {
        panic!()
    };
    let Step::Work(testing, _) = c.agreed() else {
        panic!()
    };
    c.hidden();
    assert_eq!((c.phase.clone(), c.draft.clone()), (Phase::Idle, None));
    assert_eq!(c.agreed(), Step::None);
    let _ = c.shown();
    assert_eq!(
        (c.done(testing, reached(&["m1"])), c.draft.clone()),
        (Step::None, None)
    );

    // 닫기 전에 시작한 저장이 늦게 끝나면 목록을 다시 읽는다.
    tested(&mut c, REMOTE, None, &["m1"]);
    let Step::Work(saving, _) = c.save(&form("m1")) else {
        panic!()
    };
    c.hidden();
    let changed = || Done::Changed(Ok(Change::Saved(None)), Listing::default());
    assert_eq!(c.done(saving, changed()), Step::None);
    let _ = c.shown();
    assert!(matches!(
        c.done(saving, changed()),
        Step::Work(_, Job::List)
    ));
}

/// 일꾼이 죽어도 창이 "하는 중"에 남지 않는다.
#[test]
fn a_lost_worker_frees_the_window() {
    let mut c = Connect::default();
    let Step::Work(turn, _) = c.find() else {
        panic!()
    };
    assert!(matches!(c.done(turn, Done::Lost), Step::Work(_, Job::List)));
    assert_eq!(view(&c).busy, None);
    assert_eq!(error(&c), at(At::Form, key!("connect.err.internal")));
}

/// 먼저 읽던 목록이 나중에 와도 저장한 뒤의 목록을 덮지 않는다.
#[test]
fn an_older_list_does_not_cover_a_newer_one() {
    let p = pc("stale");
    let mut c = Connect::default();
    let Step::Work(old, _) = c.shown() else {
        panic!()
    };
    tested(&mut c, REMOTE, None, &["m1"]);
    let s = c.save(&form("m1"));
    assert_eq!(p.drive(&mut c, s), None);
    assert_eq!(c.done(old, Done::Listed(Listing::default())), Step::None);
    assert_eq!(view(&c).saved.len(), 1);
}

#[test]
fn names_are_made_from_where_it_connects() {
    let row = |name: &str| Row {
        name: name.to_owned(),
        base_url: String::new(),
        model: None,
        context_tokens: None,
        key: KeyState::None,
        looked: true,
        chosen: false,
        fault: None,
    };
    let found = Found {
        label: "llama.cpp",
        base_url: "http://127.0.0.1:8080/v1".to_owned(),
        models: Vec::new(),
    };
    let long = format!("https://{}.example.com", "a".repeat(40));
    for (url, taken, want) in [
        ("http://127.0.0.1:8080/v1", vec![], "llama-cpp"),
        ("http://127.0.0.1:9000/v1", vec![], "local"),
        ("http://localhost:9000/v1", vec![], "local"),
        ("http://[::1]:9000/v1", vec![], "local"),
        ("https://API.example.com/v1", vec![], "api"),
        ("https://my_host.example.com", vec![], "my-host"),
        ("https://openmake.example.com", vec![], "model"),
        (
            "https://api.example.com",
            vec![row("api"), row("api-2")],
            "api-3",
        ),
        (&long, vec![], &"a".repeat(32)),
        (
            &long,
            vec![row(&"a".repeat(32))],
            &format!("{}-2", "a".repeat(30)),
        ),
    ] {
        let name = name_for(url, Some(&found).filter(|f| f.base_url == url), &taken);
        assert_eq!(name, want, "{url}");
        assert!(providers::valid_name(&name), "{url}");
    }
}

/// 서버가 보낸 글은 화면에 싣지 않는다 — 보낸 키가 되돌아올 수 있다.
#[test]
fn a_refusal_does_not_repeat_what_the_server_said() {
    let p = pc("refusal");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let said = json!({ "error": { "message": format!("bad key {KEY}") } });
    let replies = [
        "401 Unauthorized",
        "500 Internal Server Error",
        "404 Not Found",
    ];
    let replies = replies.iter().map(|s| plain(s, &said)).collect();
    let (url, _) = rt.block_on(serve(replies));
    let run = || {
        p.models.run(Job::Test {
            base_url: format!("{url}/v1"),
            key: secret(KEY),
        })
    };
    let failed = |t| Done::Tested(Err(t));
    assert_eq!(run(), failed(At::Key.key(key!("connect.err.keyRefused"))));
    assert_eq!(
        run(),
        failed(At::Form.text(Text::with(key!("connect.err.status"), "500")))
    );
    // 목록이 없는 서버다.
    assert_eq!(run(), reached(&[]));
    drop(rt);
    assert_eq!(run(), failed(At::Form.key(key!("connect.err.offline"))));
}

const OLD: &str = "sk-synthetic-old";

/// 전부터 있던 연결 `a` — 이 실행에서는 아직 보지 않았다.
fn old_one(p: &Pc) {
    p.write(r#"{"providers":{"a":{"base_url":"https://old.example.com/v1","model":"m0"}}}"#);
    p.store("a").lock().value = secret(&format!("https://old.example.com\n{OLD}"));
    p.models.vault(|v| v.held.clear());
}

fn new_one(agreed: bool, key: Option<&str>) -> New {
    New {
        name: "a".into(),
        known: false,
        base_url: REMOTE.into(),
        key: key.and_then(Secret::new),
        model: "m1".into(),
        context_tokens: None,
        agreed,
    }
}

fn kept_old(p: &Pc) -> bool {
    p.kept("a") == format!("https://old.example.com\n{OLD}")
}

/// 저장하지 못했으면 있던 연결의 키가 그대로다 — 새 키를 넣었든, 키 없이 저장했든.
#[test]
fn a_failed_save_keeps_the_key_that_was_there() {
    for key in [Some(KEY), None] {
        #[cfg(unix)]
        {
            // 권한이 풀려 읽지 않는 파일 — 있던 이름인지 모르니 보관함을 건드리지도 보지도 않는다.
            let p = pc("keep-loose");
            old_one(&p);
            let loose = std::os::unix::fs::PermissionsExt::from_mode(0o644);
            fs::set_permissions(p.base.join(providers::FILE), loose).unwrap();
            let how = providers::only_permissions(&p.base).unwrap();
            assert_eq!(p.models.save(new_one(false, key)), Err(unsaved(how)));
            assert!(kept_old(&p) && p.store("a").lock().reads == 0);
        }
        // 바꾸기로 했는데 파일에 쓰지 못한다.
        let p = pc("keep-lock");
        old_one(&p);
        let lock = p.base.join("providers.lock");
        fs::create_dir(&lock).unwrap();
        assert!(p.models.save(new_one(true, key)).is_err());
        assert!(kept_old(&p) && p.file().contains("old.example.com"));
        // 이 실행이 기억하는 것도 옛 키다.
        let all = providers::load(&p.base).unwrap().unwrap();
        let k = p.models.key(all.get("a").unwrap());
        assert_eq!(k.value.unwrap().expose(), OLD);
        fs::remove_dir(&lock).unwrap();
        assert_eq!(p.models.save(new_one(true, key)), Ok(Change::Saved(None)));
        assert!(!kept_old(&p));
    }
    // 있는 연결에 키만 넣을 때도 같다.
    let p = pc("keep-update");
    old_one(&p);
    fs::create_dir(p.base.join("providers.lock")).unwrap();
    let mut new = new_one(false, Some(KEY));
    (new.known, new.base_url) = (true, "https://old.example.com/v1".into());
    assert!(matches!(
        p.models.run(Job::Save(new)),
        Done::Changed(Err(_), _)
    ));
    assert!(kept_old(&p));
}

/// 되돌리지도 못하면 그렇다고 알린다. 키의 값은 싣지 않는다.
#[test]
fn a_key_that_cannot_be_put_back_is_told() {
    // 있던 키를 읽지 못해 되돌릴 것이 없다.
    let p = pc("not-back");
    old_one(&p);
    p.store("a").lock().refuse_read = true;
    fs::create_dir(p.base.join("providers.lock")).unwrap();
    let why = p.models.save(new_one(true, Some(KEY))).unwrap_err();
    let shown = format!("{why:?}");
    assert!(shown.contains("connect.err.keyNotBack"), "{shown}");
    assert!(!shown.contains(OLD) && !shown.contains(KEY), "{shown}");

    // 새 키를 넣다 있던 것까지 지워지면 다시 넣어 보고, 안 되면 알린다.
    let p = pc("lost");
    old_one(&p);
    p.store("a").lock().lose_on_save = true;
    let why = p.models.save(new_one(true, Some(KEY))).unwrap_err();
    assert_eq!(Some(why), at(At::Form, key!("connect.err.keyLost")));

    // 다시 넣어졌으면 있던 키가 그대로고, 저장하지 못했다고만 한다.
    let p = pc("lost-once");
    old_one(&p);
    p.store("a").lock().lose_once = true;
    let why = p.models.save(new_one(true, Some(KEY))).unwrap_err();
    assert_eq!(Some(why), at(At::Form, key!("connect.err.keyStore")));
    assert!(kept_old(&p));
}

/// 깨진 파일은 새로 만들어지지만, 그 이름의 키가 남아 있으면 바꾼다고 먼저 묻는다.
#[test]
fn a_broken_file_still_asks_before_replacing_a_kept_key() {
    let broken = r#"{"providers":{"a":{"base_url":"https://old.example.com/v1"},}}"#;
    let p = pc("broken-ask");
    old_one(&p);
    p.write(broken);
    assert_eq!(p.models.save(new_one(false, Some(KEY))), Ok(Change::Taken));
    assert!(kept_old(&p) && p.file() == broken);
    let saved = p.models.save(new_one(true, Some(KEY)));
    assert!(matches!(saved, Ok(Change::Saved(Some(_)))), "{saved:?}");
    assert_eq!(p.kept("a"), format!("https://api.example.com\n{KEY}"));
    // 남은 키가 없으면 묻지 않는다.
    let p = pc("broken-new");
    p.write(broken);
    let saved = p.models.save(new_one(false, Some(KEY)));
    assert!(matches!(saved, Ok(Change::Saved(Some(_)))), "{saved:?}");
}

/// 앱에 넣은 뒤에 파일의 키를 바꾸면 파일의 것을 쓴다 — 버린 키를 계속 보내지 않는다.
#[test]
fn a_key_written_to_the_file_later_wins() {
    let p = pc("later");
    let file = |key: &str| {
        p.write(&format!(
            r#"{{"default":"a","providers":{{"a":{{"base_url":"{REMOTE}","model":"m0"{key}}}}}}}"#
        ));
    };
    let used = |restarted: bool| {
        if restarted {
            p.models.vault(|v| v.held.clear());
        }
        let all = providers::load(&p.base).unwrap().unwrap();
        let k = p.models.key(all.get("a").unwrap());
        let v = view(&p.opened()).saved.remove(0);
        (k.value.unwrap().expose().to_owned(), v.key, v.key_from)
    };
    let (app, written) = ((KEY.to_owned(), "stored", Some("app")), |k: &str| {
        (k.to_owned(), "stored", Some("file"))
    });
    let put = |known: bool| {
        let mut new = new_one(true, Some(KEY));
        new.known = known;
        let done = p.models.run(Job::Save(new));
        assert!(matches!(done, Done::Changed(Ok(_), _)), "{done:?}");
    };
    // 파일에 키가 있는 연결에 앱에서 새 키를 넣었다.
    file(r#","api_key":"sk-in-file-1""#);
    assert_eq!(used(true), written("sk-in-file-1"));
    put(true);
    for restarted in [false, true] {
        assert_eq!(used(restarted), app);
    }
    // 지문은 보관함에만 있고, 파일의 키를 그대로 담지 않는다.
    let kept = p.store("a").value().unwrap();
    assert!(!kept.contains("sk-in-file-1"));
    let print = kept.lines().nth(2).unwrap();
    assert!(!p.file().contains(print));
    file(r#","api_key":"sk-in-file-2""#);
    for restarted in [false, true] {
        assert_eq!(used(restarted), written("sk-in-file-2"));
    }
    // 되돌려 적으면 다시 앱의 것이고, 파일의 키를 빼도 앱의 것이다.
    file(r#","api_key":"sk-in-file-1""#);
    assert_eq!(used(true), app);
    file("");
    assert_eq!(used(true), app);
    // 키 없던 파일에 나중에 적은 것도 파일의 것이다.
    put(false);
    assert_eq!(used(true), app);
    file(r#","api_key":"sk-in-file-3""#);
    assert_eq!(used(true), written("sk-in-file-3"));
    // 같은 파일의 키라도 지문은 넣을 때마다 다르다.
    let first = p.store("a").value();
    put(true);
    assert_ne!(p.store("a").value(), first);
    // 업데이트로 넘어가도 지문이 따라간다.
    file(r#","api_key":"sk-in-file-4""#);
    let handed = p.models.held();
    p.models.vault(|v| v.held.clear());
    p.models.receive(handed);
    assert_eq!(p.models.renew(), (1, 0));
    assert_eq!(used(false), written("sk-in-file-4"));
    assert_eq!(used(true), written("sk-in-file-4"));
}

/// 파일의 `api_key` 에 적은 `{env:…}` 는 키로 쓰지 않는다 — 터미널과 같은 말로 적을 자리를 알린다.
#[test]
fn an_env_reference_in_the_file_is_not_used_as_the_key() {
    let p = pc("env-ref");
    p.write(&format!(
        r#"{{"default":"a","providers":{{"a":{{"base_url":"{REMOTE}","model":"m","api_key":"{{env:MY_KEY}}"}}}}}}"#
    ));
    let all = p.models.list();
    assert_eq!((all.rows.len(), &all.error), (1, &None));
    let fault = all.rows[0].fault.clone();
    let Some(Given::Got(_, why)) = fault.unwrap().given.pop() else {
        panic!("까닭이 없다");
    };
    assert!(why.contains("api_key_env"), "{why}");
}

/// 쓰지 않는 연결의 보관함은 보지 않으므로, 앱에 넣은 키가 따로 있는지 모른다고 말한다.
#[test]
fn where_the_key_comes_from_is_not_guessed() {
    let p = pc("from");
    p.write(&format!(
        r#"{{"default":"b","providers":{{"a":{{"base_url":"{REMOTE}","api_key":"x"}},"b":{{"base_url":"{REMOTE}","api_key":"y"}}}}}}"#
    ));
    let rows = view(&p.opened()).saved;
    let from: Vec<_> = rows.iter().map(|r| (r.key, r.key_from)).collect();
    assert_eq!(from, [("stored", None), ("stored", Some("file"))]);
    assert_eq!(p.store("a").lock().reads, 0);
}

/// 환경 변수의 값이 바뀌어도 앱에 넣은 키를 쓰고, 그렇다고 말한다. 앱을 어떻게 켰는지에 따라 변수가 보이기도 안 보이기도 해서, 값을 견주면 켤
/// 때마다 쓰는 키가 달라진다.
#[test]
fn a_key_in_the_app_is_used_whatever_the_variable_holds() {
    let p = pc("env-later");
    p.write(&format!(
        r#"{{"default":"a","providers":{{"a":{{"base_url":"{REMOTE}","model":"m0","api_key_env":"MY_KEY"}}}}}}"#
    ));
    // 켤 때마다 새로 읽는 앱이다.
    let started = |value: Option<&'static str>| {
        let store = p.store("a");
        Models::new(
            p.base.clone(),
            move |_| Some(ProviderKey::new(Box::new(store.clone()))),
            move |_| value.map(str::to_owned),
        )
    };
    let used = |m: &Models| {
        let all = providers::load(&p.base).unwrap().unwrap();
        let v = m.list().rows.iter().map(SavedView::from).next().unwrap();
        let k = m.key(all.get("a").unwrap()).value;
        (k.map(|k| k.expose().to_owned()), v.key, v.key_from)
    };
    // Dock 에서 켠 앱에는 변수가 보이지 않는다 — 앱에 넣게 한다.
    let dock = started(None);
    assert_eq!(used(&dock), (None, "needed", None));
    let mut new = new_one(true, Some(KEY));
    new.known = true;
    assert!(matches!(dock.run(Job::Save(new)), Done::Changed(Ok(_), _)));
    for value in [None, Some("sk-old"), Some("sk-new")] {
        let app = (Some(KEY.to_owned()), "stored", Some("app"));
        assert_eq!(used(&started(value)), app);
    }
}

/// 어디에 잘못 적은 키도 화면과 오류 글에 실리지 않는다.
#[test]
fn a_key_in_a_malformed_file_is_not_shown() {
    let bad = [
        r#"{"providers":{"a":{"base_url":"KEY"}}}"#,
        r#"{"providers":{"a":{"base_url":"https://a.example.com","context_tokens":"KEY"}}}"#,
        r#"{"providers":{"a":{"base_url":"https://a.example.com","models":"KEY"}}}"#,
        r#"{"providers":{"a":"KEY"}}"#,
        r#"{"providers":"KEY"}"#,
        r#""KEY""#,
        r#"{"providers":{"a":{"base_url":"https://a.example.com","KEY":1}}}"#,
        r#"{"KEY":1,"providers":{}}"#,
        r#"{"providers":{"KEY":{"base_url":1}}}"#,
        r#"{"providers":{"KEY!":{"base_url":"https://a.example.com"}}}"#,
        r#"{"providers":{"a":{"base_url":"https://a.example.com","api_key":{"x":"KEY"}}}}"#,
        r#"{"providers":{"a":{"base_url":"https://u:KEY@a.example.com/v1"}}}"#,
        r#"{"default":"KEY","providers":{"a":{"base_url":"https://a.example.com"}}}"#,
        r#"{"providers":{"a":{"api_key":"KEY" "base_url":1}}}"#,
        r#"{"providers":{"a":{"base_url":"https://a.example.com","api_key":"{env:KEY}"}}}"#,
    ];
    for key in [KEY, "0f1e2d3c4b5a69788796a5b4c3d2e1f0"] {
        for text in bad {
            let p = pc("bad");
            p.write(&text.replace("KEY", key));
            let c = p.opened();
            let shown = format!("{:?} {c:?}", view(&c));
            // 파일이든 그 안의 연결 하나든 까닭은 말한다.
            let v = view(&c);
            let told = v.warning.is_some() || v.saved.iter().any(|r| r.fault.is_some());
            assert!(told, "{text}");
            assert!(!shown.contains(key), "{text}: {shown}");
        }
    }
}

/// 되돌려 보내는 서버를 따라가지 않는다 — 다른 주소는 요청을 받지 않는다.
#[test]
fn a_redirect_does_not_carry_the_key() {
    let (_other_rt, other, seen) = server(1, &["m"]);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    for status in [
        "301 Moved Permanently",
        "302 Found",
        "307 Temporary Redirect",
        "308 Permanent Redirect",
    ] {
        let mut r = plain(status, &json!({}));
        let to = format!("\r\nLocation: {other}/models\r\n\r\n");
        r.head = r.head.replace("\r\n\r\n", &to);
        let (url, _) = rt.block_on(serve(vec![r]));
        let done = pc("redirect").models.run(Job::Test {
            base_url: format!("{url}/v1"),
            key: secret(KEY),
        });
        assert!(matches!(done, Done::Tested(Err(_))), "{status}: {done:?}");
    }
    assert_eq!(seen.lock().unwrap().len(), 0);
}

/// 확인 창에 보인 곳이 키가 갈 곳이다. 속이는 주소는 묻기 전에 거절한다.
#[test]
fn the_place_shown_is_the_place_used() {
    let asked = |url: &str| match Connect::default().test(url, secret(KEY), None) {
        Step::Ask(m) => Some(format!("{:?}", m.body)),
        step => {
            assert_eq!(step, Step::None, "{url}");
            None
        }
    };
    for (url, place) in [
        (
            "https://\u{430}pi.example.com/v1",
            "https://xn--pi-6kc.example.com",
        ),
        ("https://API.example.com:443/v1", "https://api.example.com"),
    ] {
        let shown = asked(url).unwrap();
        assert!(shown.contains(&format!("{place:?}")), "{shown}");
    }
    for url in [
        "https://api.example.com@evil.example.net/v1",
        "https://api.example.com\\@evil.example.net/v1",
        "https://api.example.com/v1?x=@evil.example.net",
        "https://api.example.com\t.evil.net/v1",
        "http://localhost.evil.net/v1",
        "http://127.0.0.1.evil.net/v1",
        "http://[::ffff:8.8.8.8]/v1",
    ] {
        assert_eq!(asked(url), None, "{url}");
    }
}

/// 지우기와 더하기를 하나씩 실패시킬 수 있는 보관함. macOS 처럼 있던 것을 지우고 더한다.
#[cfg(unix)]
#[derive(Clone)]
struct Steps(Arc<Mutex<StepsIn>>);

#[cfg(unix)]
struct StepsIn {
    value: Option<Secret>,
    unreadable: bool,
    /// `n` 번째 동작이 실패하는가 — 비트마다 하나.
    fail: u32,
    n: u32,
}

#[cfg(unix)]
impl StepsIn {
    fn works(&mut self) -> bool {
        let bad = self.fail >> self.n & 1 == 1;
        self.n += 1;
        !bad
    }

    fn kept(&self) -> ReadResult {
        self.value
            .clone()
            .map_or(ReadResult::NotFound, ReadResult::Value)
    }
}

#[cfg(unix)]
impl crate::keys::KeyStore for Steps {
    fn read(&self) -> ReadResult {
        let s = self.0.lock().unwrap();
        if s.unreadable {
            return ReadResult::Failed;
        }
        s.kept()
    }

    fn save(&self, key: &Secret) -> Result<(), NotSaved> {
        let mut s = self.0.lock().unwrap();
        let had = s.value.is_some();
        if had {
            if !s.works() {
                return Err(NotSaved::Refused);
            }
            s.value = None;
        }
        if !s.works() {
            return Err(if had {
                NotSaved::Lost
            } else {
                NotSaved::Refused
            });
        }
        s.value = Some(key.clone());
        Ok(())
    }

    fn delete(&self) -> bool {
        let mut s = self.0.lock().unwrap();
        if s.value.is_some() {
            if !s.works() {
                return false;
            }
            s.value = None;
        }
        true
    }
}

/// 어느 단계가 실패해도 말없이 바뀌는 것이 없다: 저장하지 못했으면 파일은 그대로고, 키는 그대로거나 달라졌다고 알린다. 저장했으면 새 키가 있고 옛 키는
/// 남지 않는다. 파일의 상태 × 보관함의 상태 × 새 키 × 저장의 갈래 × 실패하는 단계를 모두 곱한다.
#[cfg(unix)]
#[test]
fn a_failure_at_any_step_changes_nothing_silently() {
    use std::os::unix::fs::PermissionsExt;
    // 한 번의 저장이 보관함을 바꾸는 횟수의 상한. 모자라면 아래의 단언이 알린다.
    const STEPS: u32 = 5;
    let mode =
        |p: &std::path::Path, m| fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
    let mut cases = Vec::new();
    for file in ["있음", "쓸 수 없음", "권한이 풀림", "깨짐", "없음"] {
        for vault in ["없음", "같은 곳", "다른 곳", "읽지 못함"] {
            for with_key in [true, false] {
                for how in ["새로", "바꾸기로 답함", "저장된 연결"] {
                    for fail in 0..1 << STEPS {
                        cases.push((file, vault, with_key, how, fail));
                    }
                }
            }
        }
    }
    let (mut saved_some, mut told_some) = (0, 0);
    for case in cases {
        let (file, vault, with_key, how, fail) = case;
        let p = pc("steps");
        let at = p.base.join(providers::FILE);
        match file {
            "깨짐" => p.write("{ nope"),
            "없음" => {}
            _ => p.write(
                r#"{"version":1,"default":"p","providers":{"p":{"base_url":"https://api.example.com/v1","model":"m0","api_key":"sk-in-file"}}}"#,
            ),
        }
        let origin = match vault {
            "없음" => None,
            "다른 곳" => Some("https://other.example"),
            _ => Some("https://api.example.com"),
        };
        let store = Steps(Arc::new(Mutex::new(StepsIn {
            value: origin.and_then(|o| Secret::new(&format!("{o}\nsk-old"))),
            unreadable: vault == "읽지 못함",
            fail,
            n: 0,
        })));
        let kept = || store.0.lock().unwrap().kept();
        let was = kept();
        let mine = store.clone();
        let models = Models::new(
            p.base.clone(),
            move |_| Some(ProviderKey::new(Box::new(mine.clone()))),
            |_| None,
        );
        match file {
            "권한이 풀림" => mode(&at, 0o644),
            "쓸 수 없음" => mode(&p.base, 0o500),
            _ => {}
        }
        let before = fs::read(&at).ok();
        let new = New {
            name: "p".to_owned(),
            base_url: REMOTE.to_owned(),
            key: with_key.then(|| Secret::new(KEY).unwrap()),
            model: "m1".to_owned(),
            context_tokens: None,
            agreed: how == "바꾸기로 답함",
            known: how == "저장된 연결",
        };
        let known = new.known;
        let done = if known {
            models.update(&new)
        } else {
            models.save(new)
        };
        mode(&p.base, 0o700);

        assert!(store.0.lock().unwrap().n <= STEPS, "{case:?}");
        let now = kept();
        if let Ok(Change::Saved(_)) = done {
            saved_some += 1;
            let has_new = matches!(&now, ReadResult::Value(v) if v.expose().contains(KEY));
            assert!(has_new || !with_key, "{case:?}");
            assert!(with_key || known || now == ReadResult::NotFound, "{case:?}");
        } else {
            let told = format!("{done:?}");
            let told = ["connect.err.keyNotBack", "connect.err.keyLost"]
                .iter()
                .any(|k| told.contains(k));
            told_some += u32::from(told);
            assert_eq!(told, now != was, "{case:?} {done:?}");
            assert_eq!(fs::read(&at).ok(), before, "{case:?} {done:?}");
        }
        // 앱이 기억하는 것도 보관함에 든 것과 같다.
        if vault != "읽지 못함" {
            let held = models.vault(|v| v.of("p").unwrap().current().clone());
            assert_eq!(held, now, "{case:?}");
        }
    }
    assert!(saved_some > 0 && told_some > 0);
}
