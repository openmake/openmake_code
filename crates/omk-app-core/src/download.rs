//! 업데이트가 쓰는 GET — 응답 하나를 메모리로, 또는 파일로 받으며 sha256 을 센다. 연결 크레이트의 스트림·TLS(OS 신뢰 저장소)를 쓴다.
//! 인증 헤더를 싣지 않고(공개 라우트) 리디렉션을 따르지 않는다 — 서버 응답이 다른 호스트의 파일을 받게 하지 못한다. 공개 릴리스에서 받을
//! 때만 [`Follow`] 의 규칙대로 따른다.

use std::future::Future;
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use http_body_util::{BodyExt, Empty};
use hyper::body::{Bytes, Incoming};
use hyper_util::rt::TokioIo;
use omk_bridge_conn::transport::{open_stream, tls_config};
use url::{Position, Url};

/// 한 단계(접속·응답·본문 조각)가 이만큼 조용하면 실패다.
const IDLE: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// 주소가 http(s) 가 아니다.
    Address,
    /// 접속·TLS·전송 실패, 시간 초과.
    Network,
    /// 200 이 아니다.
    Status(u16),
    /// 상한을 넘었다.
    TooLarge,
    /// 파일에 쓰지 못했다.
    File,
    /// 따르지 않는 곳으로 돌려보냈거나 너무 여러 번 돌려보냈다.
    Moved,
}

/// 돌려보낸 곳을 따르는 규칙. 처음 주소도 `may` 를 지나야 한다.
#[derive(Debug, Clone, Copy)]
pub struct Follow {
    pub times: usize,
    pub may: fn(&Url) -> bool,
}

impl Follow {
    /// `from` 이 `to`(Location)로 돌려보냈다 — 갈 주소.
    fn next(self, from: &Url, to: Option<&str>) -> Result<Url, Error> {
        let to = to.and_then(|t| from.join(t).ok());
        to.filter(self.may).ok_or(Error::Moved)
    }
}

async fn idle<T, E>(f: impl Future<Output = Result<T, E>>) -> Result<T, Error> {
    match tokio::time::timeout(IDLE, f).await {
        Ok(Ok(v)) => Ok(v),
        _ => Err(Error::Network),
    }
}

/// 본문을 조각마다 `sink` 에 넘긴다.
async fn fetch(
    url: &str,
    max: u64,
    follow: Option<Follow>,
    mut sink: impl FnMut(&[u8]) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut u = Url::parse(url).map_err(|_| Error::Address)?;
    let Some(f) = follow else {
        // 돌려보내면 200 이 아닌 답이다.
        return get(&u, max, false, &mut sink).await.map(drop);
    };
    if !(f.may)(&u) {
        return Err(Error::Address);
    }
    for _ in 0..=f.times {
        match get(&u, max, true, &mut sink).await? {
            None => return Ok(()),
            Some(to) => u = f.next(&u, to.as_deref())?,
        }
    }
    Err(Error::Moved)
}

/// 한 번 묻는다. `follows` 이고 돌려보냈으면 그 자리(Location, 읽지 못하면 `Some(None)`)를 준다 — 그때 본문은 읽지 않는다.
async fn get(
    u: &Url,
    max: u64,
    follows: bool,
    sink: &mut impl FnMut(&[u8]) -> Result<(), Error>,
) -> Result<Option<Option<String>>, Error> {
    let tls = tls_config().map_err(|_| Error::Network)?;
    let tls = match u.scheme() {
        "http" => None,
        "https" => Some(&tls),
        _ => return Err(Error::Address),
    };
    let host = u.host().ok_or(Error::Address)?.to_owned();
    let port = u.port_or_known_default().ok_or(Error::Address)?;
    let stream = idle(open_stream(&host, port, tls)).await?;
    let (mut sender, conn) =
        idle(hyper::client::conn::http1::handshake(TokioIo::new(stream))).await?;
    let driver = tokio::spawn(conn);
    let result = async {
        let authority = u
            .port()
            .map_or_else(|| host.to_string(), |p| format!("{host}:{p}"));
        let mut req = hyper::Request::get(u.path()).header(hyper::header::HOST, authority);
        if follows {
            // 돌려보낸 주소에는 물음표 뒤의 값이 있다. GitHub 은 이름을 대지 않는 요청을 거절할 수 있다.
            req = req
                .uri(&u[Position::BeforePath..Position::AfterQuery])
                .header(hyper::header::USER_AGENT, "openmake-code");
        }
        let req = req
            .body(Empty::<Bytes>::new())
            .map_err(|_| Error::Address)?;
        let res = idle(sender.send_request(req)).await?;
        let status = res.status().as_u16();
        if follows && matches!(status, 301 | 302 | 303 | 307 | 308) {
            let to = res.headers().get(hyper::header::LOCATION);
            return Ok(Some(to.and_then(|v| v.to_str().ok()).map(str::to_owned)));
        }
        if status != 200 {
            return Err(Error::Status(status));
        }
        read_body(res.into_body(), max, sink).await.map(|()| None)
    }
    .await;
    driver.abort();
    result
}

async fn read_body(
    mut body: Incoming,
    max: u64,
    sink: &mut impl FnMut(&[u8]) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut total = 0u64;
    loop {
        let frame = match tokio::time::timeout(IDLE, body.frame()).await {
            Ok(None) => return Ok(()),
            Ok(Some(Ok(f))) => f,
            _ => return Err(Error::Network),
        };
        if let Some(d) = frame.data_ref() {
            total = total.saturating_add(d.len() as u64);
            if total > max {
                return Err(Error::TooLarge);
            }
            sink(d)?;
        }
    }
}

pub async fn to_memory(url: &str, max: u64, follow: Option<Follow>) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    fetch(url, max, follow, |d| {
        out.extend_from_slice(d);
        Ok(())
    })
    .await?;
    Ok(out)
}

/// 새 파일로 받고 sha256(소문자 16진)을 돌려준다. 이미 있는 자리에는 쓰지 않는다. 실패하면 쓰던 파일을 지운다.
pub async fn to_file(
    url: &str,
    path: &Path,
    max: u64,
    follow: Option<Follow>,
) -> Result<String, Error> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut file = opts.open(path).map_err(|_| Error::File)?;
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let got = fetch(url, max, follow, |d| {
        hash.update(d);
        file.write_all(d).map_err(|_| Error::File)
    })
    .await
    .and_then(|()| file.sync_all().map_err(|_| Error::File));
    drop(file);
    if let Err(e) = got {
        let _ = std::fs::remove_file(path);
        return Err(e);
    }
    Ok(hex(hash))
}

/// 파일의 sha256(소문자 16진).
pub fn sha256(file: &mut std::fs::File) -> std::io::Result<String> {
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match file.read(&mut buf)? {
            0 => return Ok(hex(hash)),
            n => hash.update(&buf[..n]),
        }
    }
}

fn hex(hash: ring::digest::Context) -> String {
    hash.finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
