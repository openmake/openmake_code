//! 꾸러미 더하기 — 복사한 뒤 복사한 것을 읽어 보여 주고, 허락하면 자리에 넣고 해시를 적는다. 보여 준 것과 쓰는 것이 같다.

use std::io::Read;
use std::path::{Path, PathBuf};

use omk_bridge_host::visible;
use serde_json::Value;

use crate::commands::{one_line, read_text};
use crate::context::{Context, Stop};
use crate::trust::{self, BundleTrust};
use crate::tty::{self, Tty};
use crate::window::Window;
use crate::{front, out, received};

const FILES_MAX: usize = 2_000;
const BYTES_MAX: u64 = 64 << 20;
const DEPTH_MAX: usize = 16;
const DESCRIPTION_SHOWN: usize = 200;
/// 꾸러미에서 읽는 것 — 나머지는 복사하지 않고 알린다.
const TOP: [&str; 5] = ["bundle.json", "skills", "commands", "agents", "mcp.json"];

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

fn manifest(text: &str) -> Result<Manifest, String> {
    let Ok(Value::Object(all)) = serde_json::from_str(text) else {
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
    let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-';
    // 폴더 이름이 된다 — `..` 나 `/` 가 들 수 없다.
    if name.is_empty() || name.len() > 32 || !name.bytes().all(ok) {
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
    let incoming = place.join(format!(".incoming-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&incoming);
    let added = offer(ctx, tty, from, &place, &incoming, &name).await;
    let _ = std::fs::remove_dir_all(&incoming);
    match added? {
        true => out::say(&format!("꾸러미 {name} 을 더했습니다")),
        false => out::say("더하지 않았습니다"),
    }
    Ok(0)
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
    for skipped in &copy.skipped {
        out::err(&format!("복사하지 않았습니다: {}", visible::line(skipped)));
    }
    let now = read_manifest(incoming)?;
    if now.name != name {
        return Err("복사하는 동안 꾸러미가 바뀌었습니다".to_owned());
    }
    let digest = trust::tree_digest(incoming)?;
    let (found, notices) = received::bundle(incoming);
    crate::extensions::tell(&notices);
    let mut w = Window::new();
    w.say(&format!(
        "꾸러미 {name} 을 더합니다. 꾸러미가 적은 판과 설명"
    ));
    w.given(&now.version);
    w.given(&short(&now.description));
    received::describe(&mut w, &found, received::ASKS);
    if let servers @ 1.. = mcp_servers(incoming)? {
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
        mcp: Default::default(),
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

/// 꾸러미의 `mcp.json` 에 적힌 서버의 수 — 읽지 못하면 더하지 않는다.
fn mcp_servers(dir: &Path) -> Result<usize, String> {
    let file = dir.join("mcp.json");
    if !file.exists() {
        return Ok(0);
    }
    let text = read_text(&file).map_err(|why| format!("mcp.json: {why}"))?;
    let v: Value = serde_json::from_str(&text).map_err(|_| "mcp.json: JSON 이 아닙니다")?;
    Ok(v["mcp"]["servers"].as_object().map_or(0, |s| s.len()))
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
    fn manifest_rules() {
        let m = manifest(r#"{"name":"ok","version":"1.0","description":"d"}"#).unwrap();
        assert_eq!(
            (m.name.as_str(), m.version.as_str(), m.description.as_str()),
            ("ok", "1.0", "d")
        );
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
