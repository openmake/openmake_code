//! 파일 도구가 다루지 않는 자리 — 샌드박스의 도구 프로파일이 닫는 자리와 같은 목록이다(TS `closed.ts`). 파일 도구는 이 프로세스 안에서 돌아
//! 샌드박스가 막지 못하므로 경로로 본다. 이름이 아니라 푼 경로로 견준다: 닫는 자리가 링크면 가리키는 곳을 연결해도 닫힌 채다.

use crate::constants::{
    CLOSED_PLACE_ERROR, HOLDS_CLOSED_ERROR, LINUX_SANDBOX_RECORD, OWN_DIR, OWN_READ_SUBPATHS,
    SECRET_SUBPATHS, TOOL_SECRET_SUBPATHS,
};
use crate::node_error;
use crate::node_path::{SEP, join};
use crate::sandbox::secret_links;
use crate::sandbox_profile::SecretLinks;

/// 연결할 때 정한 닫힌 자리. 견줄 경로는 푼 것이어야 한다.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Closed {
    /// 안이 모두 닫힌 자리.
    places: Vec<String>,
    /// `~/.openmake` 와 그 링크가 가리키는 곳 — `kept` 만 열린다. 연결 폴더가 이 안이면(설치본을 연결) 닫지 않는다.
    own: Vec<String>,
    kept: Vec<String>,
    root_in_own: bool,
    /// 닫힌 자리로 가는 길의 링크 — 다루는 것은 가리키는 곳이 정하고, 지우지는 못한다.
    ways: Vec<String>,
    /// 다 닫지 못했을 때 사용자에게 알릴 글.
    missed: Option<String>,
}

/// `p` 가 `dir` 자신이거나 그 안인가. 구분자로 끝나는 것(드라이브의 뿌리 `D:\`)도 폴더로 본다.
fn within(p: &str, dir: &str) -> bool {
    p.strip_prefix(dir)
        .is_some_and(|r| r.is_empty() || dir.ends_with(SEP) || r.starts_with(SEP))
}

/// 닫는 자리가 전에 가리키던 곳 — Linux 샌드박스가 적어 둔 것이다. 링크가 없어져도 샌드박스와 함께 닫는다.
#[derive(Debug, Default)]
pub(crate) struct Once {
    pub(crate) own: Vec<String>,
    pub(crate) secrets: Vec<String>,
}

/// 닫는 자리가 없는 것 — 코어가 스스로 만든 폴더를 다룰 때.
pub(crate) static NONE: Closed = Closed {
    places: Vec::new(),
    own: Vec::new(),
    kept: Vec::new(),
    root_in_own: false,
    ways: Vec::new(),
    missed: None,
};

/// 표기를 접어 견준다 — 있는 것은 푼 경로가 실제 표기지만 아직 없는 이름은 알 수 없다. macOS 기본 볼륨(APFS)은 대소문자와, 한글·악센트를
/// 합쳐 쓴 것과 풀어 쓴 것을 같은 이름으로 본다. 닫는 이름은 ASCII 라 아래 표로 되지만(TS 와 같은 표) 링크가 가리키는 곳은 아무 글자나 쓴다.
fn fold(p: &str) -> String {
    if p.is_ascii() {
        return p.to_ascii_lowercase();
    }
    let nfd = icu_normalizer::DecomposingNormalizer::new_nfd();
    let mut out = String::with_capacity(p.len());
    for c in nfd.normalize(p).chars() {
        match c {
            '\u{17f}' => out.push('s'),
            '\u{212a}' => out.push('k'),
            '\u{df}' | '\u{1e9e}' => out.push_str("ss"),
            '\u{fb00}' => out.push_str("ff"),
            '\u{fb01}' => out.push_str("fi"),
            '\u{fb02}' => out.push_str("fl"),
            '\u{fb03}' => out.push_str("ffi"),
            '\u{fb04}' => out.push_str("ffl"),
            '\u{fb05}' | '\u{fb06}' => out.push_str("st"),
            // 큰 글자로 갔다 와야 낱말 끝의 꼴(ς)도 같아진다.
            c => out.extend(c.to_uppercase().flat_map(char::to_lowercase)),
        }
    }
    nfd.normalize(&out).into_owned()
}

impl Closed {
    /// `home`·`root`(연결 폴더)는 푼 경로다. 홈 자신이나 그 위를 가리키는 링크는 버린다.
    pub fn new(home: &str, root: &str, links: &SecretLinks) -> Closed {
        Closed::with(home, root, links, Once::default())
    }

    fn with(home: &str, root: &str, links: &SecretLinks, once: Once) -> Closed {
        let at = |d: &&str| join(&[home, d]);
        let targets = links.secrets.iter().chain(&links.tool_secrets);
        let targets = targets.cloned().chain(once.secrets);
        let targets = targets.filter(|t| !within(home, t));
        let names = SECRET_SUBPATHS.iter().chain(TOOL_SECRET_SUBPATHS);
        let own: Vec<String> = std::iter::once(join(&[home, OWN_DIR]))
            .chain(links.own.clone())
            .chain(once.own.into_iter().filter(|t| !within(home, t)))
            .collect();
        let kept = own
            .iter()
            .flat_map(|o| OWN_READ_SUBPATHS.iter().map(move |d| join(&[o, d])));
        let record = own.iter().map(|o| join(&[o, LINUX_SANDBOX_RECORD]));
        let places = names.map(at).chain(targets).chain(record);
        Closed {
            places: places.map(|p| fold(&p)).collect(),
            kept: kept.map(|p| fold(&p)).collect(),
            root_in_own: own.iter().any(|o| within(&fold(root), &fold(o))),
            own: own.iter().map(|p| fold(p)).collect(),
            ways: links
                .ways
                .iter()
                .chain(&links.tool_ways)
                .map(|p| fold(p))
                .collect(),
            missed: links.missed.clone(),
        }
    }

    /// 연결할 때 이 PC 를 보고 정한다. FS 를 보므로 관문 안에서 부른다. 홈이 있는데 풀지 못하면 견줄 자리를 몰라 실패다(홈이 없으면 닫을 것도 없다).
    pub(crate) fn find(home: &str, root: &str) -> Result<Closed, String> {
        let home = match crate::realpath::native(home) {
            Ok(h) => h,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => home.to_owned(),
            Err(e) => return Err(node_error::format(&e, "realpath", Some(home))),
        };
        #[cfg(unix)]
        let once = crate::linux_sandbox::once(&home, root)?;
        #[cfg(not(unix))]
        let once = Once::default();
        Ok(Closed::with(&home, root, &secret_links(&home, root), once))
    }

    /// 다 닫지 못했으면 알릴 글.
    pub(crate) fn missed(&self) -> Option<&str> {
        self.missed.as_deref()
    }

    /// `p`(푼 경로)가 닫힌 자리이거나 그 안인가.
    pub fn has(&self, p: &str) -> bool {
        let p = fold(p);
        let inside = |list: &[String]| list.iter().any(|c| within(&p, c));
        inside(&self.places) || (!self.root_in_own && inside(&self.own) && !inside(&self.kept))
    }

    /// `p`(푼 경로)가 비밀인가 — [`Closed::has`] 와 달리 전용 폴더(`~/.openmake`)의 나머지는 치지 않는다. 그 안의 스킬처럼 이 프로그램이
    /// 스스로 찾아 읽는 것에 쓴다.
    pub fn is_secret(&self, p: &str) -> bool {
        let p = fold(p);
        self.places.iter().any(|c| within(&p, c))
    }

    /// `p`(푼 경로) 안에 닫힌 자리나 그리로 가는 링크가 있는가 — 폴더째 지우지 못하게 한다.
    pub fn is_under(&self, p: &str) -> bool {
        let p = fold(p);
        let mut all = self.places.iter().chain(&self.own).chain(&self.ways);
        all.any(|c| within(c, &p))
    }

    /// 연결 폴더 `root` 자신이 자격증명 자리 안인가.
    pub fn covers_root(&self, root: &str) -> bool {
        self.root_in_own || self.has(root)
    }

    pub(crate) fn check(&self, p: &str, rel: Option<&str>) -> Result<(), String> {
        if self.has(p) {
            return Err(format!("{CLOSED_PLACE_ERROR}{}", rel.unwrap_or(".")));
        }
        Ok(())
    }

    /// `p`(푼 경로)를 지워도 되는가 — 닫힌 자리도, 그것이 든 폴더도 지우지 않는다.
    pub(crate) fn check_delete(&self, p: &str, rel: Option<&str>) -> Result<(), String> {
        self.check(p, rel)?;
        if self.is_under(p) {
            return Err(format!("{HOLDS_CLOSED_ERROR}{}", rel.unwrap_or(".")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Closed, fold, within};
    use crate::node_path::join;
    use crate::sandbox_profile::SecretLinks;

    /// 이 OS 의 꼴로 쓴 경로 — 제품이 견주는 것은 푼 경로라 Windows 에서는 구분자가 `\` 다.
    fn os(p: &str) -> String {
        join(&[p])
    }

    /// 거쳐 가는 링크는 지우지 못하고 그 폴더도 통째로 지우지 못한다. 옆의 것은 지운다.
    #[test]
    fn links_on_the_way_are_not_deleted() {
        let links = SecretLinks {
            ways: vec![os("/h/repo/in/a")],
            tool_ways: vec![os("/h/repo/t")],
            ..SecretLinks::default()
        };
        let closed = Closed::new(&os("/h"), &os("/h/repo"), &links);
        for p in ["/h/repo/in/a", "/h/repo/in", "/h/repo/t"] {
            assert!(closed.check_delete(&os(p), None).is_err(), "{p}");
            assert!(closed.check(&os(p), None).is_ok(), "{p}");
        }
        assert!(closed.check_delete(&os("/h/repo/in/b"), None).is_ok());
    }

    /// 아직 없던 대상이 다른 표기로 생겨도 닫힌 자리다 — 풀어 쓴 한글과 악센트, 대소문자.
    #[test]
    fn a_place_made_later_under_another_spelling_is_closed() {
        let links = SecretLinks {
            secrets: vec![os("/h/repo/\u{e9}\u{ac00}\u{3c3}")],
            ..SecretLinks::default()
        };
        let closed = Closed::new(&os("/h"), &os("/h/repo"), &links);
        for name in [
            "\u{e9}\u{ac00}\u{3c3}",
            "e\u{301}\u{1100}\u{1161}\u{3c3}",
            "\u{c9}\u{ac00}\u{3a3}",
            "E\u{301}\u{ac00}\u{3c2}",
        ] {
            assert!(closed.has(&os(&format!("/h/repo/{name}/id"))), "{name}");
        }
        assert!(!closed.has(&os("/h/repo/e\u{ac00}\u{3c3}/id")));
        assert!(!closed.has(&os("/h/repo/\u{e9}\u{ac01}\u{3c3}/id")));
    }

    #[test]
    fn names_are_folded_to_ascii() {
        assert_eq!(fold("/H/.Config"), "/h/.config");
        for (from, to) in [
            ("\u{17f}\u{212a}", "sk"),
            ("\u{df}\u{1e9e}", "ssss"),
            ("\u{fb00}\u{fb01}\u{fb02}", "fffifl"),
            ("\u{fb03}\u{fb04}", "ffiffl"),
            ("\u{fb05}\u{fb06}", "stst"),
            ("가É", "\u{1100}\u{1161}e\u{301}"),
        ] {
            assert_eq!(fold(from), to);
        }
    }

    /// 드라이브의 뿌리처럼 구분자로 끝나는 자리도 그 안을 닫는다.
    #[test]
    fn a_place_that_is_a_root_closes_what_is_in_it() {
        assert!(within(&os("/keys/a"), &os("/")) && within(&os("/"), &os("/")));
        assert!(!within(&os("/keys2"), &os("/keys")));
        if cfg!(windows) {
            let links = SecretLinks {
                secrets: vec!["D:\\".into(), "C:\\".into()],
                ..SecretLinks::default()
            };
            let c = Closed::new("C:\\u\\me", "C:\\u\\me\\w", &links);
            assert!(c.has("D:\\keys\\a") && c.is_secret("D:\\") && c.is_under("D:\\"));
            // 홈을 품은 것은 버린다.
            assert!(!c.has("C:\\u\\me\\w") && !c.has("C:\\other"));
        }
    }
}
