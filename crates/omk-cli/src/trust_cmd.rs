//! 받은 것에 준 허락을 보고 거두는 명령 — `agent trust`, `agent trust forget <폴더>`. 묻지 않는다: 거두는 것은 허락을 늘리지 않는다.

use std::collections::BTreeMap;
use std::path::Path;

use crate::context::{self, Context, Stop};
use crate::trust::{self, Text, Trust};
use crate::{out, window};

/// 거둔 뒤에 알릴 것.
pub(crate) const OPEN_TALKS: &str = "지금 열려 있는 대화는 끝날 때까지 그대로 씁니다";

/// `agent trust` — 끝 코드.
pub(crate) fn list(ctx: &Context) -> Result<u8, Stop> {
    for line in lines(&trust::load(&ctx.dir)?) {
        out::say(&window::listed(&line));
    }
    Ok(0)
}

fn lines(trust: &Trust) -> Vec<String> {
    let mut all = Vec::new();
    let servers = |all: &mut Vec<String>, what: &str, of: &BTreeMap<String, String>| {
        let names: Vec<&str> = of.keys().map(String::as_str).collect();
        if !names.is_empty() {
            all.push(format!("  {what} MCP 서버: {}", names.join(", ")));
        }
    };
    for f in trust.folders() {
        all.push(format!("폴더 {}", f.path));
        match f.text {
            Some(Text::Allow) => all.push("  스킬·명령·에이전트: 허락".to_owned()),
            Some(Text::Deny) => all.push("  스킬·명령·에이전트: 거절".to_owned()),
            None => {}
        }
        servers(&mut all, "허락한", &f.mcp);
        servers(&mut all, "거절한", &f.refused);
        if !f.decided.is_empty() {
            all.push(format!("  정한 날: {}", f.decided));
        }
    }
    for (name, b) in trust.bundles() {
        all.push(format!("꾸러미 {name} (판 {})", b.version));
        servers(&mut all, "허락한", &b.mcp);
        servers(&mut all, "거절한", &b.refused);
    }
    if all.is_empty() {
        return vec!["허락한 것이 없습니다".to_owned()];
    }
    all.push("폴더의 허락을 거두려면: openmake-code agent trust forget <폴더>".to_owned());
    all.push("꾸러미를 지우려면: openmake-code agent bundle remove <이름>".to_owned());
    all
}

/// `agent trust forget <폴더>` — 끝 코드.
pub(crate) fn forget(ctx: &Context, folder: &str) -> Result<u8, Stop> {
    let gone = forget_in(&ctx.dir, folder)?;
    for path in &gone {
        out::say(&window::listed(&format!(
            "허락을 거뒀습니다: {path}. 다음에 열 때 다시 묻습니다"
        )));
    }
    if gone.is_empty() {
        out::err("이 폴더에 허락한 것이 없습니다");
        return Ok(1);
    }
    out::say(OPEN_TALKS);
    Ok(0)
}

/// 거둔 폴더들. 없으면 파일을 쓰지 않는다. 준 경로가 이제 다른 곳을 가리키는 링크면 적힌 그대로의 것도 거둔다.
fn forget_in(base: &Path, folder: &str) -> Result<Vec<String>, String> {
    let full = context::resolve(folder)?;
    let mut paths = vec![real(&full), full];
    paths.dedup();
    let mut now = trust::load(base)?;
    paths.retain(|p| now.forget_folder(p));
    if !paths.is_empty() {
        trust::update(base, |t| {
            for p in &paths {
                t.forget_folder(p);
            }
        })?;
    }
    Ok(paths)
}

/// 허락을 적을 때와 같은 실제 경로. 없어진 폴더면 남아 있는 가장 가까운 위 폴더까지만 푼다.
fn real(full: &str) -> String {
    let mut at = Path::new(full);
    let mut below = Vec::new();
    loop {
        if let Some(found) = at.to_str().and_then(|p| context::realpath(p).ok()) {
            let mut all = Path::new(&found).to_owned();
            all.extend(below.iter().rev());
            return all.to_string_lossy().into_owned();
        }
        let (Some(up), Some(name)) = (at.parent(), at.file_name()) else {
            return full.to_owned();
        };
        below.push(name);
        at = up;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    struct Tmp(std::path::PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn tmp(tag: &str) -> Tmp {
        let d = std::env::temp_dir().join(format!("omk-trust-cmd-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("work")).unwrap();
        Tmp(d)
    }

    fn allow(base: &Path, path: &str) {
        trust::update(base, |t| {
            t.set_text(path, Text::Allow, "p", "now");
            t.set_body(path, "b");
            t.allow_mcp(path, "docs", "d1");
            t.refuse_mcp(path, "far", "d2");
        })
        .unwrap();
    }

    #[test]
    fn a_folder_is_forgotten_even_after_it_is_gone() {
        let t = tmp("gone");
        let base = t.0.join("base");
        let given = t.0.join("work/repo");
        std::fs::create_dir(&given).unwrap();
        let given = given.to_str().unwrap();
        let real_path = context::realpath(given).unwrap();
        let file = || std::fs::read_to_string(base.join(trust::FILE)).unwrap();
        for gone in [false, true] {
            allow(&base, &real_path);
            allow(&base, "/other");
            if gone {
                std::fs::remove_dir(given).unwrap();
            }
            assert_eq!(
                forget_in(&base, given),
                Ok(vec![real_path.clone()]),
                "{gone}"
            );
            let left = trust::load(&base).unwrap();
            assert_eq!(left.text(&real_path, "p"), None);
            assert!(left.body(&real_path).is_none() && !left.asked_before(&real_path));
            assert!(!left.mcp_allowed(&real_path, "docs", "d1"));
            assert!(!left.mcp_refused(&real_path, "far", "d2"));
            assert_eq!(left.text("/other", "p"), Some(Text::Allow));
            assert!(left.mcp_allowed("/other", "docs", "d1"));
            // 없는 항목에는 쓰지 않는다.
            std::fs::write(base.join(trust::FILE), format!("{}\n \n", file())).unwrap();
            let before = file();
            assert_eq!(forget_in(&base, given), Ok(vec![]));
            assert_eq!(file(), before);
        }
        // 상대 경로로 준 없어진 폴더.
        let here = context::realpath(&context::cwd().unwrap()).unwrap();
        let below = Path::new(&here).join("no-such-folder");
        let below = below.to_str().unwrap().to_owned();
        allow(&base, &below);
        assert_eq!(
            forget_in(&base, "./none/../no-such-folder"),
            Ok(vec![below])
        );

        std::fs::write(base.join(trust::FILE), "{").unwrap();
        assert!(forget_in(&base, given).is_err());
        assert_eq!(file(), "{");
        let none = t.0.join("none");
        assert_eq!(forget_in(&none, given), Ok(vec![]));
        assert!(!none.exists());
    }

    /// 링크를 거쳐 준 없어진 폴더도 찾고, 폴더가 링크로 바뀌었으면 적힌 것을 거둔다.
    #[cfg(unix)]
    #[test]
    fn a_folder_is_found_through_links() {
        let t = tmp("links");
        let base = t.0.join("base");
        let work = context::realpath(t.0.join("work").to_str().unwrap()).unwrap();
        std::os::unix::fs::symlink(t.0.join("work"), t.0.join("way")).unwrap();
        allow(&base, &format!("{work}/a/b"));
        let way = t.0.join("way/a/b");
        let got = forget_in(&base, way.to_str().unwrap());
        assert_eq!(got, Ok(vec![format!("{work}/a/b")]));

        let moved = format!("{work}/moved");
        allow(&base, &moved);
        std::os::unix::fs::symlink(t.0.join("base"), &moved).unwrap();
        assert_eq!(forget_in(&base, &moved), Ok(vec![moved.clone()]));
    }

    #[test]
    fn what_was_allowed_is_listed_without_digests() {
        assert_eq!(lines(&Trust::default()), ["허락한 것이 없습니다"]);
        let t = tmp("list");
        allow(&t.0, "/w");
        trust::update(&t.0, |t| {
            let version = "1.0".to_owned();
            t.set_bundle(
                "kit",
                trust::BundleTrust {
                    version,
                    digest: "d3".to_owned(),
                    ..Default::default()
                },
            );
        })
        .unwrap();
        let all = lines(&trust::load(&t.0).unwrap());
        assert_eq!(
            all[..6],
            [
                "폴더 /w",
                "  스킬·명령·에이전트: 허락",
                "  허락한 MCP 서버: docs",
                "  거절한 MCP 서버: far",
                "  정한 날: now",
                "꾸러미 kit (판 1.0)",
            ]
        );
        assert_eq!(all.len(), 8);
    }
}
