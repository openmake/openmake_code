//! 읽기 전용 도구가 띄우는 자식 하나의 실행 조건 — TS `diagnostics.ts` `run`·`test-runner.ts` `canImportPytest` 의
//! `execFile` 자리(설계 D-64·D-65).

use crate::constants::{MAX_BUFFER, SANDBOX_BIN, SANDBOX_SPAWN_ERROR_PREFIX};
use crate::exec::FAIL_CLOSED;
use crate::exec_env::build_exec_env;
use crate::exec_path::{abs_path_entries, env_get};
use crate::msg::BridgeResult;
use crate::node_path;
use crate::platform::{Platform, path_list_separator};
use crate::proc::{self, ProcOutput, ProcSpec, Stderr, Stdin};

/// exec 호스트가 없는 코어의 거절 — worktree(D-38)와 같은 문구·같은 이유(자식에 줄 환경 사본이 없다).
pub(crate) const NO_HOST: &str = "exec 호스트가 설정되지 않았습니다";

/// `existsSync` — 심링크를 따라가고, 어떤 오류든 "없음". diagnostics·test_runner·worktree 가 쓴다.
pub(crate) fn exists(p: &str) -> bool {
    std::fs::metadata(p).is_ok()
}

/// 도구 실패 — 샌드박스 거절(프로파일 없음·sandbox-exec 자체 실패)은 exec 와 같은 모양(문구 + exitCode 126).
/// lsp_diagnostics·test_runner·worktree 가 쓴다.
pub(crate) fn tool_failure(error: String) -> BridgeResult {
    let refused =
        error == FAIL_CLOSED || error.starts_with(&format!("{SANDBOX_SPAWN_ERROR_PREFIX}("));
    BridgeResult {
        exit_code: refused.then_some(126),
        ..BridgeResult::failure(error)
    }
}

/// 감싼 실행 파일을 띄우지 못함(sandbox-exec 71) — 프로파일 문제가 아니라 재연결로 풀리지 않는다(설계 D-8). 이름은 basename.
fn spawn_refused(file: &str) -> String {
    format!(
        "{SANDBOX_SPAWN_ERROR_PREFIX}({}).",
        node_path::basename(file)
    )
}

/// 자식을 감쌀 샌드박스 — 꺼짐, 도구 프로파일(exec 프로파일 + 네트워크 차단, 설계 2026-11-14 D-1), 켜졌는데 프로파일이 없음(fail-closed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolSandbox {
    Off,
    Profile(String),
    Missing,
}

#[derive(Debug, Clone)]
pub struct ToolEnv {
    /// 호스트 환경 사본 — 자식에는 허용 목록만 간다.
    pub env: Vec<(String, String)>,
    pub platform: Platform,
    /// exec PATH(로그인 셸·mise 를 합친 값).
    pub exec_path: String,
    pub sandbox: ToolSandbox,
}

impl ToolEnv {
    /// 자식 PATH — exec PATH, 비어 있으면 환경의 `PATH` → `Path` → `""` 의 절대경로 항목만
    /// (TS `extraPath || absPathEntries(PATH || Path || '')`, 설계 D-14).
    pub(crate) fn path_value(&self) -> String {
        if !self.exec_path.is_empty() {
            return self.exec_path.clone();
        }
        let host = env_get(&self.env, "PATH")
            .into_iter()
            .chain(env_get(&self.env, "Path"))
            .find(|p| !p.is_empty())
            .unwrap_or("");
        abs_path_entries(host, self.platform)
    }

    /// 자식에 주는 환경 — 허용 목록만.
    pub(crate) fn child_env(&self) -> std::collections::BTreeMap<String, String> {
        let pairs = self.env.iter().map(|(k, v)| (k.as_str(), v.as_str()));
        build_exec_env(pairs, &self.path_value(), self.platform, &[])
    }

    /// 자식 하나 — 인자·cwd·환경은 TS 와 같고, 샌드박스가 켜졌으면 `sandbox-exec -p <도구 프로파일 텍스트>` 앞머리만 더한다
    /// (셸을 거치지 않는다). 프로파일이 없으면 exec 와 같은 fail-closed 문구로 거절한다 — 띄워야 할 때만 부른다.
    pub fn spec(
        &self,
        file: &str,
        args: &[&str],
        cwd: &str,
        timeout_ms: u64,
    ) -> Result<ProcSpec, String> {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        let (file, args) = match &self.sandbox {
            ToolSandbox::Missing => return Err(FAIL_CLOSED.to_owned()),
            ToolSandbox::Off => (file.to_owned(), args),
            ToolSandbox::Profile(p) => {
                // 프로파일은 텍스트로 넘긴다(`-p`) — 파일은 샌드박스 안의 자식이 덮어쓸 수 있었다(리뷰 F1).
                let mut wrapped = vec!["-p".to_owned(), p.clone(), file.to_owned()];
                wrapped.extend(args);
                (SANDBOX_BIN.to_owned(), wrapped)
            }
        };
        Ok(ProcSpec {
            file,
            args,
            cwd: Some(cwd.to_owned()),
            env: self.child_env(),
            timeout_ms,
            max_buffer: MAX_BUFFER as usize,
            stdin: Stdin::HeldOpen,
            stderr: Stderr::Capture,
            verbatim: false,
        })
    }

    /// 샌드박스가 켜졌는데 프로파일이 없으면 exec 와 같은 fail-closed 문구 — 자식을 띄울 자리에서 실행 파일을 찾기 **전에**
    /// 부른다(TS 는 감싸기가 PATH 확인보다 먼저 던진다 — 없는 python3 가 "깨끗함/없음"으로 보이지 않게).
    pub fn ensure_profile(&self) -> Result<(), String> {
        match self.sandbox {
            ToolSandbox::Missing => Err(FAIL_CLOSED.to_owned()),
            ToolSandbox::Off | ToolSandbox::Profile(_) => Ok(()),
        }
    }

    /// 자식 하나를 띄운다. 감싼 자식에서 sandbox-exec **자체**가 실패하면(프로파일 문법 오류 65 — `-p` 도 같다, 실행 파일
    /// execvp 실패 71 — stderr 가 `sandbox-exec:` 로 시작) "진단 없음/none" 으로 삼키지 않고 거절한다 — 65 는 프로파일 없음과
    /// 같은 문구, 71 은 띄우지 못한 실행 파일 이름으로(TS 별건 수정 M1·설계 D-8 과 같은 규칙). 이름으로 띄우는 실행 파일은 부르는 쪽이 먼저 찾아 절대경로로 넘긴다(71 과 섞이지 않게).
    pub async fn run(
        &self,
        file: &str,
        args: &[&str],
        cwd: &str,
        timeout_ms: u64,
    ) -> Result<ProcOutput, String> {
        self.run_with(file, args, cwd, timeout_ms, &[]).await
    }

    /// [`ToolEnv::run`] + 자식 환경에 더할 값(`GIT_CHILD_ENV`).
    pub(crate) async fn run_with(
        &self,
        file: &str,
        args: &[&str],
        cwd: &str,
        timeout_ms: u64,
        extra_env: &[(&str, &str)],
    ) -> Result<ProcOutput, String> {
        let mut spec = self.spec(file, args, cwd, timeout_ms)?;
        let extra = extra_env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()));
        spec.env.extend(extra);
        self.run_spec(file, spec).await
    }

    /// [`ToolEnv::run`] + 출력 상한 — 파일 목록처럼 길 수 있는 출력.
    pub(crate) async fn run_up_to(
        &self,
        max: usize,
        file: &str,
        args: &[&str],
        cwd: &str,
        timeout_ms: u64,
    ) -> Result<ProcOutput, String> {
        let mut spec = self.spec(file, args, cwd, timeout_ms)?;
        spec.max_buffer = max;
        self.run_spec(file, spec).await
    }

    async fn run_spec(&self, file: &str, spec: ProcSpec) -> Result<ProcOutput, String> {
        let out = proc::run(spec).await;
        let wrapped = matches!(self.sandbox, ToolSandbox::Profile(_));
        let code = out.end.exec_file_code();
        if wrapped && (code == 65 || code == 71) && out.stderr.starts_with("sandbox-exec:") {
            return Err(if code == 71 {
                spawn_refused(file)
            } else {
                FAIL_CLOSED.to_owned()
            });
        }
        Ok(out)
    }

    /// PATH 에서 실행 파일 찾기 — TS `onPath`(`access(X_OK)`). `unsafe` 없이 부를 수 없어 "모드에 실행 비트가 하나라도
    /// 있다"로 본다(심링크는 따라간다, 폴더도 통과 — D-69). FS 를 보므로 관문 안에서 부른다.
    /// 절대경로 항목만 본다 — 상대 항목(`bin`·`.`)은 자식 cwd(연결 폴더) 기준으로 풀려 폴더의 실행 파일을 고를 수 있다
    /// (도구 샌드박스 리뷰 R2-1 — TS 는 넘겨받는 PATH 가 이미 절대경로 항목뿐이라 결과가 같다, 설계 D-5·D-14). 찾은 절대경로로 띄운다.
    pub fn find_on_path(&self, bin: &str) -> Option<String> {
        let sep = path_list_separator(self.platform);
        self.path_value()
            .split(sep)
            .filter(|d| std::path::Path::new(d).is_absolute())
            .map(|d| node_path::join(&[d, bin]))
            .find(|p| executable(p))
    }

    /// 도구 자식으로 띄울 실행 파일 — 샌드박스가 꺼졌으면 [`find_to_run`], 켜졌으면 [`ToolEnv::find_on_path`]. 관문 안에서 부른다.
    pub(crate) fn find_tool(&self, bin: &str) -> Option<String> {
        if self.sandbox == ToolSandbox::Off {
            find_to_run(bin, &self.path_value(), self.platform, None)
        } else {
            self.find_on_path(bin)
        }
    }
}

/// PATH 에서 샌드박스 없이 띄울 실행 파일의 절대경로 — TS `findOnPath`. 폴더는 고르지 않고 Windows 는 `.exe` 를 찾는다. `not_under` 를
/// 주면 그 폴더(realpath) 안의 것은 고르지 않는다 — 확인을 거치지 않는 git 용(npx 는 폴더의 `node_modules/.bin` 을 PATH 에 넣는다).
/// FS 를 보므로 관문 안에서 부른다.
pub(crate) fn find_to_run(
    bin: &str,
    path: &str,
    platform: Platform,
    not_under: Option<&str>,
) -> Option<String> {
    let name = if platform == Platform::Win32 {
        format!("{bin}.exe")
    } else {
        bin.to_owned()
    };
    let under = |p: &str| not_under.is_some_and(|d| node_path::within(p, d));
    path.split(path_list_separator(platform))
        .filter(|d| std::path::Path::new(d).is_absolute())
        .map(|d| node_path::join(&[d, &name]))
        .find(|p| {
            std::fs::metadata(p).is_ok_and(|m| m.is_file())
                && executable(p)
                && !under(p)
                && crate::realpath::native(p).is_ok_and(|r| !under(&r))
        })
}

#[cfg(unix)]
fn executable(p: &str) -> bool {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn executable(p: &str) -> bool {
    std::fs::metadata(p).is_ok()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use super::{ToolEnv, ToolSandbox};
    use crate::platform::Platform;

    fn env(exec_path: &str, sandbox: ToolSandbox, extra: &[(&str, &str)]) -> ToolEnv {
        let mut env = vec![
            ("HOME".to_owned(), "/synthetic/home".to_owned()),
            (
                "GITHUB_TOKEN".to_owned(),
                "omk-conformance-secret-2".to_owned(),
            ),
        ];
        env.extend(
            extra
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
        );
        ToolEnv {
            env,
            platform: Platform::Darwin,
            exec_path: exec_path.to_owned(),
            sandbox,
        }
    }

    /// 감싸기 — `-f <프로파일>` 뒤에 실행 파일·인자가 그대로(셸을 거치지 않는다). 환경은 허용 목록 + PATH.
    #[test]
    fn profile_wraps_with_sandbox_exec() {
        let t = env(
            "/work/bin",
            ToolSandbox::Profile("/work/p.sb".to_owned()),
            &[],
        );
        let s = t
            .spec("/work/node_modules/.bin/tsc", &["-p", "a b"], "/work", 900)
            .unwrap();
        assert_eq!(s.file, "/usr/bin/sandbox-exec");
        assert_eq!(
            s.args,
            [
                "-p",
                "/work/p.sb",
                "/work/node_modules/.bin/tsc",
                "-p",
                "a b"
            ]
        );
        assert_eq!(
            (s.cwd.as_deref(), s.timeout_ms, s.max_buffer),
            (Some("/work"), 900, 1024 * 1024)
        );
        assert_eq!(s.env.get("PATH").map(String::as_str), Some("/work/bin"));
        assert_eq!(
            s.env.get("HOME").map(String::as_str),
            Some("/synthetic/home")
        );
        assert!(!s.env.contains_key("GITHUB_TOKEN"));
        let off = env("/work/bin", ToolSandbox::Off, &[])
            .spec("python3", &["-I"], "/work", 1)
            .unwrap();
        assert_eq!(
            (off.file.as_str(), off.args.as_slice()),
            ("python3", ["-I".to_owned()].as_slice())
        );
    }

    #[test]
    fn missing_profile_is_fail_closed() {
        let e = env("/work/bin", ToolSandbox::Missing, &[])
            .spec("python3", &[], "/work", 1)
            .err()
            .unwrap();
        assert!(
            e.starts_with("exec 샌드박스 프로파일을 준비하지 못해 실행을 거부했습니다"),
            "{e}"
        );
    }

    /// TS `extraPath || process.env.PATH || process.env.Path || ''`.
    #[test]
    fn path_falls_back_to_env_path_then_path_case() {
        let path_of = |t: ToolEnv| t.spec("x", &[], "/", 1).unwrap().env["PATH"].clone();
        assert_eq!(
            path_of(env("", ToolSandbox::Off, &[("PATH", "/a"), ("Path", "/b")])),
            "/a"
        );
        assert_eq!(
            path_of(env("", ToolSandbox::Off, &[("PATH", ""), ("Path", "/b")])),
            "/b"
        );
        assert_eq!(path_of(env("", ToolSandbox::Off, &[])), "/usr/bin:/bin"); // D-14 보완
        assert_eq!(
            path_of(env("/e", ToolSandbox::Off, &[("PATH", "/a")])),
            "/e"
        );
    }

    /// 설계 D-14 — 환경 PATH 폴백도 절대경로 항목만(TS `absPathEntries`, 상대 항목은 자식 cwd 기준으로 풀린다). Windows 는 그대로.
    #[test]
    fn path_fallback_keeps_only_absolute_entries() {
        let path_of = |t: ToolEnv| t.spec("x", &[], "/", 1).unwrap().env["PATH"].clone();
        assert_eq!(
            path_of(env("", ToolSandbox::Off, &[("PATH", ".:/a:bin::./x:/b")])),
            "/a:/b"
        );
        // 절대경로 항목이 하나도 없으면 빈 값(= 현재 폴더)이 아니라 기본값(설계 D-14 보완).
        for p in [".", "bin:./x::"] {
            assert_eq!(
                path_of(env("", ToolSandbox::Off, &[("PATH", p)])),
                "/usr/bin:/bin"
            );
        }
        let mut win = env("", ToolSandbox::Off, &[("PATH", r".;C:\w")]);
        win.platform = Platform::Win32;
        assert_eq!(path_of(win), r".;C:\w");
    }

    #[cfg(unix)]
    /// 실행 비트(D-69) — 모드에 실행 비트가 하나라도 있으면(심링크는 따라간다), 폴더도 통과. 빈 구간은 건너뛴다.
    #[test]
    fn find_on_path_checks_exec_bits() {
        let raw = std::env::temp_dir().join(format!("omk-tool-env-{}", std::process::id()));
        std::fs::create_dir_all(&raw).unwrap();
        let d = std::fs::canonicalize(&raw)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        for (sub, mode) in [("a", 0o644), ("b", 0o755), ("c", 0o010)] {
            std::fs::create_dir_all(format!("{d}/{sub}")).unwrap();
            let p = format!("{d}/{sub}/omk-go");
            std::fs::write(&p, "").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        std::fs::create_dir_all(format!("{d}/dir/omk-go")).unwrap();
        std::fs::create_dir_all(format!("{d}/dangling")).unwrap();
        std::os::unix::fs::symlink(format!("{d}/nope"), format!("{d}/dangling/omk-go")).unwrap();
        // 빈 PATH 는 기본 경로로 대신한다 — `go` 처럼 PC 에 있을 수 있는 이름은 쓰지 않는다.
        let find = |p: &str| env(p, ToolSandbox::Off, &[]).find_on_path("omk-go");
        assert_eq!(find(&format!("{d}/a")), None);
        assert_eq!(find(&format!("{d}/a:{d}/b")), Some(format!("{d}/b/omk-go")));
        assert_eq!(find(&format!("::{d}/c:")), Some(format!("{d}/c/omk-go")));
        assert_eq!(find(&format!("{d}/dir")), Some(format!("{d}/dir/omk-go")));
        assert_eq!(find(&format!("{d}/dangling")), None);
        assert_eq!(find(""), None);
        // 상대 항목은 보지 않는다(이 프로세스 cwd 를 그 폴더로 두지 않아도 같은 결과여야 한다).
        assert_eq!(find("b"), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Windows 는 `.exe` 를 찾고 상대 항목은 건너뛴다. `not_under` 안의 것과 폴더는 고르지 않는다(TS `findOnPath`).
    #[test]
    fn find_to_run_picks_files_outside_the_folder() {
        let tmp = std::env::temp_dir().join(format!("omk-find-to-run-{}", std::process::id()));
        std::fs::create_dir_all(tmp.join("w")).unwrap();
        std::fs::create_dir_all(tmp.join("d/git.exe")).unwrap();
        let root = crate::realpath::native(&tmp).unwrap();
        let at = |d: &str| crate::node_path::join(&[&root, d]);
        let exe = crate::node_path::join(&[&at("w"), "git.exe"]);
        std::fs::write(&exe, "").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!(".;{};{}", at("d"), at("w"));
        let find = |not_under| super::find_to_run("git", &path, Platform::Win32, not_under);
        assert_eq!((find(None), find(Some(root.as_str()))), (Some(exe), None));
        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
