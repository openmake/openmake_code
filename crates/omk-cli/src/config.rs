//! 설정 — `~/.openmake/config.json`(0600, 서버 주소와 API key 평문)과 PC id 파일 `~/.openmake/device-id`. 자리·형식은 Node 판
//! `config.ts` 그대로라 이미 로그인한 사용자는 다시 로그인하지 않는다. 키는 OS 보관함으로 옮기지 않는다(4-B 범위 밖).

use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use omk_api::{ApiClient, ApiKey, RequestLimits};
use omk_bridge_conn::device_id::{keyed_hash, uuid_v4};
use omk_bridge_conn::js_string;
use omk_bridge_core::node_error;
use serde_json::Value;

use crate::api;
use crate::private_file::write_new;

pub(crate) const DIR_NAME: &str = ".openmake";
const CONFIG_FILE: &str = "config.json";
const HOST_ID_FILE: &str = "device-id";
/// 빈 id 파일 재읽기 — 옛 CLI 가 비운 뒤 쓰는 중일 수 있다. 횟수 × 간격 ≈ 기다리는 상한.
const EMPTY_ID_RETRIES: u32 = 5;
const EMPTY_ID_RETRY_MS: u64 = 100;

/// 키를 담으므로 Debug 를 두지 않는다.
pub(crate) struct Config {
    pub(crate) server_url: String,
    pub(crate) api_key: String,
}

impl Config {
    pub(crate) fn client(&self) -> Result<ApiClient, String> {
        self.client_with(api::limits())
    }

    pub(crate) fn client_with(&self, limits: RequestLimits) -> Result<ApiClient, String> {
        ApiKey::new(self.api_key.as_str())
            .and_then(|k| ApiClient::new(&self.server_url, k, limits))
            .map_err(|e| api::reason(&e))
    }

    /// 어느 서버의 어느 키인가 — 이 PC 의 파일이 다른 계정의 것과 섞이지 않게 하는 이름표다. 키 자체는 알아낼 수 없지만(키가 긴 난수다) 어느 PC
    /// 에서나 같으므로, 파일에는 이 PC 의 난수로 한 번 더 해시해 적는다.
    pub(crate) fn account(&self) -> String {
        keyed_hash(&self.api_key, &format!("account\0{}", self.server_url))
    }
}

/// `replace(/\/+$/, '')`.
pub(crate) fn trim_slashes(url: &str) -> &str {
    url.trim_end_matches('/')
}

/// 없거나 읽지 못하거나 모양이 다르면 `None`(로그인 전으로 본다).
pub(crate) fn load(dir: &Path) -> Option<Config> {
    let bytes = fs::read(dir.join(CONFIG_FILE)).ok()?;
    let raw: Value = serde_json::from_slice(&bytes).ok()?;
    Some(Config {
        server_url: trim_slashes(raw["serverUrl"].as_str()?).to_owned(),
        api_key: raw["apiKey"].as_str()?.to_owned(),
    })
}

/// Node `JSON.stringify({ serverUrl, apiKey }, null, 2)` 와 같은 글자로 쓴다.
pub(crate) fn save(dir: &Path, cfg: &Config) -> Result<(), String> {
    let path = dir.join(CONFIG_FILE);
    let shown = path.to_string_lossy();
    fs::create_dir_all(dir)
        .map_err(|e| node_error::format(&e, "mkdir", Some(&dir.to_string_lossy())))?;
    let text = format!(
        "{{\n  \"serverUrl\": {},\n  \"apiKey\": {}\n}}",
        Value::from(cfg.server_url.as_str()),
        Value::from(cfg.api_key.as_str())
    );
    let mut o = fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o
        .open(&path)
        .map_err(|e| node_error::format(&e, "open", Some(&shown)))?;
    // 이미 있던 파일의 권한은 `mode` 가 바꾸지 않는다 — 키를 쓰기 전에 좁힌다.
    #[cfg(unix)]
    f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))
        .map_err(|e| node_error::format(&e, "chmod", Some(&shown)))?;
    f.write_all(text.as_bytes())
        .map_err(|e| node_error::format(&e, "write", None))
}

fn read_id(file: &Path) -> Result<Option<String>, String> {
    match fs::read(file) {
        Ok(b) => Ok(Some(
            js_string::trim(&String::from_utf8_lossy(&b)).to_owned(),
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(node_error::format(
            &e,
            "open",
            Some(&file.to_string_lossy()),
        )),
    }
}

/// 다 쓴 임시 파일을 `link` 로 올린다 — 여러 프로세스가 함께 만들어도 하나만 성공하고 반쯤 쓰인 파일이 보이지 않는다.
fn create_id(
    dir: &Path,
    name: &str,
    file: &Path,
    private: bool,
    before_link: impl FnOnce(),
) -> Result<(), String> {
    fs::create_dir_all(dir)
        .map_err(|e| node_error::format(&e, "mkdir", Some(&dir.to_string_lossy())))?;
    let nonce = uuid_v4()?.replace('-', "");
    let tmp = dir.join(format!("{name}.{}.tmp", &nonce[..16]));
    let made = write_new(&tmp, &uuid_v4()?, private)
        .map_err(|e| node_error::format(&e, "open", Some(&tmp.to_string_lossy())))
        .and_then(|()| {
            before_link();
            match fs::hard_link(&tmp, file) {
                Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => Err(format!(
                    "{} -> '{}'",
                    node_error::format(&e, "link", Some(&tmp.to_string_lossy())),
                    file.display()
                )),
                _ => Ok(()),
            }
        });
    let _ = fs::remove_file(&tmp);
    made
}

/// `dir/device-id` 의 PC id — 없으면 한 번만 만들고, 자기가 만든 값이 아니라 **파일에 남은 값**을 돌려준다. 만들지도 읽지도 못하면
/// 오류다 — 저장되지 않은 임시 id 로 연결하지 않는다. `before_link` 는 시험 주입용.
pub(crate) fn ensure_host_id(dir: &Path, before_link: impl FnOnce()) -> Result<String, String> {
    ensure_id(dir, HOST_ID_FILE, "기기 id", false, before_link)
}

/// `dir/name` 에 한 번만 만들어 두는 난수(UUID v4). `what` 은 오류에 적을 이름, `private` 은 나만 읽는
/// 파일(0600)인가다.
pub(crate) fn ensure_id(
    dir: &Path,
    name: &str,
    what: &str,
    private: bool,
    before_link: impl FnOnce(),
) -> Result<String, String> {
    let file = dir.join(name);
    let fail = |cause: &str| {
        let sep = if cause.is_empty() { "" } else { ": " };
        format!(
            "{what} 파일을 만들지 못했습니다 ({}){sep}{cause}",
            file.display()
        )
    };
    let mut id = read_id(&file).map_err(|m| fail(&m))?;
    if id.is_none() {
        create_id(dir, name, &file, private, before_link).map_err(|m| fail(&m))?;
        id = read_id(&file).map_err(|m| fail(&m))?;
    }
    for _ in 0..EMPTY_ID_RETRIES {
        if id.as_ref().is_some_and(|s| !s.is_empty()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(EMPTY_ID_RETRY_MS));
        id = read_id(&file).map_err(|m| fail(&m))?;
    }
    id.filter(|s| !s.is_empty()).ok_or_else(|| fail(""))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::fs;
    use std::path::PathBuf;

    use super::{Config, ensure_host_id, load, save};

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn tmp(tag: &str) -> Tmp {
        let d = std::env::temp_dir().join(format!("omk-cli-config-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        Tmp(d)
    }

    #[test]
    fn saved_file_has_the_node_layout_and_mode() {
        let t = tmp("save");
        let dir = t.0.join(".openmake");
        let cfg = Config {
            server_url: "http://h".into(),
            api_key: "omk_live_\"x".into(),
        };
        save(&dir, &cfg).unwrap();
        let p = dir.join("config.json");
        assert_eq!(
            fs::read_to_string(&p).unwrap(),
            "{\n  \"serverUrl\": \"http://h\",\n  \"apiKey\": \"omk_live_\\\"x\"\n}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // 넓은 권한으로 있던 파일도 좁힌다.
            fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
            save(&dir, &cfg).unwrap();
            assert_eq!(
                fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert_eq!(load(&dir).unwrap().api_key, "omk_live_\"x");
    }

    #[test]
    fn unreadable_config_means_not_logged_in() {
        let t = tmp("load");
        assert!(load(&t.0).is_none());
        for bad in [
            "",
            "{",
            "[]",
            r#"{"serverUrl":"http://h"}"#,
            r#"{"serverUrl":1,"apiKey":"k"}"#,
        ] {
            fs::write(t.0.join("config.json"), bad).unwrap();
            assert!(load(&t.0).is_none(), "{bad}");
        }
        fs::write(
            t.0.join("config.json"),
            r#"{"serverUrl":"http://h//","apiKey":"k","x":1}"#,
        )
        .unwrap();
        assert_eq!(load(&t.0).unwrap().server_url, "http://h");
    }

    #[test]
    fn host_id_is_created_once_and_kept() {
        let t = tmp("id");
        let dir = t.0.join("new");
        let a = ensure_host_id(&dir, || {}).unwrap();
        assert_eq!(a.len(), 36);
        assert_eq!(ensure_host_id(&dir, || {}).unwrap(), a);
        // 임시 파일이 남지 않는다.
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    }

    /// 만드는 사이 다른 프로세스가 먼저 올렸으면 그 값을 쓴다.
    #[test]
    fn loser_of_the_race_uses_the_winner_id() {
        let t = tmp("race");
        let got = ensure_host_id(&t.0, || {
            fs::write(t.0.join("device-id"), "winner\n").unwrap();
        });
        assert_eq!(got.unwrap(), "winner");
        assert_eq!(fs::read_dir(&t.0).unwrap().count(), 1);
    }

    #[test]
    fn empty_id_file_is_an_error_after_retries_and_filled_one_is_read() {
        let t = tmp("empty");
        let f = t.0.join("device-id");
        fs::write(&f, " \n").unwrap();
        assert_eq!(
            ensure_host_id(&t.0, || {}).unwrap_err(),
            format!("기기 id 파일을 만들지 못했습니다 ({})", f.display())
        );
        let late = f.clone();
        let h = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(150));
            fs::write(late, "late-id").unwrap();
        });
        assert_eq!(ensure_host_id(&t.0, || {}).unwrap(), "late-id");
        h.join().unwrap();
    }

    #[test]
    fn unusable_folder_is_an_error_not_a_temporary_id() {
        let t = tmp("file");
        let not_dir = t.0.join("f");
        fs::write(&not_dir, "").unwrap();
        let e = ensure_host_id(&not_dir, || {}).unwrap_err();
        assert!(
            e.starts_with("기기 id 파일을 만들지 못했습니다 (") && e.contains("): "),
            "{e}"
        );
    }
}
