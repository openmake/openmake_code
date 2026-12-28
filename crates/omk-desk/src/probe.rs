//! 이 PC 의 모델 서버를 찾고, 적은 주소에 붙어 본다.

use std::fmt;
use std::time::Duration;

use omk_agent::{ChatClient, Model};
use omk_api::{ApiError, ApiKey, OpenAiClient, RequestLimits};

pub const LOCAL_PORTS: [(u16, &str); 4] = [
    (11434, "Ollama"),
    (1234, "LM Studio"),
    (8080, "llama.cpp"),
    (8000, "vLLM"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub label: &'static str,
    pub base_url: String,
    pub models: Vec<String>,
}

fn limits(timeout: Duration) -> RequestLimits {
    RequestLimits {
        timeout,
        body_max_bytes: 1 << 20,
    }
}

/// 루프백의 LOCAL_PORTS에 `GET /v1/models`, 하나에 1초. **키를 싣지 않는다.**
pub async fn scan() -> Vec<Found> {
    scan_at(&LOCAL_PORTS).await
}

/// [`scan`] 과 같고 볼 포트를 받는다.
pub async fn scan_at(ports: &[(u16, &'static str)]) -> Vec<Found> {
    let mut tasks = Vec::new();
    for &(port, label) in ports {
        tasks.push(tokio::spawn(async move {
            let base_url = format!("http://127.0.0.1:{port}/v1");
            let http = OpenAiClient::direct(&base_url, None, limits(Duration::from_secs(1)), false)
                .ok()?;
            let models = ChatClient::new(http).models().await.ok()?;
            Some(Found {
                label,
                base_url,
                models: models.into_iter().map(|m| m.id).collect(),
            })
        }));
    }
    let mut found = Vec::new();
    for task in tasks {
        if let Ok(Some(f)) = task.await {
            found.push(f);
        }
    }
    found
}

/// 붙어 보지 못한 까닭. `Display` 는 사용자에게 보일 글이다(값은 없다).
#[derive(Debug)]
pub enum TestError {
    /// 키에 쓸 수 없는 글자가 있어 보내지 않았다.
    KeyChars,
    Api(ApiError),
}

impl TestError {
    pub fn key_refused(&self) -> bool {
        matches!(self, TestError::Api(e) if matches!(e.status(), Some(401 | 403)))
    }
}

impl fmt::Display for TestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TestError::KeyChars => f.write_str("키에 쓸 수 없는 글자가 있습니다"),
            _ if self.key_refused() => f.write_str("키가 받아들여지지 않았습니다"),
            TestError::Api(e) => e.fmt(f),
        }
    }
}

/// 붙어 본 결과.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    /// 모델 id 들. 목록이 없는 서버(404)면 비어 있다.
    pub models: Vec<String>,
    /// 어느 모델을 골라도 맞는 컨텍스트 크기. 모델마다 다르거나 알아내지 못했으면 없다.
    pub context_tokens: Option<usize>,
}

fn client(base_url: &str, key: Option<&str>, plain_remote: bool) -> Result<ChatClient, TestError> {
    let key = key
        .map(ApiKey::new)
        .transpose()
        .map_err(|_| TestError::KeyChars)?;
    OpenAiClient::direct(base_url, key, limits(Duration::from_secs(10)), plain_remote)
        .map(ChatClient::new)
        .map_err(TestError::Api)
}

async fn models(client: &ChatClient) -> Result<Vec<Model>, TestError> {
    match client.models().await {
        Ok(models) => Ok(models),
        Err(e) if e.status() == Some(404) => Ok(Vec::new()),
        Err(e) => Err(TestError::Api(e)),
    }
}

/// 적은 주소·키로 `/models` 를 부르고 컨텍스트 크기를 알아본다. 크기를 따로 묻는 것은 이 PC 의 서버에만이다.
pub async fn look(
    base_url: &str,
    key: Option<&str>,
    plain_remote: bool,
) -> Result<Look, TestError> {
    let client = client(base_url, key, plain_remote)?;
    let models = models(&client).await?;
    let context_tokens = match models.as_slice() {
        [] => None,
        [m] if m.context_tokens.is_none() => client.local_context(&m.id).await,
        [m, rest @ ..] => m
            .context_tokens
            .filter(|n| rest.iter().all(|r| r.context_tokens == Some(*n))),
    };
    Ok(Look {
        models: models.into_iter().map(|m| m.id).collect(),
        context_tokens,
    })
}

/// 적은 주소·키로 `/models` — 모델 id 들. 까닭을 글로 준다.
pub async fn test(
    base_url: &str,
    key: Option<&str>,
    plain_remote: bool,
) -> Result<Vec<String>, String> {
    let all = async { models(&client(base_url, key, plain_remote)?).await };
    match all.await {
        Ok(all) => Ok(all.into_iter().map(|m| m.id).collect()),
        Err(e) => Err(e.to_string()),
    }
}

/// 키가 실제로 갈 곳 — 요청을 만드는 쪽의 해석을 그대로 쓴다. 적은 글을 손으로 가르면 다르게 읽힐 수 있다.
pub fn origin_of(base_url: &str) -> String {
    OpenAiClient::direct(base_url, None, limits(Duration::from_secs(1)), true)
        .map_or_else(|_| base_url.to_owned(), |c| c.origin())
}
