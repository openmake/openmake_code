//! 꾸러미 더하기 — 복사한 뒤 복사한 것을 읽어 보여 주고, 허락하면 자리에 넣고 해시를 적는다. 보여 준 것과 쓰는 것이 같다.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use omk_bridge_core::server_sandbox::DATA_DIR;
use omk_bridge_host::visible;
use omk_mcp::McpConfig;
use serde_json::Value;

use crate::commands::{one_line, read_text};
use crate::context::{Context, Stop};
use crate::received_mcp::bundle_data;
use crate::trust::{self, BundleTrust};
use crate::tty::{self, Tty};
use crate::window::{self, Window};
use crate::{front, out, received, trust_cmd};

const FILES_MAX: usize = 2_000;
const BYTES_MAX: u64 = 64 << 20;
const DEPTH_MAX: usize = 16;
const DESCRIPTION_SHOWN: usize = 200;
/// 꾸러미에서 읽는 것 — 나머지는 복사하지 않고 알린다.
const TOP: [&str; 5] = ["bundle.json", "skills", "commands", "agents", "mcp.json"];

/// 묻는 동안 복사해 두는 자리의 앞부분.
const INCOMING: &str = ".incoming-";
const LEFT_FOR: Duration = Duration::from_secs(24 * 60 * 60);
const SKIPPED_SHOWN: usize = 5;
/// 더할 때는 어떻게 쓸지 모른다.
/// 꾸러미를 두는 자리의 끝 — 확인 창이 이 꼴로 꾸러미의 스킬을 알아본다([`store`]).
pub(crate) const PLACE: &str = "openmake-code/bundles";

/// 꾸러미를 두는 자리.
pub(crate) fn store(home: &str, local_app_data: Option<&str>) -> PathBuf {
    match local_app_data.filter(|_| cfg!(windows)) {
        Some(dir) => Path::new(dir).join("openmake-code").join("bundles"),
        None => Path::new(home).join(".local/share/openmake-code/bundles"),
    }
}

pub(crate) struct Manifest {
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) description: String,
}

/// 폴더의 `bundle.json` 을 읽는다.
pub(crate) fn read_manifest(dir: &Path) -> Result<Manifest, String> {
    let text = read_text(&dir.join("bundle.json")).map_err(|why| format!("bundle.json: {why}"))?;
    manifest(&text).map_err(|why| format!("bundle.json: {why}"))
}

/// 꾸러미의 이름 — 폴더 이름이 된다. `..` 나 `/` 가 들 수 없다.
fn name_ok(name: &str) -> bool {
    let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-';
    !name.is_empty() && name.len() <= 32 && name.bytes().all(ok)
}

/// Windows 의 편집기가 붙이는 표시(BOM)를 뗀다.
fn without_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

fn manifest(text: &str) -> Result<Manifest, String> {
    let Ok(Value::Object(all)) = serde_json::from_str(without_bom(text)) else {
        return Err("JSON 객체가 아닙니다".to_owned());
    };
    let known = ["name", "version", "description"];
    if let Some(k) = all.keys().find(|k| !known.contains(&k.as_str())) {
        return Err(format!("모르는 키입니다: {}", visible::line(k)));
    }
    let text = |k: &str| match all.get(k) {
        None => Ok(""),
        Some(Value::String(s)) => Ok(s.as_str()),
        Some(_) => Err(format!("{k} 은 글이어야 합니다")),
    };
    let (name, version) = (text("name")?, text("version")?.trim());
    if !name_ok(name) {
        return Err("name 은 영문 소문자·숫자·-·_ 32자 이하여야 합니다".to_owned());
    }
    if version.is_empty() || version.chars().count() > 64 {
        return Err("version 은 64자 이하의 글이어야 합니다".to_owned());
    }
    Ok(Manifest {
        name: name.to_owned(),
        version: version.to_owned(),
        description: one_line(text("description")?),
    })
}

/// 복사하면서 센다 — 재는 동안 자라는 파일도 상한 안에서만 읽는다.
#[derive(Default)]
struct Copy {
    files: usize,
    /// 폴더와 복사하지 않은 것까지 — 빈 폴더만 많은 것도 끝없이 훑지 않는다.
    entries: usize,
    bytes: u64,
    /// 최상위의 모르는 것 — 복사하지 않았다.
    skipped: Vec<String>,
}

impl Copy {
    fn folder(&mut self, from: &Path, to: &Path, depth: usize) -> Result<(), String> {
        let unreadable = |_| "폴더를 읽지 못했습니다".to_owned();
        if depth > DEPTH_MAX {
            return Err(format!("폴더가 너무 깊습니다(상한 {DEPTH_MAX}겹)"));
        }
        new_folder(to).map_err(|_| "복사할 자리를 만들지 못했습니다".to_owned())?;
        for entry in std::fs::read_dir(from).map_err(unreadable)? {
            let entry = entry.map_err(unreadable)?;
            self.entries += 1;
            if self.entries > trust::TREE_ENTRIES_MAX {
                return Err(format!("파일이 너무 많습니다(상한 {FILES_MAX}개)"));
            }
            let name = entry.file_name();
            let name = name.to_str().ok_or("파일 이름이 UTF-8이 아닙니다")?;
            if depth == 0 && !TOP.contains(&name) {
                self.skipped.push(name.to_owned());
                continue;
            }
            // 링크를 따라가지 않는 종류다.
            let kind = entry.file_type().map_err(unreadable)?;
            if kind.is_dir() {
                self.folder(&entry.path(), &to.join(name), depth + 1)?;
            } else if kind.is_file() {
                self.file(&entry.path(), &to.join(name))?;
            } else {
                return Err(format!(
                    "링크나 특수 파일이 있어 더하지 않습니다: {}",
                    visible::line(name)
                ));
            }
        }
        Ok(())
    }

    fn file(&mut self, from: &Path, to: &Path) -> Result<(), String> {
        self.files += 1;
        if self.files > FILES_MAX {
            return Err(format!("파일이 너무 많습니다(상한 {FILES_MAX}개)"));
        }
        let mut data = Vec::new();
        std::fs::File::open(from)
            .and_then(|f| f.take(BYTES_MAX - self.bytes + 1).read_to_end(&mut data))
            .map_err(|_| "파일을 읽지 못했습니다".to_owned())?;
        self.bytes += data.len() as u64;
        if self.bytes > BYTES_MAX {
            return Err("꾸러미가 너무 큽니다(상한 64MiB)".to_owned());
        }
        write_new(to, &data).map_err(|_| "파일을 쓰지 못했습니다".to_owned())
    }
}

/// 창에 보일 설명 — 길면 자른다.
fn short(description: &str) -> String {
    let mut chars = description.chars();
    let mut out: String = chars.by_ref().take(DESCRIPTION_SHOWN).collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

fn new_folder(p: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let mut b = std::fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        b.create(p)
    }
    #[cfg(not(unix))]
    std::fs::create_dir(p)
}

fn write_new(p: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    std::io::Write::write_all(&mut o.open(p)?, data)
}

/// `agent bundle add <폴더>` — 끝 코드.
pub(crate) async fn add(ctx: &Context, tty: &Tty, from: &str) -> Result<u8, Stop> {
    if !tty::interactive() {
        out::err("꾸러미는 터미널에서 내용을 보고 더합니다");
        return Ok(1);
    }
    let from = Path::new(from);
    let name = read_manifest(from)?.name;
    let place = store(&ctx.home, std::env::var("LOCALAPPDATA").ok().as_deref());
    std::fs::create_dir_all(&place).map_err(|_| "꾸러미 자리를 만들지 못했습니다".to_owned())?;
    clean(&place, &name);
    let incoming = place.join(format!("{INCOMING}{name}-{}", std::process::id()));
    let added = offer(ctx, tty, from, &place, &incoming, &name).await;
    let _ = std::fs::remove_dir_all(&incoming);
    match added? {
        true => out::say(&format!("꾸러미 {name} 을 더했습니다")),
        false => out::say("더하지 않았습니다"),
    }
    Ok(0)
}

/// 묻는 동안 끊겨 남은 복사본을 지운다 — 같은 이름의 것과 하루가 지난 것. 다른 창이 막 묻고 있는 것은 두어야 한다.
fn clean(place: &Path, name: &str) {
    for entry in std::fs::read_dir(place).into_iter().flatten().flatten() {
        let found = entry.file_name();
        let Some(rest) = found.to_str().and_then(|f| f.strip_prefix(INCOMING)) else {
            continue;
        };
        let same = rest.rsplit_once('-').is_some_and(|(n, _)| n == name);
        let made = entry.metadata().and_then(|m| m.modified()).ok();
        let old = made
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|d| d >= LEFT_FOR);
        if same || old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// 복사하고, 복사한 것을 보이고, 허락하면 자리에 넣는다. 더했으면 참.
async fn offer(
    ctx: &Context,
    tty: &Tty,
    from: &Path,
    place: &Path,
    incoming: &Path,
    name: &str,
) -> Result<bool, String> {
    let mut copy = Copy::default();
    copy.folder(from, incoming, 0)?;
    for skipped in copy.skipped.iter().take(SKIPPED_SHOWN) {
        out::err(&window::notice(&format!(
            "복사하지 않았습니다: {}",
            short(skipped)
        )));
    }
    if let more @ 1.. = copy.skipped.len().saturating_sub(SKIPPED_SHOWN) {
        out::err(&format!("복사하지 않은 것이 {more}개 더 있습니다"));
    }
    let now = read_manifest(incoming)?;
    if now.name != name {
        return Err("복사하는 동안 꾸러미가 바뀌었습니다".to_owned());
    }
    let digest = trust::tree_digest(incoming)?;
    let (found, mut notices) = received::bundle(incoming);
    let (servers, unused) = mcp_servers(incoming)?;
    notices.extend(unused);
    crate::extensions::tell(&crate::front::Printed, &notices);
    let mut w = Window::new();
    w.say(&format!(
        "꾸러미 {name} 을 더합니다. 꾸러미가 적은 판과 설명"
    ));
    w.given(&now.version);
    w.given(&short(&now.description));
    received::describe(&mut w, &found, received::ASKS);
    if servers > 0 {
        w.say(&format!(
            "MCP 서버 {servers}개는 대화를 시작할 때 서버마다 따로 묻습니다"
        ));
    }
    let target = place.join(name);
    // 링크면 가리키는 곳이 아니라 링크를 바꾼다.
    let had_old = std::fs::symlink_metadata(&target).is_ok();
    if had_old {
        let old = read_manifest(&target).map_or_else(|_| "(판을 모름)".to_owned(), |m| m.version);
        w.say("이미 있는 것을 바꿉니다. 지금 있는 판");
        w.given(&old);
    }
    let shown = w.text().ok_or(received::TOO_MANY)?;
    if !front::early(tty, &shown, "추가").await {
        return Ok(false);
    }
    // 옛것을 옮긴 뒤 새것을 넣고, 실패하면 되돌린다.
    let old = place.join(format!(".old-{name}-{}", std::process::id()));
    if had_old {
        std::fs::rename(&target, &old).map_err(|_| "옛 꾸러미를 옮기지 못했습니다".to_owned())?;
    }
    // 적는 해시는 보여 준 것의 것이다 — 그 사이에 바뀌었으면 쓸 때 어긋난다.
    let trusted = BundleTrust {
        version: now.version,
        digest,
        ..BundleTrust::default()
    };
    let placed = std::fs::rename(incoming, &target)
        .map_err(|_| "꾸러미를 넣지 못했습니다".to_owned())
        .and_then(|()| trust::update(&ctx.dir, |t| t.set_bundle(name, trusted)));
    if let Err(why) = placed {
        let _ = std::fs::remove_dir_all(&target);
        if had_old {
            let _ = std::fs::rename(&old, &target);
        }
        return Err(why);
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(true)
}

/// `agent bundle remove <이름>` — 끝 코드.
pub(crate) fn remove(ctx: &Context, name: &str) -> Result<u8, Stop> {
    let place = store(&ctx.home, std::env::var("LOCALAPPDATA").ok().as_deref());
    if remove_from(&ctx.dir, &place, name)? {
        out::say(&format!(
            "꾸러미 {name} 의 허락과 복사본, MCP 서버가 쓰던 폴더를 지웠습니다"
        ));
        out::say(trust_cmd::OPEN_TALKS);
        return Ok(0);
    }
    out::err("그 이름의 꾸러미가 없습니다");
    Ok(1)
}

/// 기록을 먼저 지운다 — 중간에 끊겨도 허락은 남지 않는다. 지운 것이 있으면 참.
fn remove_from(base: &Path, place: &Path, name: &str) -> Result<bool, String> {
    if !name_ok(name) {
        return Err("꾸러미 이름은 영문 소문자·숫자·-·_ 32자 이하입니다".to_owned());
    }
    let recorded = trust::load(base)?.forget_bundle(name);
    if recorded {
        trust::update(base, |t| {
            t.forget_bundle(name);
        })?;
    }
    let mut found = recorded;
    for target in std::iter::once(place.join(name)).chain(server_data(base, name)) {
        found |= delete(&target).map_err(|_| {
            let at = visible::line(&target.to_string_lossy());
            format!(
                "허락은 지웠지만 파일을 다 지우지 못했습니다. 이 폴더를 지우고 다시 하세요: {at}"
            )
        })?;
    }
    Ok(found)
}

/// 이 꾸러미의 MCP 서버가 쓰던 전용 폴더들. 그 자리가 링크이면 따라가지 않는다.
fn server_data(base: &Path, name: &str) -> Vec<PathBuf> {
    let all = base.join(DATA_DIR);
    if !std::fs::symlink_metadata(&all).is_ok_and(|m| m.is_dir()) {
        return Vec::new();
    }
    let head = bundle_data(name);
    let entries = std::fs::read_dir(all).into_iter().flatten().flatten();
    entries
        .filter(|e| e.file_name().to_string_lossy().starts_with(&head))
        .map(|e| e.path())
        .collect()
}

/// 있으면 지운다. 링크는 링크만 지운다 — Windows 에서 폴더를 가리키는 링크는 폴더로 지운다.
fn delete(target: &Path) -> std::io::Result<bool> {
    let Ok(found) = std::fs::symlink_metadata(target) else {
        return Ok(false);
    };
    if found.is_dir() {
        std::fs::remove_dir_all(target)?;
    } else {
        std::fs::remove_file(target).or_else(|_| std::fs::remove_dir(target))?;
    }
    Ok(true)
}

/// 꾸러미의 `mcp.json` 에 적힌, 대화를 시작할 때 물을 서버의 수와 쓰지 못할 것의 까닭 — 읽지 못하면 더하지 않는다.
fn mcp_servers(dir: &Path) -> Result<(usize, Vec<String>), String> {
    let file = dir.join("mcp.json");
    if !file.exists() {
        return Ok((0, Vec::new()));
    }
    let text = read_text(&file).map_err(|why| format!("mcp.json: {why}"))?;
    let v: Value =
        serde_json::from_str(without_bom(&text)).map_err(|_| "mcp.json: JSON 이 아닙니다")?;
    let unused = |why: &str| format!("mcp.json 의 MCP 서버를 쓰지 않습니다 — {why}");
    if v.is_object() && v.get("mcp").is_none() {
        let why = r#"맨 바깥에 mcp 가 없습니다. {"mcp": {"servers": {…}}} 꼴로 적습니다"#;
        return Ok((0, vec![unused(why)]));
    }
    Ok(match McpConfig::parse_untrusted(&text) {
        Ok(u) => {
            let broken = u.broken().iter();
            let told = broken.map(|b| format!("mcp.json 의 MCP 서버 {}: {}", b.name, b.why));
            (u.servers().len(), told.collect())
        }
        Err(e) => (0, vec![unused(&e.to_string())]),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn tmp(tag: &str) -> Tmp {
        let d = std::env::temp_dir().join(format!("omk-bundle-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("from/skills/a")).unwrap();
        std::fs::write(d.join("from/bundle.json"), "{}").unwrap();
        Tmp(d)
    }

    #[test]
    fn copies_left_behind_are_removed() {
        let t = tmp("left");
        for name in [
            ".incoming-kit-1",
            ".incoming-other-2",
            ".incoming-kit-old-3",
            "kit",
        ] {
            std::fs::create_dir_all(t.0.join(name)).unwrap();
        }
        clean(&t.0, "kit");
        let left = |name: &str| t.0.join(name).exists();
        assert!(!left(".incoming-kit-1"));
        // 다른 창이 묻고 있을 수 있는 것과 더해 둔 것은 둔다.
        assert!(left(".incoming-other-2") && left(".incoming-kit-old-3") && left("kit"));
    }

    #[test]
    fn servers_that_will_not_be_used_are_told() {
        let t = tmp("mcp");
        assert_eq!(mcp_servers(&t.0), Ok((0, Vec::new())));
        let read = |text: &str| {
            std::fs::write(t.0.join("mcp.json"), text).unwrap();
            mcp_servers(&t.0)
        };
        let docs = r#""docs":{"type":"local","command":["x"]}"#;
        let good = format!(r#"{{"mcp":{{"servers":{{{docs}}}}}}}"#);
        assert_eq!(read(&good), Ok((1, Vec::new())));
        assert_eq!(read(&format!("\u{feff}{good}")), Ok((1, Vec::new())));
        assert_eq!(read(r#"{"mcp":{"servers":{}}}"#), Ok((0, Vec::new())));
        for (text, servers, why) in [
            (
                format!(r#"{{"servers":{{{docs}}}}}"#),
                0,
                "맨 바깥에 mcp 가 없습니다",
            ),
            (
                format!(r#"{{"mcpServers":{{{docs}}}}}"#),
                0,
                "맨 바깥에 mcp 가 없습니다",
            ),
            ("{}".to_owned(), 0, "맨 바깥에 mcp 가 없습니다"),
            (format!(r#"{{"mcp":{{{docs}}}}}"#), 0, "docs"),
            ("[]".to_owned(), 0, "객체가 아닙니다"),
            (
                format!(r#"{{"mcp":{{"servers":{{{docs},"bad":{{"type":"local"}}}}}}}}"#),
                1,
                "MCP 서버 bad: ",
            ),
        ] {
            let (n, told) = read(&text).unwrap();
            assert_eq!((n, told.len()), (servers, 1), "{text} {told:?}");
            assert!(told[0].contains(why), "{text} {told:?}");
        }
        assert!(read("{").is_err());
    }

    #[test]
    fn empty_folders_are_counted_too() {
        let t = tmp("many");
        let from = t.0.join("from/skills");
        std::fs::create_dir_all(&from).unwrap();
        for i in 0..trust::TREE_ENTRIES_MAX {
            std::fs::create_dir(from.join(i.to_string())).unwrap();
        }
        let mut copy = Copy::default();
        let why = copy.folder(&t.0.join("from"), &t.0.join("to"), 0);
        assert!(why.unwrap_err().contains("너무 많습니다"));
    }

    #[test]
    fn manifest_rules() {
        let m = manifest(r#"{"name":"ok","version":"1.0","description":"d"}"#).unwrap();
        assert_eq!(
            (m.name.as_str(), m.version.as_str(), m.description.as_str()),
            ("ok", "1.0", "d")
        );
        assert!(manifest("\u{feff}{\"name\":\"ok\",\"version\":\"1\"}").is_ok());
        for bad in [
            r#"{"name":"../x","version":"1"}"#,
            r#"{"name":"..","version":"1"}"#,
            r#"{"name":"A","version":"1"}"#,
            r#"{"name":"ok"}"#,
            r#"{"name":"ok","version":" "}"#,
            r#"{"name":"ok","version":1}"#,
            r#"{"name":"ok","version":"1","extra":1}"#,
            "[]",
        ] {
            assert!(manifest(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_known_things_are_copied() {
        let t = tmp("top");
        std::fs::write(t.0.join("from/extra.txt"), "x").unwrap();
        std::fs::write(t.0.join("from/skills/a/SKILL.md"), "글").unwrap();
        let mut c = Copy::default();
        c.folder(&t.0.join("from"), &t.0.join("to"), 0).unwrap();
        assert_eq!(c.skipped, ["extra.txt"]);
        assert!(t.0.join("to/skills/a/SKILL.md").is_file());
        assert!(!t.0.join("to/extra.txt").exists());
        // 자리가 있으면 덮지 않는다.
        assert!(c.folder(&t.0.join("from"), &t.0.join("to"), 0).is_err());
    }

    #[test]
    fn copying_stops_at_the_limits() {
        let t = tmp("limits");
        let (from, to) = (t.0.join("from"), t.0.join("to"));
        let mut c = Copy {
            files: FILES_MAX,
            ..Copy::default()
        };
        assert!(c.folder(&from, &to, 0).unwrap_err().contains("너무 많"));
        std::fs::remove_dir_all(&to).unwrap();
        let mut c = Copy {
            bytes: BYTES_MAX - 1,
            ..Copy::default()
        };
        assert!(c.folder(&from, &to, 0).unwrap_err().contains("너무 큽"));
        let mut c = Copy::default();
        assert!(c.folder(&from, &to, DEPTH_MAX + 1).is_err());
    }

    /// 더한 꾸러미의 자리와 기록. 자리 밖에도 파일을 둔다.
    fn added(tag: &str) -> (Tmp, PathBuf) {
        let t = tmp(tag);
        let place = t.0.join("home/bundles");
        for (dir, file) in [
            ("home/bundles/kit", "a"),
            ("home/bundles/other", "b"),
            ("home/x", "c"),
        ] {
            std::fs::create_dir_all(t.0.join(dir)).unwrap();
            std::fs::write(t.0.join(dir).join(file), "x").unwrap();
        }
        trust::update(&t.0.join("base"), |t| {
            for name in ["kit", "other", "gone"] {
                t.set_bundle(name, BundleTrust::default());
                t.allow_bundle_mcp(name, "docs", "d");
            }
        })
        .unwrap();
        (t, place)
    }

    #[test]
    fn only_the_named_bundle_is_removed() {
        let (t, place) = added("remove");
        let base = t.0.join("base");
        let file = || std::fs::read_to_string(base.join(trust::FILE)).unwrap();
        let before = file();
        for bad in [
            "", ".", "..", "../x", "a/b", "A", "kit/", "/", "kit\\a", "..\\x",
        ] {
            assert!(remove_from(&base, &place, bad).is_err(), "{bad}");
        }
        assert_eq!(remove_from(&base, &place, "none"), Ok(false));
        assert_eq!(file(), before);
        assert!(place.join("kit/a").is_file() && t.0.join("home/x/c").is_file());

        assert_eq!(remove_from(&base, &place, "kit"), Ok(true));
        // 기록만 남은 것, 폴더만 남은 것.
        assert_eq!(remove_from(&base, &place, "gone"), Ok(true));
        std::fs::create_dir(place.join("bare")).unwrap();
        assert_eq!(remove_from(&base, &place, "bare"), Ok(true));
        assert!(!place.join("kit").exists() && !place.join("bare").exists());
        assert!(place.join("other/b").is_file() && t.0.join("home/x/c").is_file());
        let left = trust::load(&base).unwrap();
        let names: Vec<_> = left.bundles().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["other"]);
        assert!(left.bundle_mcp_allowed("other", "docs", "d"));
    }

    /// MCP 서버의 전용 폴더도 지운다. 이름이 비슷한 꾸러미, 내 서버, 받은 폴더의 것은 둔다.
    #[test]
    fn the_folders_of_its_servers_go_too() {
        let (t, place) = added("data");
        let base = t.0.join("base");
        let data = base.join(DATA_DIR);
        let kept = [
            "kit",
            "docs",
            "_b.kit-2.docs",
            "_b.other.docs",
            "_p.kit.docs",
        ];
        for dir in kept.iter().chain(&["_b.kit.docs", "_b.kit.+web"]) {
            std::fs::create_dir_all(data.join(dir)).unwrap();
            std::fs::write(data.join(dir).join("f"), "x").unwrap();
        }
        assert_eq!(remove_from(&base, &place, "kit"), Ok(true));
        let mut left: Vec<_> = std::fs::read_dir(&data)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        let mut want = kept.to_vec();
        want.sort();
        assert_eq!(left, want);
        // 앞서 지운 꾸러미가 남긴 것만 있어도 지운다.
        std::fs::create_dir(data.join("_b.old.docs")).unwrap();
        assert_eq!(remove_from(&base, &place, "old"), Ok(true));
        assert_eq!(remove_from(&base, &place, "old"), Ok(false));
    }

    #[cfg(unix)]
    #[test]
    fn links_among_the_server_folders_are_not_followed() {
        use std::os::unix::fs::symlink;
        let (t, place) = added("data-link");
        let base = t.0.join("base");
        let (data, x) = (base.join(DATA_DIR), t.0.join("home/x"));
        std::fs::create_dir_all(data.join("_b.kit.docs")).unwrap();
        symlink(&x, data.join("_b.kit.docs/in")).unwrap();
        symlink(&x, data.join("_b.kit.web")).unwrap();
        symlink(t.0.join("nowhere"), data.join("_b.kit.gone")).unwrap();
        assert_eq!(remove_from(&base, &place, "kit"), Ok(true));
        assert_eq!(std::fs::read_dir(&data).unwrap().count(), 0);
        assert!(x.join("c").is_file());

        // 전용 폴더를 두는 자리가 링크이면 그 너머를 지우지 않는다.
        std::fs::remove_dir(&data).unwrap();
        std::fs::create_dir(x.join("_b.other.docs")).unwrap();
        symlink(&x, &data).unwrap();
        assert_eq!(remove_from(&base, &place, "other"), Ok(true));
        assert!(x.join("_b.other.docs").is_dir());
    }

    /// 기록을 지우지 못하면 파일도 두고, 파일을 지우지 못해도 기록은 지워져 있다. 링크는 링크만 지운다.
    #[cfg(unix)]
    #[test]
    fn the_record_goes_first_and_links_are_not_followed() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let (t, place) = added("order");
        let base = t.0.join("base");
        symlink(t.0.join("home/x"), place.join("gone")).unwrap();
        assert_eq!(remove_from(&base, &place, "gone"), Ok(true));
        assert!(std::fs::symlink_metadata(place.join("gone")).is_err());
        assert!(t.0.join("home/x/c").is_file());

        let mode = |m| std::fs::set_permissions(&place, PermissionsExt::from_mode(m)).unwrap();
        mode(0o500);
        let why = remove_from(&base, &place, "kit");
        mode(0o700);
        // root 는 권한에 막히지 않는다.
        if let Err(why) = why {
            assert!(why.contains("허락은 지웠지만"), "{why}");
            assert!(place.join("kit").exists());
        }
        assert!(!trust::load(&base).unwrap().forget_bundle("kit"));

        let file = base.join(trust::FILE);
        std::fs::write(&file, "{").unwrap();
        assert!(remove_from(&base, &place, "other").is_err());
        assert!(place.join("other/b").is_file());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_stops_the_copy() {
        let t = tmp("link");
        std::os::unix::fs::symlink("/etc/hosts", t.0.join("from/skills/a/x")).unwrap();
        let mut c = Copy::default();
        let why = c.folder(&t.0.join("from"), &t.0.join("to"), 0);
        assert!(why.unwrap_err().contains("링크"));
    }
}
