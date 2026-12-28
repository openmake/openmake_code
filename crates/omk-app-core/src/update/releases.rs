//! 공개 릴리스에서 새 판을 받는 길 — OpenMake 서버를 쓰지 않는 앱만 쓴다(어디에 물을지는 `controller` 가 정한다).
//!
//! 릴리스의 `SIGNATURES.json` 에서 이 OS 의 앱 파일 하나를 고르고, 서버에서 받을 때와 같은 서명·크기·sha256 확인을 지난다. 여기서는 서명이
//! 없으면 언제나 거절한다. GitHub 은 파일을 다른 주소로 돌려보내므로 https 로만 세 번까지 따른다.

use std::path::Path;

use serde_json::Value;
use url::Url;

use super::{Choice, MANIFEST_MAX, Os, UpdateBlock, block, judge, keep, unsigned};
use crate::download::{self, Error, Follow};
use crate::identity::{REPOSITORY, UPDATE_PUBLIC_KEYS};
use crate::key;
use crate::l10n::Text;
use crate::staging::Staged;

const REDIRECTS: usize = 3;

/// 릴리스가 있는 곳. 제품은 [`Releases::public`] 뿐이다.
#[derive(Debug, Clone)]
pub struct Releases {
    base: String,
    follow: Follow,
}

impl Releases {
    pub fn public() -> Releases {
        Releases {
            base: REPOSITORY.to_owned(),
            follow: Follow {
                times: REDIRECTS,
                may: is_https,
            },
        }
    }

    /// 시험의 가짜 릴리스 — 이 PC 의 http 도 받는다. 배포본에는 이 길이 없다.
    #[cfg(any(test, feature = "smoke"))]
    pub fn at(base: &str) -> Releases {
        Releases {
            base: base.to_owned(),
            follow: Follow {
                times: REDIRECTS,
                may: |u| super::is_secure_origin(u.as_str()),
            },
        }
    }

    /// 새 판이 있는지 묻는다.
    pub async fn check(&self, current: &str, os: Os) -> Result<Choice, Text> {
        self.check_with(current, os, UPDATE_PUBLIC_KEYS).await
    }

    async fn check_with(&self, current: &str, os: Os, keys: &[&str]) -> Result<Choice, Text> {
        let url = format!("{}/releases/latest/download/SIGNATURES.json", self.base);
        let unread = || Text::key(key!("tasks.err.decode"));
        let body = match download::to_memory(&url, MANIFEST_MAX, Some(self.follow)).await {
            Ok(b) => b,
            // 릴리스가 없거나 서명 파일이 없는 릴리스다.
            Err(Error::Status(404)) => return Ok(Choice::None),
            Err(Error::TooLarge) => return Err(unread()),
            Err(e) => return Err(why(e)),
        };
        let v: Value = serde_json::from_slice(&body).map_err(|_| unread())?;
        Ok(match pick(&v, os).map_err(|()| unread())? {
            None => Choice::None,
            Some(b) => judge(b, current, |b| signed(b, keys)),
        })
    }

    /// 서명된 판의 자리에서 받는다 — 묻고 받는 사이에 최신 릴리스가 바뀌어도 권한 그 파일이다.
    #[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
    pub(crate) async fn fetch(
        &self,
        b: &UpdateBlock,
        root: &Path,
        keys: &[&str],
    ) -> Result<Staged, Text> {
        if !signed(b, keys) {
            return Err(unsigned());
        }
        let url = format!("{}/releases/download/v{}/{}", self.base, b.version, b.file);
        keep(&url, Some(self.follow), b, root, b.size, why).await
    }
}

fn is_https(u: &Url) -> bool {
    u.scheme() == "https"
}

/// 여기서는 키가 하나도 없는 빌드도 서명 없이 받지 않는다.
fn signed(b: &UpdateBlock, keys: &[&str]) -> bool {
    !keys.is_empty() && crate::signature::accepts(b, keys)
}

/// `SIGNATURES.json`(파일 이름 → 판·OS·sha256·크기·서명)에서 이 OS 의 앱. CLI 와 고지 파일도 같은 키로 서명되어 있어 이름으로 가른다.
/// 앱의 이름을 가진 것이 둘이거나 그 값을 읽을 수 없으면 고르지 않는다.
fn pick(v: &Value, os: Os) -> Result<Option<UpdateBlock>, ()> {
    let mut found = v
        .as_object()
        .ok_or(())?
        .iter()
        .filter(|(file, _)| os.names(file));
    let Some((file, entry)) = found.next() else {
        return Ok(None);
    };
    if found.next().is_some() || entry.get("os").and_then(Value::as_str) != Some(os.block()) {
        return Err(());
    }
    block(entry, file, os).map(Some).ok_or(())
}

fn why(e: Error) -> Text {
    match e {
        Error::Network => Text::key(key!("update.github.network")),
        Error::Moved => Text::key(key!("update.github.moved")),
        e => super::why(e),
    }
}

#[cfg(test)]
mod tests;
