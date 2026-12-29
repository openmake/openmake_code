//! 앱 설정 — 서버 주소·마지막 폴더들·브라우저 사용 허용. 자리와 형식은 옛 앱 그대로라 어느 쪽으로든 되돌아갈 수 있다.
//!
//! - macOS: 0.7.2 의 UserDefaults 도메인. 안전한 Rust 로는 쓰기 API 를 부를 수 없어 `/usr/bin/defaults` 로 읽고 쓴다(값은 인자로 나가지만 키는
//!   여기 두지 않는다).
//! - Windows: Electron 앱의 `settings.json`(`{server, browserEnabled, folders}`).

use std::path::PathBuf;

use serde_json::{Map, Value, json};

/// 읽은 값 — `server` 가 비면 기본 주소를 쓴다는 뜻이다.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    pub server: String,
    pub folders: Vec<String>,
    pub browser_enabled: bool,
    /// 암호화 없이(http) 붙어도 된다고 사용자가 허용한 서버 주소 — 비면 없다. 지금 주소와 같을 때만 듣는다.
    pub insecure_server: String,
    /// 이 PC 의 대화가 마지막으로 쓴 폴더 — 비면 없다. 서버에 잇는 `folders` 와는 따로다.
    pub chat_folder: String,
    /// 서버 없이 쓸 때 하루에 한 번 공개 릴리스에서 새 판을 확인해도 되는가 — `None` 이면 아직 답하지 않았다.
    pub update_check: Option<bool>,
    /// 공개 릴리스에 마지막으로 물은 때(1970 년부터의 초). 답을 받지 못했어도 적는다.
    pub update_asked_at: Option<u64>,
    /// 공개 릴리스에서 찾은 새 판의 이름 — 앱을 다시 켜도 메뉴에 남는다.
    pub update_found: Option<String>,
}

pub trait SettingsStore: Send {
    fn load(&mut self) -> Settings;
    fn save_server(&mut self, server: &str);
    fn save_folders(&mut self, folders: &[String]);
    fn save_browser(&mut self, enabled: bool);
    /// 빈 글이면 허용을 거둔다.
    fn save_insecure_server(&mut self, server: &str);
    fn save_chat_folder(&mut self, folder: &str);
    fn save_update_check(&mut self, allowed: bool);
    fn save_update_asked_at(&mut self, seconds: u64);
    fn save_update_found(&mut self, version: Option<&str>);
}

/// 허용한 http 서버의 자리 — 옛 앱은 모르는 칸이라 무시한다.
const INSECURE_SERVER: &str = "insecureHttpServer";
/// 지난번 대화 폴더의 자리.
const CHAT_FOLDER: &str = "chatFolder";
/// 공개 릴리스를 날마다 확인해도 되는지.
const UPDATE_CHECK: &str = "updateCheck";
/// 공개 릴리스에 마지막으로 물은 때 — 두 OS 모두 숫자의 글로 둔다.
const UPDATE_ASKED_AT: &str = "updateAskedAt";
/// 공개 릴리스에서 찾은 새 판 — 없으면 빈 글이다.
const UPDATE_FOUND: &str = "updateFound";

/// Electron 앱의 `settings.json`. 모르는 칸은 그대로 둔다.
pub struct JsonSettings {
    path: PathBuf,
}

impl JsonSettings {
    pub fn new(path: PathBuf) -> JsonSettings {
        JsonSettings { path }
    }

    fn raw(&self) -> Map<String, Value> {
        std::fs::read(&self.path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// 옆에 쓰고 바꿔치기한다 — 쓰는 중 꺼져도 옛 설정이 남는다.
    fn patch(&self, key: &str, v: Value) {
        let mut raw = self.raw();
        raw.insert(key.to_owned(), v);
        let Ok(text) = serde_json::to_vec_pretty(&raw) else {
            return;
        };
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = self.path.with_extension("json.tmp");
        if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, &self.path).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

impl SettingsStore for JsonSettings {
    fn load(&mut self) -> Settings {
        let raw = self.raw();
        let server = raw.get("server").and_then(Value::as_str).unwrap_or("");
        Settings {
            // Electron 앱과 같은 판정 — http(s) 로 시작하지 않으면 없는 것으로 본다.
            server: if server.starts_with("http://") || server.starts_with("https://") {
                server.trim_end_matches('/').to_owned()
            } else {
                String::new()
            },
            folders: raw
                .get("folders")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|f| f.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
            browser_enabled: raw.get("browserEnabled") == Some(&Value::Bool(true)),
            insecure_server: raw
                .get(INSECURE_SERVER)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            chat_folder: raw
                .get(CHAT_FOLDER)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            update_check: raw.get(UPDATE_CHECK).and_then(Value::as_bool),
            update_asked_at: raw
                .get(UPDATE_ASKED_AT)
                .and_then(Value::as_str)
                .and_then(|s| s.parse().ok()),
            update_found: raw
                .get(UPDATE_FOUND)
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .map(str::to_owned),
        }
    }

    fn save_server(&mut self, server: &str) {
        self.patch("server", json!(server));
    }

    fn save_folders(&mut self, folders: &[String]) {
        self.patch("folders", json!(folders));
    }

    fn save_browser(&mut self, enabled: bool) {
        self.patch("browserEnabled", json!(enabled));
    }

    fn save_insecure_server(&mut self, server: &str) {
        self.patch(INSECURE_SERVER, json!(server));
    }

    fn save_chat_folder(&mut self, folder: &str) {
        self.patch(CHAT_FOLDER, json!(folder));
    }

    fn save_update_check(&mut self, allowed: bool) {
        self.patch(UPDATE_CHECK, json!(allowed));
    }

    fn save_update_asked_at(&mut self, seconds: u64) {
        self.patch(UPDATE_ASKED_AT, json!(seconds.to_string()));
    }

    fn save_update_found(&mut self, version: Option<&str>) {
        self.patch(UPDATE_FOUND, json!(version.unwrap_or("")));
    }
}

#[cfg(target_os = "macos")]
pub use mac::Defaults;

#[cfg(target_os = "macos")]
mod mac {
    use std::process::{Command, Stdio};

    use plist::{Dictionary, Value};

    use super::{
        CHAT_FOLDER, INSECURE_SERVER, Settings, SettingsStore, UPDATE_ASKED_AT, UPDATE_CHECK,
        UPDATE_FOUND,
    };

    const DEFAULTS: &str = "/usr/bin/defaults";
    /// 0.7.2 이전 설정의 "로컬" 선택지가 가리키던 주소.
    const LEGACY_LOCAL_SERVER: &str = "http://localhost:52416";

    /// UserDefaults 도메인 하나. `defaults` 는 설정 데몬(cfprefsd)을 거치므로 plist 파일을 직접 고칠 때처럼 값이 되돌아가지 않는다.
    pub struct Defaults {
        domain: String,
    }

    impl Defaults {
        pub fn new(domain: &str) -> Defaults {
            Defaults {
                domain: domain.to_owned(),
            }
        }

        /// 도메인 전체. 없으면 빈 값.
        pub fn export(&self) -> Dictionary {
            Command::new(DEFAULTS)
                .args(["export", &self.domain, "-"])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| Value::from_reader_xml(o.stdout.as_slice()).ok())
                .and_then(Value::into_dictionary)
                .unwrap_or_default()
        }

        fn run(&self, verb: &str, args: &[&str]) -> bool {
            Command::new(DEFAULTS)
                .args([verb, &self.domain])
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        }

        /// 글자·글자 배열·참거짓만 쓴다(옛 앱이 쓰던 타입 전부). 그 밖은 쓰지 않는다.
        pub fn write(&self, key: &str, v: &Value) -> bool {
            match v {
                Value::String(s) => self.run("write", &[key, "-string", s]),
                Value::Boolean(b) => {
                    self.run("write", &[key, "-bool", if *b { "true" } else { "false" }])
                }
                Value::Array(a) => {
                    let mut args = vec![key, "-array"];
                    for s in a.iter().filter_map(Value::as_string) {
                        args.extend(["-string", s]);
                    }
                    self.run("write", &args)
                }
                _ => false,
            }
        }

        pub fn delete(&self, key: &str) -> bool {
            self.run("delete", &[key])
        }

        /// 도메인을 통째로 지운다 — 시험이 만든 것을 치운다.
        #[doc(hidden)]
        pub fn delete_domain(&self) {
            self.run("delete", &[]);
        }
    }

    fn string<'a>(d: &'a Dictionary, k: &str) -> Option<&'a str> {
        d.get(k)?.as_string().filter(|s| !s.is_empty())
    }

    pub(super) fn read(d: &Dictionary) -> Settings {
        let folders = match d.get("lastFolders").and_then(Value::as_array) {
            Some(a) => a
                .iter()
                .filter_map(|f| f.as_string().map(str::to_owned))
                .collect(),
            // 폴더가 하나뿐이던 판의 자리.
            None => string(d, "lastFolder")
                .map(|f| vec![f.to_owned()])
                .unwrap_or_default(),
        };
        let server = string(d, "server")
            .or_else(|| (string(d, "backend") == Some("local")).then_some(LEGACY_LOCAL_SERVER));
        Settings {
            server: server.unwrap_or("").to_owned(),
            folders,
            // `bool(forKey:)` 처럼 숫자 1 도 참으로 읽는다.
            browser_enabled: d.get("browserEnabled").is_some_and(|v| {
                v.as_boolean() == Some(true) || v.as_signed_integer().is_some_and(|n| n != 0)
            }),
            insecure_server: string(d, INSECURE_SERVER).unwrap_or("").to_owned(),
            chat_folder: string(d, CHAT_FOLDER).unwrap_or("").to_owned(),
            update_check: d.get(UPDATE_CHECK).and_then(Value::as_boolean),
            update_asked_at: string(d, UPDATE_ASKED_AT).and_then(|s| s.parse().ok()),
            update_found: string(d, UPDATE_FOUND)
                .filter(|v| !v.is_empty())
                .map(str::to_owned),
        }
    }

    impl SettingsStore for Defaults {
        fn load(&mut self) -> Settings {
            read(&self.export())
        }

        fn save_server(&mut self, server: &str) {
            self.write("server", &Value::String(server.to_owned()));
            self.delete("backend");
        }

        fn save_folders(&mut self, folders: &[String]) {
            let a = folders.iter().cloned().map(Value::String).collect();
            self.write("lastFolders", &Value::Array(a));
            self.delete("lastFolder");
        }

        fn save_browser(&mut self, enabled: bool) {
            self.write("browserEnabled", &Value::Boolean(enabled));
        }

        fn save_insecure_server(&mut self, server: &str) {
            self.write(INSECURE_SERVER, &Value::String(server.to_owned()));
        }

        fn save_chat_folder(&mut self, folder: &str) {
            self.write(CHAT_FOLDER, &Value::String(folder.to_owned()));
        }

        fn save_update_check(&mut self, allowed: bool) {
            self.write(UPDATE_CHECK, &Value::Boolean(allowed));
        }

        fn save_update_asked_at(&mut self, seconds: u64) {
            self.write(UPDATE_ASKED_AT, &Value::String(seconds.to_string()));
        }

        fn save_update_found(&mut self, version: Option<&str>) {
            self.write(
                UPDATE_FOUND,
                &Value::String(version.unwrap_or("").to_owned()),
            );
        }
    }
}

/// 이 OS 의 설정 자리.
#[cfg(target_os = "macos")]
pub fn os_settings(id: &crate::identity::Identity) -> Box<dyn SettingsStore> {
    Box::new(Defaults::new(&id.settings_domain()))
}

#[cfg(not(target_os = "macos"))]
pub fn os_settings(id: &crate::identity::Identity) -> Box<dyn SettingsStore> {
    Box::new(JsonSettings::new(id.support_dir().join("settings.json")))
}

/// 시험용 — 저장한 값을 밖에서 본다.
#[doc(hidden)]
pub mod testing {
    use std::sync::{Arc, Mutex, PoisonError};

    use super::{Settings, SettingsStore};

    #[derive(Debug, Clone, Default)]
    pub struct MemorySettings(pub Arc<Mutex<Settings>>);

    impl MemorySettings {
        pub fn get(&self) -> Settings {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }

        fn edit(&self, f: impl FnOnce(&mut Settings)) {
            f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner));
        }
    }

    impl SettingsStore for MemorySettings {
        fn load(&mut self) -> Settings {
            self.get()
        }
        fn save_server(&mut self, server: &str) {
            self.edit(|s| s.server = server.to_owned());
        }
        fn save_folders(&mut self, folders: &[String]) {
            self.edit(|s| s.folders = folders.to_vec());
        }
        fn save_browser(&mut self, enabled: bool) {
            self.edit(|s| s.browser_enabled = enabled);
        }
        fn save_insecure_server(&mut self, server: &str) {
            self.edit(|s| s.insecure_server = server.to_owned());
        }
        fn save_chat_folder(&mut self, folder: &str) {
            self.edit(|s| s.chat_folder = folder.to_owned());
        }
        fn save_update_check(&mut self, allowed: bool) {
            self.edit(|s| s.update_check = Some(allowed));
        }
        fn save_update_asked_at(&mut self, seconds: u64) {
            self.edit(|s| s.update_asked_at = Some(seconds));
        }
        fn save_update_found(&mut self, version: Option<&str>) {
            self.edit(|s| s.update_found = version.map(str::to_owned));
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::{JsonSettings, Settings, SettingsStore};

    fn dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("omk-app-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// Electron 앱이 쓴 파일(`JSON.stringify(next, null, 2)`)을 그대로 읽고, 고친 뒤에도 그 앱이 읽는 꼴이다.
    #[test]
    fn electron_settings_are_read_and_kept_readable() {
        let d = dir("json");
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("settings.json");
        std::fs::write(
            &p,
            "{\n  \"server\": \"https://omk.example/\",\n  \"browserEnabled\": true,\n  \"folders\": [\n    \"C:\\\\작업\",\n    3\n  ],\n  \"later\": 1\n}",
        )
        .unwrap();
        let mut s = JsonSettings::new(p.clone());
        assert_eq!(
            s.load(),
            Settings {
                server: "https://omk.example".into(),
                folders: vec!["C:\\작업".into()],
                browser_enabled: true,
                insecure_server: String::new(),
                chat_folder: String::new(),
                ..Settings::default()
            }
        );
        s.save_folders(&["D:\\b".into()]);
        s.save_browser(false);
        s.save_insecure_server("http://omk.example");
        assert_eq!(s.load().insecure_server, "http://omk.example");
        s.save_chat_folder("/w/대화");
        assert_eq!(s.load().chat_folder, "/w/대화");
        s.save_update_check(true);
        s.save_update_asked_at(1_800_000_000);
        let now = s.load();
        assert_eq!(
            (now.update_check, now.update_asked_at),
            (Some(true), Some(1_800_000_000))
        );
        s.save_update_found(Some("0.9.0"));
        assert_eq!(s.load().update_found.as_deref(), Some("0.9.0"));
        s.save_update_found(None);
        assert_eq!(s.load().update_found, None);
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(
            raw,
            serde_json::json!({"server": "https://omk.example/", "browserEnabled": false, "folders": ["D:\\b"], "later": 1, "insecureHttpServer": "http://omk.example", "chatFolder": "/w/대화", "updateCheck": true, "updateAskedAt": "1800000000", "updateFound": ""})
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn missing_or_broken_file_is_a_first_run() {
        let d = dir("json-none");
        let mut s = JsonSettings::new(d.join("settings.json"));
        assert_eq!(s.load(), Settings::default());
        s.save_server("http://localhost:1");
        assert_eq!(s.load().server, "http://localhost:1");
        std::fs::write(d.join("settings.json"), "{").unwrap();
        assert_eq!(s.load(), Settings::default());
        std::fs::write(d.join("settings.json"), "{\"server\":\"ftp://x\"}").unwrap();
        assert_eq!(s.load().server, "");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 실제 `defaults` — 이 시험만의 도메인. 0.7.2 가 쓰는 키·타입으로 저장되는지 본다.
    #[cfg(target_os = "macos")]
    #[test]
    fn defaults_domain_round_trip() {
        use plist::Value;
        let domain = format!("cc.openmake.code.test.{}", std::process::id());
        let mut d = super::Defaults::new(&domain);
        assert_eq!(d.load(), Settings::default());
        assert!(d.write("lastFolder", &Value::String("/one".into())));
        assert!(d.write("backend", &Value::String("local".into())));
        assert_eq!(
            d.load(),
            Settings {
                server: "http://localhost:52416".into(),
                folders: vec!["/one".into()],
                browser_enabled: false,
                insecure_server: String::new(),
                chat_folder: String::new(),
                ..Settings::default()
            }
        );
        let folders = vec!["/tmp/a (b), \"c\"".to_owned(), "/tmp/한글 -폴더".to_owned()];
        d.save_folders(&folders);
        d.save_server("https://omk.example");
        d.save_browser(true);
        d.save_insecure_server("http://omk.example");
        d.save_chat_folder("/w/대화");
        d.save_update_check(false);
        d.save_update_asked_at(1_800_000_000);
        d.save_update_found(Some("0.9.0"));
        let raw = d.export();
        assert_eq!(raw.get("browserEnabled"), Some(&Value::Boolean(true)));
        assert!(!raw.contains_key("lastFolder") && !raw.contains_key("backend"));
        assert_eq!(
            d.load(),
            Settings {
                server: "https://omk.example".into(),
                folders,
                browser_enabled: true,
                insecure_server: "http://omk.example".into(),
                chat_folder: "/w/대화".into(),
                update_check: Some(false),
                update_asked_at: Some(1_800_000_000),
                update_found: Some("0.9.0".into()),
            }
        );
        d.save_folders(&[]);
        d.save_insecure_server("");
        d.save_update_found(None);
        assert_eq!(d.load().update_found, None);
        assert_eq!(d.load().folders, Vec::<String>::new());
        assert_eq!(d.load().insecure_server, "");
        d.delete_domain();
        if let Some(h) = std::env::home_dir() {
            let _ = std::fs::remove_file(h.join(format!("Library/Preferences/{domain}.plist")));
        }
    }
}
