//! 열어도 되는 것인지 — 이 PC의 주소만 OS의 여는 명령에 넘긴다. 셸을 거치지 않는다.

use std::process::{Command, Stdio};

use omk_bridge_core::platform::Platform;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    Url(String),
    /// 절대 경로.
    File(String),
}

const URL_MAX: usize = 2048;

/// 거절할 때 — 무엇을 열 수 있는지까지 말한다.
pub(crate) const NOT_HERE: &str = "이 PC 의 주소(http://localhost:포트)와 이 폴더의 파일만 엽니다";

/// http·https, 호스트가 localhost·127.x.x.x·[::1], 사용자 정보 없음, 제어 문자·공백 없음.
/// `localhost.`(끝의 점)와 `LOCALHOST`는 같은 호스트라 받는다.
pub(crate) fn url(text: &str) -> Result<Target, String> {
    let refuse = || NOT_HERE.to_owned();
    if text.chars().count() > URL_MAX
        || text
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
        || text.to_ascii_lowercase().contains("%00")
    {
        return Err(refuse());
    }
    let lower = text.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
        .ok_or_else(refuse)?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') || authority.contains('%') {
        return Err(refuse());
    }
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let Some((host, after)) = rest.split_once(']') else {
            return Err(refuse());
        };
        let port = match after {
            "" => None,
            _ => Some(after.strip_prefix(':').ok_or_else(refuse)?),
        };
        (host, port)
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    if let Some(port) = port
        && (port.is_empty()
            || !port.bytes().all(|b| b.is_ascii_digit())
            || port.parse::<u32>().map_or(true, |p| p == 0 || p > 65535))
    {
        return Err(refuse());
    }
    let host_ok =
        host == "localhost" || host == "localhost." || host == "::1" || is_loopback_v4(host);
    if !host_ok {
        return Err(refuse());
    }
    Ok(Target::Url(text.to_owned()))
}

fn is_loopback_v4(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts[0] == "127"
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.bytes().all(|b| b.is_ascii_digit())
                && (p.len() == 1 || !p.starts_with('0'))
                && p.parse::<u32>().is_ok_and(|n| n <= 255)
        })
}

/// OS의 여는 명령 — (실행 파일, 인자). **셸을 거치지 않는다.**
pub(crate) fn command(t: &Target, platform: Platform) -> (String, Vec<String>) {
    let arg = match t {
        Target::Url(u) => u.clone(),
        Target::File(p) => p.clone(),
    };
    match platform {
        Platform::Darwin => ("/usr/bin/open".to_owned(), vec![arg]),
        Platform::Linux => ("xdg-open".to_owned(), vec![arg]),
        // `cmd /c start`는 셸이 `&`를 해석하므로 쓰지 않는다.
        Platform::Win32 => (
            "rundll32.exe".to_owned(),
            vec!["url.dll,FileProtocolHandler".to_owned(), arg],
        ),
    }
}

/// 띄우고 기다리지 않는다. 표준 입출력은 닫는다.
/// 좀비로 남지 않게, 기다리는 일은 따로 띄운 스레드가 맡는다.
pub(crate) fn open(t: &Target) -> Result<(), String> {
    let platform = if cfg!(target_os = "macos") {
        Platform::Darwin
    } else if cfg!(target_os = "windows") {
        Platform::Win32
    } else {
        Platform::Linux
    };
    let (file, args) = command(t, platform);
    let mut child = Command::new(&file)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "여는 명령을 띄우지 못했습니다".to_owned())?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn only_loopback_urls_are_opened() {
        for ok in [
            "http://localhost:3000/path?q=1#x",
            "https://127.0.0.1/",
            "http://127.1.2.3:8080",
            "http://[::1]:5173/",
            "http://localhost./",
            "http://LOCALHOST/",
        ] {
            assert!(url(ok).is_ok(), "{ok}");
        }
        for bad in [
            "http://example.com/",
            "http://localhost.example.com/",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,x",
            "http://user@localhost/",
            "http://localhost/%00",
            "http://localhost/a b",
            "http:\\\\localhost\\",
            "http:/localhost",
            "http://%6cocalhost/",
            "http://0.0.0.0/",
            "http://127.0.0.256/",
            "http://127.0.0/",
            "http://localhost:0/",
            "http://localhost:99999/",
        ] {
            assert!(url(bad).is_err(), "{bad}");
        }
        let long = format!("http://localhost/{}", "a".repeat(URL_MAX));
        assert!(url(&long).is_err());
    }

    #[test]
    fn the_command_of_each_os() {
        let t = Target::Url("http://localhost:3000/".to_owned());
        assert_eq!(
            command(&t, Platform::Darwin),
            (
                "/usr/bin/open".to_owned(),
                vec!["http://localhost:3000/".to_owned()]
            )
        );
        assert_eq!(command(&t, Platform::Linux).0, "xdg-open");
        assert_eq!(
            command(&t, Platform::Win32),
            (
                "rundll32.exe".to_owned(),
                vec![
                    "url.dll,FileProtocolHandler".to_owned(),
                    "http://localhost:3000/".to_owned()
                ]
            )
        );
    }
}
