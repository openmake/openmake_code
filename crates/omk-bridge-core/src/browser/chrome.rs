//! 전용 프로필 Chrome 탐지·기동(TS `chrome.ts`, PR-1.6 D-74) — 디버깅 연결은 이 프로세스만 쥔 파이프(`--remote-debugging-pipe`, fd 3·4)다.
//! 포트는 열지 않는다(`cdp.rs` 머리말). 파이프는 띄운 프로세스의 것이라 이미 떠 있는 Chrome 에 다시 붙을 수 없다. 대신 호스트가 갑자기
//! 죽어도 파이프가 닫혀 Chrome 이 스스로 끝난다. 후보 경로·실행 인자는 TS 와 같은 글자·같은 순서다(fixture `browser-constants/chrome`).
//! 다른 플래그를 더하지 않는다(`--no-sandbox`·`--disable-gpu` 등 — 사용자가 보는 Chrome 이다).

use std::path::Path;

use super::constants::BROWSER_PROFILE_DIRECTORY;
use super::host::{BrowserEnv, Launched};
use crate::node_path;

pub const CHROME_NOT_FOUND_ERROR: &str = "Chrome 을 찾지 못했습니다 — Google Chrome 을 설치하거나 OMK_BRIDGE_CHROME 에 실행 파일 경로를 지정하세요";
pub const CHROME_EXITED_ERROR: &str =
    "Chrome 이 시작 직후 종료됐습니다 — 같은 전용 프로필을 쓰는 Chrome 이 이미 떠 있을 수 있습니다";
pub const CHROME_NO_ANSWER_ERROR: &str = "Chrome 이 응답하지 않습니다(시간 초과)";
/// Unix 밖 — 자식에 파이프를 fd 3·4 로 넘기는 길이 안전한 코드에 없다. 인증 없는 포트를 여는 대신 쓰지 않는다.
pub const CHROME_NO_PIPE_ERROR: &str = "이 운영체제에서는 전용 브라우저를 쓸 수 없습니다 — Chrome 과 안전하게 잇는 방법이 아직 없습니다";

/// win32 후보 — 뿌리마다 Chrome → Edge.
const WIN32_FILES: [[&str; 4]; 2] = [
    ["Google", "Chrome", "Application", "chrome.exe"],
    ["Microsoft", "Edge", "Application", "msedge.exe"],
];

/// 플랫폼별 Chromium 계열 실행 파일 후보 — 앞의 것부터 찾는다.
pub fn candidates(env: &BrowserEnv) -> Vec<String> {
    match env.platform.as_str() {
        "darwin" => vec![
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".to_owned(),
            node_path::posix::join(&[
                &env.home,
                "Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            ]),
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge".to_owned(),
            "/Applications/Chromium.app/Contents/MacOS/Chromium".to_owned(),
        ],
        // win32 `path.join` 은 `\` 로 잇는다 — 실기 검증은 PR-5.x(여기서는 후보 표만).
        "win32" => env
            .program_dirs
            .iter()
            .flat_map(|r| {
                let root = r.trim_end_matches(['\\', '/']);
                WIN32_FILES
                    .iter()
                    .map(move |f| format!("{root}\\{}", f.join("\\")))
            })
            .collect(),
        _ => [
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
        ]
        .map(str::to_owned)
        .to_vec(),
    }
}

/// 쓸 수 있는 브라우저 실행 파일 — `OMK_BRIDGE_CHROME` 이 우선(없으면 후보로 넘어가지 않고 없음).
pub fn find_chrome(env: &BrowserEnv) -> Option<String> {
    if let Some(o) = env.chrome_override.as_deref().filter(|o| !o.is_empty()) {
        return Path::new(o).exists().then(|| o.to_owned());
    }
    candidates(env).into_iter().find(|p| Path::new(p).exists())
}

/// 이 기기에서 전용 브라우저를 쓸 수 있는가 — 실행 파일이 있고, 포트 없이 이을 수 있는 OS 일 때만.
pub fn can_launch(env: &BrowserEnv) -> bool {
    cfg!(unix) && find_chrome(env).is_some()
}

/// 실행 인자 — 이 순서, 이 글자. 화면 없음일 때만 `--headless=new`.
pub fn launch_args(profile_dir: &str, headless: bool) -> Vec<String> {
    let mut args = vec![
        "--remote-debugging-pipe".to_owned(),
        format!("--user-data-dir={profile_dir}"),
        // 기동 전에 Preferences 를 고친 프로필로 띄운다 — 없으면 Local State 의 마지막 사용 프로필로 뜬다(설계 B-9).
        format!("--profile-directory={BROWSER_PROFILE_DIRECTORY}"),
        "--no-first-run".to_owned(),
        "--no-default-browser-check".to_owned(),
    ];
    if headless {
        args.push("--headless=new".to_owned());
    }
    args.push("about:blank".to_owned());
    args
}

/// 자식의 표준 입출력(우리가 쥔 파이프)을 fd 3·4 로 옮기고 표준 입출력은 `/dev/null` 로 바꾼 뒤 그 자리에서 Chrome 이 된다(pid 가 같다).
/// std·tokio 에는 다른 fd 를 넘기는 안전한 API 가 없다. 경로와 인자는 글자로 끼우지 않고 위치 인자로 넘긴다.
#[cfg(unix)]
const PIPE_EXEC: &str = r#"exec "$@" 3<&0 4>&1 </dev/null >/dev/null"#;

/// 전용 프로필로 Chrome 을 띄우고 파이프로 첫 답이 올 때까지 기다린다. 준비되지 않으면 띄운 것을 끄고 실패한다.
/// 자식은 `kill_on_drop` — 이 future 를 버리거나 정리하지 못하고 놓치면 끈다.
#[cfg(unix)]
pub async fn launch_chrome(profile_dir: &str, env: &BrowserEnv) -> Result<Launched, String> {
    use std::process::Stdio;

    use futures_util::future::{Either, select};

    use super::cdp::CdpClient;
    use super::constants::BROWSER_LAUNCH_TIMEOUT_MS;
    use crate::node_error;

    let bin = find_chrome(env).ok_or(CHROME_NOT_FOUND_ERROR)?;
    std::fs::create_dir_all(profile_dir)
        .map_err(|e| node_error::format(&e, "mkdir", Some(profile_dir)))?;
    let mut child = crate::proc::spawn(
        tokio::process::Command::new("/bin/sh")
            .args(["-c", PIPE_EXEC, "sh", &bin])
            .args(launch_args(profile_dir, env.headless))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true),
    )
    // TS 는 spawn 오류를 'error' 이벤트로 받아 "시작 직후 종료" 로 끝낸다
    .map_err(|_| CHROME_EXITED_ERROR)?;
    let (Some(to_chrome), Some(from_chrome)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(CHROME_EXITED_ERROR.to_owned());
    };
    let (cdp, events) = CdpClient::new(Box::new(tokio::io::join(from_chrome, to_chrome)));
    let ready = {
        let answered = cdp.send_with_timeout(
            "Browser.getVersion",
            serde_json::json!({}),
            None,
            BROWSER_LAUNCH_TIMEOUT_MS,
        );
        match select(std::pin::pin!(answered), std::pin::pin!(child.wait())).await {
            Either::Left((Ok(_), _)) => Ok(()),
            Either::Left((Err(_), _)) if cdp.is_open() => Err(CHROME_NO_ANSWER_ERROR),
            Either::Left((Err(_), _)) | Either::Right(_) => Err(CHROME_EXITED_ERROR),
        }
    };
    if let Err(e) = ready {
        cdp.close();
        let _ = child.start_kill();
        return Err(e.to_owned());
    }
    Ok(Launched {
        cdp,
        events,
        child: Some(child),
    })
}

#[cfg(not(unix))]
pub async fn launch_chrome(_profile_dir: &str, env: &BrowserEnv) -> Result<Launched, String> {
    find_chrome(env).ok_or(CHROME_NOT_FOUND_ERROR)?;
    Err(CHROME_NO_PIPE_ERROR.to_owned())
}
