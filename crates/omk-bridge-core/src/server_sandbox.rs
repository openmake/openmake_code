//! 사용자가 설정한 상주 프로그램(로컬 에이전트의 MCP 서버)을 가두는 샌드박스(macOS) — 규칙은 exec 프로파일과 같고 두 가지가 다르다.
//!
//! - 홈의 공용 캐시(`~/.npm` 등)와 사용자 임시 폴더에는 쓰지 못한다 — 사용자의 다음 실행이 샌드박스 밖에서 그것을 읽는다. 대신 서버마다 전용
//!   폴더(`~/.openmake/mcp/<이름>`)를 주고 환경변수로 캐시·임시 폴더를 그리로 보낸다.
//! - 설정의 `allow_paths` 를 읽기·쓰기로 더 연다. 자격 파일은 그래도 막는다.
//!
//! 전용 폴더와 `allow_paths` 는 푼 경로가 적힌 글자와 같을 때만 연다. 프로파일은 실제 경로로 판정하므로, 갇힌 서버가 그 자리를 다른 곳을
//! 가리키는 링크로 바꿔도 링크 너머는 열리지 않는다 — 다음에 띄울 때도 링크를 풀어 열지 않고 거절한다.

use std::fs::DirBuilder;

use crate::constants::SANDBOX_BIN;
use crate::git_trust::{GitPaths, detect_git_top, protected_git_dirs};
// macOS(`sandbox-exec`) 전용이라 빌드 OS 와 상관없이 POSIX 경로다.
use crate::node_path::posix as node_path;
use crate::platform::Platform;
use crate::realpath;
use crate::sandbox_profile::{build_server_profile, within};
use crate::timed_fs::FsGate;

/// 전용 폴더들을 두는 자리(`~/.openmake` 아래).
const DATA_DIR: &str = "mcp";
const TMP: &str = "tmp";
/// 받아 둔 패키지·컴파일 결과·임시 파일의 자리 — (환경변수, 전용 폴더 안의 이름). 여기 없는 도구는 홈 캐시에 쓰지 못해 실패할 수 있다(열리지
/// 않는다).
const ENV: &[(&str, &str)] = &[
    // 끝의 `/` 는 macOS 의 TMPDIR 관행이다.
    ("TMPDIR", "tmp/"),
    ("XDG_CACHE_HOME", "xdg"),
    ("npm_config_cache", "npm"),
    ("COREPACK_HOME", "corepack"),
    ("PNPM_HOME", "pnpm"),
    ("YARN_GLOBAL_FOLDER", "yarn"),
    ("BUN_INSTALL_CACHE_DIR", "bun"),
    ("DENO_DIR", "deno"),
    ("PIP_CACHE_DIR", "pip"),
    ("PIPX_HOME", "pipx"),
    ("UV_CACHE_DIR", "uv"),
    ("UV_TOOL_DIR", "uv-tools"),
    ("GOCACHE", "go-build"),
    ("GOMODCACHE", "go-mod"),
];

/// 연결 폴더 하나에서 서버들을 가두는 데 쓰는 값.
#[derive(Debug, Clone)]
pub struct ServerSandbox {
    root: String,
    git: Option<GitPaths>,
    protect: Vec<GitPaths>,
    top: Option<String>,
    home: String,
    /// `~/.openmake`.
    base: String,
}

/// 서버 하나를 띄우는 방법 — `wrapper` 뒤에 실행 파일의 절대 경로와 인자를 붙이고, `env` 를 바탕 환경에 더한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confined {
    pub wrapper: [String; 3],
    pub env: Vec<(String, String)>,
}

/// 전용 폴더의 이름 — APFS 는 대소문자를 가리지 않으므로, 대소문자만 다른 두 서버가 한 폴더를 쓰지 않게 대문자를 `+소문자` 로 적는다.
fn folder_name(server: &str) -> String {
    let mut out = String::with_capacity(server.len());
    for c in server.chars() {
        if c.is_ascii_uppercase() {
            out.push('+');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// 링크를 거치지 않는 폴더로 만든다(있으면 그대로).
fn make_dir(p: &str) -> Result<(), String> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut dir = DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut dir, 0o700);
    match dir.create(p) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
            return Err(format!("{p} 를 만들지 못했습니다({})", e.kind()));
        }
        _ => {}
    }
    let plain = std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir());
    if plain && realpath::native(p).is_ok_and(|r| r == p) {
        Ok(())
    } else {
        Err(format!("{p} 가 폴더가 아니거나 링크입니다"))
    }
}

impl ServerSandbox {
    /// `base` 는 `~/.openmake`(전용 폴더를 둘 자리, 이미 있어야 한다).
    pub async fn detect(
        root: &str,
        env: &[(String, String)],
        platform: Platform,
        home: &str,
        base: &str,
        fs_timeout_ms: u64,
    ) -> Result<ServerSandbox, String> {
        let gate = FsGate::new(fs_timeout_ms);
        let (git, top) = detect_git_top(root, env, platform, true, &gate)
            .await
            .map_or((None, None), |(g, t)| (Some(g), t));
        let (root, home, base) = (root.to_owned(), home.to_owned(), base.to_owned());
        gate.run("샌드박스 준비", move || {
            let real = |p: &str| {
                realpath::native(p).map_err(|e| format!("{p} 를 풀지 못했습니다({})", e.kind()))
            };
            Ok(ServerSandbox {
                protect: protected_git_dirs(git.as_ref(), &root),
                git,
                top,
                home: real(&home)?,
                base: real(&base)?,
                root,
            })
        })
        .await
    }

    /// 서버의 전용 폴더.
    pub fn data_dir(&self, server: &str) -> String {
        node_path::join(&[&self.base, DATA_DIR, &folder_name(server)])
    }

    fn check_allowed(&self, p: &str) -> Result<String, String> {
        let p = match p.trim_end_matches('/') {
            "" => "/",
            t => t,
        };
        match realpath::native(p) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(format!("allow_paths 의 {p} 가 없습니다"));
            }
            Err(e) => {
                return Err(format!(
                    "allow_paths 의 {p} 를 풀지 못했습니다({})",
                    e.kind()
                ));
            }
            Ok(real) if real != p => {
                return Err(format!(
                    "allow_paths 의 {p} 는 링크를 거치거나 표기가 다릅니다 — 실제 경로는 {real} 입니다"
                ));
            }
            Ok(_) => {}
        }
        if within(&self.home, p) {
            return Err(format!(
                "allow_paths 의 {p} 는 홈 전체를 엽니다 — 필요한 폴더만 적거나 격리를 푸세요"
            ));
        }
        if within(p, &self.base) || within(&self.base, p) {
            return Err(format!(
                "allow_paths 의 {p} 에는 OpenMake 의 설정이 있어 열지 않습니다"
            ));
        }
        Ok(p.to_owned())
    }

    /// 전용 폴더를 만들고 프로파일을 짠다. 오류에는 `allow_paths` 의 경로가 들어간다.
    pub fn confine(&self, server: &str, allow_paths: &[String]) -> Result<Confined, String> {
        let data = self.data_dir(server);
        make_dir(&node_path::dirname(&data))?;
        make_dir(&data)?;
        make_dir(&node_path::join(&[&data, TMP]))?;
        let mut open = vec![data.clone()];
        for p in allow_paths {
            open.push(self.check_allowed(p)?);
        }
        let profile = build_server_profile(
            &self.root,
            self.git.as_ref(),
            &self.protect,
            &self.home,
            self.top.as_deref(),
            &open,
        );
        Ok(Confined {
            wrapper: [SANDBOX_BIN.to_owned(), "-p".to_owned(), profile],
            env: ENV
                .iter()
                .map(|(k, v)| ((*k).to_owned(), format!("{data}/{v}")))
                .collect(),
        })
    }
}

#[cfg(all(test, unix))]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::fs;

    struct Lab(String);
    impl Drop for Lab {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    impl Lab {
        fn new(name: &str) -> Lab {
            let raw =
                std::env::temp_dir().join(format!("omk-server-sb-{name}-{}", std::process::id()));
            for d in ["home/.openmake", "home/Documents/d", "home/.ssh", "work"] {
                fs::create_dir_all(raw.join(d)).unwrap();
            }
            Lab(realpath::native(raw).unwrap())
        }
        fn at(&self, rel: &str) -> String {
            format!("{}/{rel}", self.0)
        }
        fn sandbox(&self) -> ServerSandbox {
            ServerSandbox {
                root: self.at("work"),
                git: None,
                protect: Vec::new(),
                top: None,
                home: self.at("home"),
                base: self.at("home/.openmake"),
            }
        }
    }

    #[test]
    fn servers_that_differ_only_in_case_do_not_share_a_folder() {
        assert_eq!(folder_name("Files-1"), "+files-1");
        assert_ne!(folder_name("aB"), folder_name("Ab"));
    }

    #[test]
    fn allowed_paths_are_real_folders_short_of_home() {
        let l = Lab::new("allow");
        let s = l.sandbox();
        let one = |p: &str| s.confine("a", &[p.to_owned()]).map(|_| ());
        assert_eq!(one(&l.at("home/Documents/")), Ok(()));
        std::os::unix::fs::symlink(l.at("home"), l.at("home/Documents/link")).unwrap();
        for (p, why) in [
            (l.at("none"), "없습니다"),
            (l.at("home/Documents/link"), "링크"),
            (l.at("home/Documents/link/Documents"), "링크"),
            (l.at("home"), "홈 전체"),
            ("/".to_owned(), "홈 전체"),
            (l.at("home/.openmake"), "OpenMake"),
        ] {
            let e = one(&p).unwrap_err();
            assert!(e.contains(why) && e.contains(&p), "{p}: {e}");
        }
    }

    /// 갇힌 서버가 전용 폴더를 비켜 놓고 링크를 두면 다음에는 띄우지 않는다.
    #[test]
    fn a_data_folder_that_became_a_link_is_refused() {
        let l = Lab::new("data");
        let s = l.sandbox();
        let c = s.confine("a", &[]).unwrap();
        let data = s.data_dir("a");
        assert!(c.env.contains(&("TMPDIR".into(), format!("{data}/tmp/"))));
        assert!(fs::metadata(format!("{data}/tmp")).unwrap().is_dir());
        fs::rename(&data, l.at("work/moved")).unwrap();
        std::os::unix::fs::symlink(l.at("home"), &data).unwrap();
        assert!(s.confine("a", &[]).unwrap_err().contains("링크"));
    }
}
