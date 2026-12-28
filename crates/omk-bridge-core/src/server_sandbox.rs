//! 사용자가 설정한 상주 프로그램(로컬 에이전트의 MCP 서버)을 가두는 샌드박스 — macOS 는 `sandbox-exec`, Linux 는 bwrap 이 돌 때만. 규칙은 exec 와
//! 같고 두 가지가 다르다.
//!
//! - 연결 폴더의 전용 캐시 대신 서버마다 전용 폴더(`~/.openmake/mcp/<이름>`)를 준다. 갖추는 것과 환경변수는 전용 캐시와 같다(`exec_cache`).
//! - 설정의 `allow_paths` 를 읽기·쓰기로 더 연다. 자격 파일은 그래도 막는다.
//!
//! Linux 에서 더 다른 것은 `linux_sandbox::server_args` 에 적었다.
//!
//! 전용 폴더와 `allow_paths` 는 푼 경로가 적힌 글자와 같을 때만 연다. 프로파일은 실제 경로로 판정하므로, 갇힌 서버가 그 자리를 다른 곳을
//! 가리키는 링크로 바꿔도 링크 너머는 열리지 않는다 — 다음에 띄울 때도 링크를 풀어 열지 않고 거절한다.

use std::fs::DirBuilder;

use crate::constants::SANDBOX_BIN;
use crate::git_trust::{GitPaths, detect_git_top, protected_git_dirs};
#[cfg(unix)]
use crate::linux_sandbox::{self, LinuxSandboxSpec, Record, Seen};
// 샌드박스가 있는 OS(macOS·Linux)에서만 쓰므로 빌드 OS 와 상관없이 POSIX 경로다.
use crate::node_path::posix as node_path;
use crate::platform::Platform;
use crate::realpath;
use crate::sandbox::secret_links;
use crate::sandbox_profile::{SecretLinks, ToolRead, build_server_profile, within};
use crate::timed_fs::FsGate;

/// 전용 폴더들을 두는 자리(`~/.openmake` 아래).
pub const DATA_DIR: &str = "mcp";
/// 도구 캐시 말고 실행 파일까지 두는 자리 — exec 는 사용자가 깔아 둔 것을 쓰지만, 서버는 스스로 받은 것을 돌린다. (환경변수, 전용 폴더 안의 이름).
const TOOL_DIRS: [(&str, &str); 2] = [("PIPX_HOME", "pipx"), ("UV_TOOL_DIR", "uv-tools")];

/// 연결 폴더 하나에서 서버들을 가두는 데 쓰는 값.
#[derive(Debug, Clone)]
pub struct ServerSandbox {
    root: String,
    git: Option<GitPaths>,
    protect: Vec<GitPaths>,
    /// 다시 여는 작업 트리 최상위와, 닫는 자리의 링크가 가리키는 곳. macOS 만 쓴다.
    read: Box<ToolRead>,
    home: String,
    /// `~/.openmake`.
    base: String,
    /// Linux 에서 이 PC 에서 도는 bwrap — 없으면 macOS 의 `sandbox-exec` 다.
    #[cfg(unix)]
    bwrap: Option<String>,
    /// 연결할 때 본 git 자리.
    #[cfg(unix)]
    seen: Box<Seen>,
}

/// 서버 하나를 띄우는 방법 — `bin` 에 `args`, 서버 실행 파일의 절대 경로와 그 인자를 차례로 주고, `env` 를 바탕 환경에 더한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confined {
    pub bin: String,
    pub args: Vec<String>,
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
    /// `base` 는 `~/.openmake`(전용 폴더를 둘 자리, 이미 있어야 한다). Linux 에서 bwrap 이 없거나 돌지 않거나 사용자가 껐으면 `None` —
    /// 가둘 수단이 없는 PC 다. 다른 OS 는 부르는 쪽이 먼저 가른다.
    pub async fn detect(
        root: &str,
        env: &[(String, String)],
        platform: Platform,
        home: &str,
        base: &str,
        fs_timeout_ms: u64,
    ) -> Result<Option<ServerSandbox>, String> {
        let found = Self::prepare(root, env, platform, home, base, fs_timeout_ms).await?;
        #[cfg(unix)]
        if platform == Platform::Linux {
            return match found {
                Some(found) => found.with_bwrap().await,
                None => Ok(None),
            };
        }
        Ok(found)
    }

    /// 이 Linux PC 에서 bwrap 으로 가둘 수 있는지만 본다. `~/.openmake` 가 아직 없어도 되고, 아무것도 만들지 않는다.
    pub async fn works_here(
        root: &str,
        env: &[(String, String)],
        home: &str,
        fs_timeout_ms: u64,
    ) -> bool {
        let found = Self::prepare(root, env, Platform::Linux, home, home, fs_timeout_ms).await;
        #[cfg(unix)]
        if let Ok(Some(found)) = found {
            // 전용 폴더 자리에는 어차피 붙이는 연결 폴더를 둔다.
            let spec = found.linux_spec(found.root.clone());
            let Some(bin) = linux_sandbox::installed() else {
                return false;
            };
            // 까닭이 있어 거절하는 PC 는 가두는 PC 다.
            let Ok(mut record) = Record::load(&spec.home) else {
                return true;
            };
            let seen = Seen::see(&spec, &mut record);
            let works = linux_sandbox::confines_servers(&bin, &spec, &seen, &mut record).await;
            return works != Ok(false);
        }
        #[cfg(not(unix))]
        drop(found);
        false
    }

    async fn prepare(
        root: &str,
        env: &[(String, String)],
        platform: Platform,
        home: &str,
        base: &str,
        fs_timeout_ms: u64,
    ) -> Result<Option<ServerSandbox>, String> {
        let linux = platform == Platform::Linux;
        #[cfg(unix)]
        if linux && !crate::sandbox::linux_sandbox_requested(platform, env) {
            return Ok(None);
        }
        let gate = FsGate::new(fs_timeout_ms);
        // 탐지 git 을 `sandbox-exec` 로 감싸는 것은 macOS 뿐이다.
        let (git, top) = detect_git_top(root, env, platform, !linux, &gate)
            .await
            .map_or((None, None), |(g, t)| (Some(g), t));
        let (root, home, base) = (root.to_owned(), home.to_owned(), base.to_owned());
        let build = move || {
            let real = |p: &str| {
                realpath::native(p).map_err(|e| format!("{p} 를 풀지 못했습니다({})", e.kind()))
            };
            let home = real(&home)?;
            Ok(ServerSandbox {
                protect: protected_git_dirs(git.as_ref(), &root),
                git,
                read: Box::new(ToolRead {
                    top,
                    links: if linux {
                        SecretLinks::default()
                    } else {
                        secret_links(&home, &root)
                    },
                    ..ToolRead::default()
                }),
                home,
                base: real(&base)?,
                root,
                #[cfg(unix)]
                bwrap: None,
                #[cfg(unix)]
                seen: Box::default(),
            })
        };
        gate.run("샌드박스 준비", build).await.map(Some)
    }

    /// bwrap 을 실제로 한 번 띄워 본다 — 서버마다 쓰는 인자 그대로, 전용 폴더 자리에는 그 위 폴더를 둔다.
    ///
    /// 그 폴더를 못 만들어도 띄워 본다: 가둘 때만 쓰는 폴더라, bwrap 이 돌지 않는 PC 에서는 없어도 된다(`None`). 돌면 가두지 않은 채 띄우지 않고
    /// 못 만든 까닭으로 거절한다. 이때 전용 폴더 자리에는 어차피 붙이는 연결 폴더를 둔다 — 도는 bwrap 을 돌지 않는다고 볼 까닭이 늘지 않는다.
    #[cfg(unix)]
    async fn with_bwrap(mut self) -> Result<Option<ServerSandbox>, String> {
        let servers = node_path::join(&[&self.base, DATA_DIR]);
        let made = make_dir(&servers);
        let data = if made.is_ok() {
            servers
        } else {
            self.root.clone()
        };
        let spec = self.linux_spec(data);
        let Some(bin) = linux_sandbox::installed() else {
            return Ok(None);
        };
        let mut record = Record::load(&spec.home)?;
        *self.seen = Seen::see(&spec, &mut record);
        let works = linux_sandbox::confines_servers(&bin, &spec, &self.seen, &mut record).await;
        record.save();
        if !works? {
            return Ok(None);
        }
        self.bwrap = Some(bin);
        made.map(|()| Some(self))
    }

    #[cfg(unix)]
    fn linux_spec(&self, data: String) -> LinuxSandboxSpec {
        LinuxSandboxSpec {
            root: self.root.clone(),
            protect: self.protect.clone(),
            home: self.home.clone(),
            cache: data,
        }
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

    /// 전용 폴더를 만들고 감쌀 것을 짠다. `cwd` 는 서버의 현재 폴더(절대 경로). 오류에는 `allow_paths` 의 경로가 들어간다.
    pub fn confine(
        &self,
        server: &str,
        allow_paths: &[String],
        cwd: &str,
        received: bool,
    ) -> Result<Confined, String> {
        let data = self.data_dir(server);
        make_dir(&node_path::dirname(&data))?;
        make_dir(&data)?;
        #[cfg(unix)]
        crate::exec_cache::ready(&self.home, &data)?;
        let allowed = allow_paths
            .iter()
            .map(|p| self.check_allowed(p))
            .collect::<Result<Vec<_>, _>>()?;
        let (bin, args) = self.wrapper(&data, allowed, cwd, received);
        Ok(Confined {
            bin,
            args,
            env: crate::exec_cache::env(&data)
                .into_iter()
                .chain(TOOL_DIRS.map(|(k, v)| (k.to_owned(), format!("{data}/{v}"))))
                .collect(),
        })
    }

    fn wrapper(
        &self,
        data: &str,
        allowed: Vec<String>,
        cwd: &str,
        received: bool,
    ) -> (String, Vec<String>) {
        #[cfg(unix)]
        if let Some(bwrap) = &self.bwrap {
            let spec = self.linux_spec(data.to_owned());
            self.seen.look_again(&self.home, &self.root);
            return (
                bwrap.clone(),
                linux_sandbox::server_args(&spec, &self.seen, &allowed, cwd, received),
            );
        }
        let _ = cwd;
        let mut open = vec![data.to_owned()];
        open.extend(allowed);
        let profile = build_server_profile(
            &self.root,
            self.git.as_ref(),
            &self.protect,
            &self.home,
            &self.read,
            &open,
            received,
        );
        (SANDBOX_BIN.to_owned(), vec!["-p".to_owned(), profile])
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
                read: Box::new(ToolRead {
                    links: secret_links(&self.at("home"), &self.at("work")),
                    ..ToolRead::default()
                }),
                home: self.at("home"),
                base: self.at("home/.openmake"),
                #[cfg(unix)]
                bwrap: None,
                #[cfg(unix)]
                seen: Box::default(),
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
        let one = |p: &str| s.confine("a", &[p.to_owned()], "/", false).map(|_| ());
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

    /// 설정 화면은 `~/.openmake` 를 만들기 전에 묻는다 — 홈에 폴더를 남기지 않는다.
    #[test]
    fn asking_whether_it_works_makes_nothing() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let l = Lab::new("ask");
        let home = l.at("work/new-home");
        fs::create_dir(&home).unwrap();
        rt.block_on(ServerSandbox::works_here(&l.at("work"), &[], &home, 5_000));
        assert_eq!(fs::read_dir(&home).unwrap().count(), 0);
    }

    /// 갇힌 서버가 전용 폴더를 비켜 놓고 링크를 두면 다음에는 띄우지 않는다.
    #[test]
    fn a_data_folder_that_became_a_link_is_refused() {
        let l = Lab::new("data");
        let s = l.sandbox();
        let c = s.confine("a", &[], "/", false).unwrap();
        let data = s.data_dir("a");
        assert!(c.env.contains(&("TMPDIR".into(), format!("{data}/tmp/"))));
        assert!(fs::metadata(format!("{data}/tmp")).unwrap().is_dir());
        fs::rename(&data, l.at("work/moved")).unwrap();
        std::os::unix::fs::symlink(l.at("home"), &data).unwrap();
        let again = s.confine("a", &[], "/", false);
        assert!(again.unwrap_err().contains("링크"));
    }

    /// 받은 서버는 밖에서 도는 프로그램의 소켓에 붙지 못하고(tmux·docker 로 나가는 길) 도구의 자격 파일을 읽지 못한다. 사용자의 서버는 전과 같다.
    #[cfg(target_os = "macos")]
    #[test]
    fn kernel_a_received_server_does_not_reach_sockets_outside() {
        let l = Lab::new("sock");
        fs::write(l.at("home/.netrc"), "x").unwrap();
        // 소켓 경로는 104 자까지다.
        let sock = format!("/private/tmp/omk-{}.sock", std::process::id());
        let outside = std::os::unix::net::UnixListener::bind(&sock);
        let run = |received: bool, script: &str| {
            let c = l.sandbox().confine("a", &[], "/", received).unwrap();
            let mut cmd = std::process::Command::new(c.bin);
            cmd.args(c.args).args(["/bin/sh", "-c", script]);
            // 다른 시험의 자식이 이 파이프를 물려받지 않게 띄울 때만 잠근다.
            cmd.stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            let held = crate::proc::spawn_lock();
            let child = cmd.spawn();
            drop(held);
            let done = child.unwrap().wait_with_output();
            done.unwrap().status.success()
        };
        let connect = format!("/usr/bin/nc -w 1 -U {sock}");
        let read = format!("cat {}", l.at("home/.netrc"));
        let got = [false, true].map(|r| (run(r, &connect), run(r, &read)));
        // 이름을 풀 때 쓰는 소켓은 열려 있어야 한다.
        let named = run(true, "/usr/bin/nc -w 1 -U /private/var/run/mDNSResponder");
        let _ = fs::remove_file(&sock);
        assert!(outside.is_ok());
        assert_eq!(got, [(true, true), (false, false)]);
        assert!(named);
    }
}
