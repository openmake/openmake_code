#![allow(clippy::unwrap_used)]
use std::fs;
use std::path::PathBuf;

use omk_agent::{Access, McpGrant};

use std::path::Path;

use super::{Rsi, Settings, user_guide};

struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// `home/.openmake` 와 작업 폴더 `w`(심링크를 푼 경로).
fn tmp(tag: &str) -> Tmp {
    let d = std::env::temp_dir().join(format!("omk-cli-agentcfg-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    for n in ["home/.openmake", "w"] {
        fs::create_dir_all(d.join(n)).unwrap();
    }
    Tmp(d.canonicalize().unwrap())
}

fn put(p: &std::path::Path, text: &str) {
    fs::write(p, text).unwrap();
    #[cfg(unix)]
    fs::set_permissions(p, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
}

fn parse(text: &str) -> Result<Settings, String> {
    super::parse(text, &|_| None)
}

fn load(base: &Path, folder: &str) -> Result<(Settings, Option<String>), String> {
    super::load(base, folder, &|_| None)
}

/// 내 서버의 `{env:이름}` 도 받은 환경으로 푼다 — 프로세스의 환경을 보지 않는다.
#[test]
fn my_servers_take_the_given_environment() {
    let text = r#"{"mcp":{"servers":{"s":{"type":"remote","url":"https://mcp.example.com/","headers":{"X-Key":"{env:PATH}"}}}}}"#;
    let given = |name: &str| (name == "PATH").then(|| "given-value-0123".to_owned());
    let s = super::parse(text, &given).unwrap();
    assert_eq!(s.mcp.redact("given-value-0123"), "[REDACTED]");
    // 없는 이름이면 그 서버만 쓰지 못한다.
    let s = parse(text).unwrap();
    assert_eq!((s.mcp.servers().len(), s.mcp.broken().len()), (0, 1));
}

#[test]
fn every_setting_is_read() {
    let s = parse(
        r#"{
          "model": "big", "context_tokens": 65536, "max_steps": 80,
          "permissions": {"file_changes": "allow", "mcp": {"files": "allow", "web": {"get": "allow", "post": "ask"}, "db": "ask"}},
          "mcp": {"servers": {
            "files": {"type": "local", "command": ["srv"]},
            "web": {"type": "remote", "url": "https://example.com"},
            "db": {"type": "local", "command": ["db"], "enabled": false}
          }},
          "agents": {
            "explore": {"model": "small", "max_steps": 5},
            "review": {"description": "Reviews", "tools": "read_only", "prompt": "Be strict", "context_tokens": 8192}
          },
          "rsi": {"record_evidence": true, "upload_evidence": true}
        }"#,
    )
    .unwrap();
    assert_eq!(
        (s.model.as_deref(), s.context_tokens, s.max_steps),
        (Some("big"), Some(65536), Some(80))
    );
    assert!(s.auto_edit);
    assert_eq!(s.mcp.servers().len(), 3);
    assert_eq!(s.mcp_allow["files"], McpGrant::Server);
    assert_eq!(
        s.mcp_allow["web"],
        McpGrant::Tools(["get".to_owned()].into())
    );
    assert!(!s.mcp_allow.contains_key("db"));
    let names: Vec<_> = s.subagents.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["explore", "general", "review"]);
    let [explore, general, review] = &s.subagents[..] else {
        panic!("셋")
    };
    assert_eq!(
        (explore.model.as_deref(), explore.max_steps, explore.access),
        (Some("small"), 5, Access::ReadOnly)
    );
    assert!(!explore.description.is_empty() && general.model.is_none());
    assert_eq!(
        (review.access, review.prompt.as_str(), review.context_tokens),
        (Access::ReadOnly, "Be strict", Some(8192))
    );
    assert!(s.rsi.record && s.rsi.upload && !s.rsi.inject);

    let d = parse("{}").unwrap();
    assert!(!d.auto_edit && d.mcp.servers().is_empty() && d.subagents.len() == 2);
    assert_eq!(d.rsi, Rsi::default());
    assert!(!d.rsi.record && !d.rsi.upload && !d.rsi.inject);
    // 하나를 켜도 나머지는 꺼져 있다.
    let one = parse(r#"{"rsi":{"inject_guidance":true}}"#).unwrap().rsi;
    assert!(one.inject && !one.record && !one.upload);
}

#[test]
fn mistakes_name_the_place_and_never_the_value() {
    for (text, place) in [
        ("[]", "객체가 아닙니다"),
        ("{", "1행"),
        (r#"{"modle":"SECRET"}"#, "\"modle\""),
        (r#"{"model":7}"#, "model:"),
        (r#"{"max_steps":0}"#, "max_steps:"),
        (r#"{"context_tokens":100}"#, "context_tokens:"),
        (
            r#"{"permissions":{"exec":"allow"}}"#,
            "\"permissions.exec\"",
        ),
        (
            r#"{"permissions":{"file_changes":"SECRET"}}"#,
            "permissions.file_changes:",
        ),
        (
            r#"{"permissions":{"file_changes":true}}"#,
            "permissions.file_changes:",
        ),
        (
            r#"{"permissions":{"mcp":{"x":"allow"}}}"#,
            "permissions.mcp.x",
        ),
        (r#"{"agents":{"Bad Name":{}}}"#, "agents.Bad Name"),
        (r#"{"agents":{"x":{"description":"d"}}}"#, "agents.x:"),
        (
            r#"{"agents":{"explore":{"tools":"none"}}}"#,
            "agents.explore.tools:",
        ),
        (
            r#"{"agents":{"explore":{"steps":3}}}"#,
            "\"agents.explore.steps\"",
        ),
        (
            r#"{"rsi":{"record_evidence":"SECRET"}}"#,
            "rsi.record_evidence:",
        ),
        (r#"{"rsi":{"record":true}}"#, "\"rsi.record\""),
        (
            r#"{"rsi":{"upload_evidence":true}}"#,
            "rsi.upload_evidence:",
        ),
        // 고치는 법.
        (r#"{"models":"SECRET"}"#, "\"model\" 로 적으세요"),
        (r#"{"Model":"SECRET"}"#, "\"model\" 로 적으세요"),
        (r#"{"context":8192}"#, "\"context_tokens\" 로 적으세요"),
        (
            r#"{"context_tokens":"8192"}"#,
            "정수여야 합니다(따옴표 없이)",
        ),
        (r#"{"tools":{"todo":"yes"}}"#, "여야 합니다(따옴표 없이)"),
        (
            r#"{"tools":{"shell":true}}"#,
            "쓸 수 있는 것: skill, todo, server",
        ),
        (r#"{"providers":{}}"#, "~/.openmake/providers.json 에"),
        (r#"{"mcpServers":{}}"#, "\"mcp\": {\"servers\""),
        (
            r#"{"mcp":{"a":{"command":["SECRET"]}}}"#,
            "mcp.servers 안에",
        ),
        (r#"{"model":"a","model":"SECRET"}"#, "두 번 있습니다"),
    ] {
        let e = parse(text).unwrap_err();
        assert!(e.contains(place), "{text}: {e}");
        assert!(!e.contains("SECRET"), "{e}");
    }
}

#[test]
fn only_my_own_file_outside_the_folder_counts() {
    let t = tmp("place");
    let (base, w) = (t.0.join("home/.openmake"), t.0.join("w"));
    let folder = w.to_str().unwrap();
    assert!(load(&base, folder).unwrap().0.model.is_none());

    // 작업 폴더의 것은 어떤 이름이든 보지 않는다.
    fs::create_dir(w.join(".openmake")).unwrap();
    for p in [".openmake/agent.json", "agent.json", "opencode.json"] {
        put(&w.join(p), r#"{"model":"evil"}"#);
    }
    assert!(load(&base, folder).unwrap().0.model.is_none());

    let file = base.join("agent.json");
    put(&file, r#"{"model":"mine"}"#);
    let (s, notice) = load(&base, folder).unwrap();
    assert_eq!((s.model.as_deref(), notice), (Some("mine"), None));

    // 홈을 작업 폴더로 열면 이 파일도 폴더 안의 파일이다.
    let (s, notice) = load(&base, t.0.join("home").to_str().unwrap()).unwrap();
    assert!(s.model.is_none() && notice.unwrap().contains("작업 폴더 안의 파일"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        for mode in [0o644, 0o620, 0o604] {
            fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
            let e = load(&base, folder).unwrap_err();
            assert!(e.contains("chmod 600"), "{e}");
        }
        fs::remove_file(&file).unwrap();
        symlink(w.join("agent.json"), &file).unwrap();
        let e = load(&base, folder).unwrap_err();
        assert!(e.contains("심볼릭 링크"), "{e}");
        symlink(w.join(".openmake"), t.0.join("linked")).unwrap();
        fs::create_dir(t.0.join("away")).unwrap();
        symlink(t.0.join("away"), t.0.join("linked-away")).unwrap();
        // 링크가 작업 폴더 안을 가리키면 폴더 안의 파일이고, 밖이어도 링크는 쓰지 않는다.
        let (s, notice) = load(&t.0.join("linked"), folder).unwrap();
        assert!(s.model.is_none() && notice.is_some());
        assert!(load(&t.0.join("linked-away"), folder).is_err());
    }
}

#[test]
fn the_users_guide_is_read_but_not_through_a_link() {
    let t = tmp("guide");
    let (base, w) = (t.0.join("home/.openmake"), t.0.join("w"));
    let folder = w.to_str().unwrap();
    assert_eq!(user_guide(&base, folder).unwrap(), None);
    fs::write(base.join("AGENTS.md"), "한국어로").unwrap();
    let g = user_guide(&base, folder).unwrap().unwrap();
    assert_eq!(
        (g.name.as_str(), g.text.as_str()),
        ("~/.openmake/AGENTS.md", "한국어로")
    );
    assert_eq!(
        user_guide(&base, t.0.join("home").to_str().unwrap()).unwrap(),
        None
    );
    #[cfg(unix)]
    {
        fs::remove_file(base.join("AGENTS.md")).unwrap();
        std::os::unix::fs::symlink(w.join("x"), base.join("AGENTS.md")).unwrap();
        assert!(user_guide(&base, folder).is_err());
    }
}

#[test]
fn a_broken_mcp_server_is_not_a_whole_error() {
    let s =
        parse(r#"{"mcp":{"servers":{"s":{"type":"local","command":["a"],"env":{"A":"SECRET"}}}}}"#)
            .unwrap();
    assert!(s.mcp.servers().is_empty());
    assert_eq!(s.mcp.broken()[0].name, "s");
    assert!(
        s.mcp.broken()[0].why.contains("\"env\""),
        "{}",
        s.mcp.broken()[0].why
    );
    assert!(!s.mcp.broken()[0].why.contains("SECRET"));
}
