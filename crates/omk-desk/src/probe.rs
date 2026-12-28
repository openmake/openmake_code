//! 이 PC 의 모델 서버를 찾고, 적은 주소에 붙어 본다.

use std::time::Duration;

use omk_agent::ChatClient;
use omk_api::{ApiKey, OpenAiClient, RequestLimits};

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
    let mut tasks = Vec::new();
    for (port, label) in LOCAL_PORTS {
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

/// 적은 주소·키로 `/models` — 모델 id 들 또는 사용자에게 보일 까닭(값은 없다).
pub async fn test(
    base_url: &str,
    key: Option<&str>,
    plain_remote: bool,
) -> Result<Vec<String>, String> {
    let key = match key {
        None => None,
        Some(k) => Some(ApiKey::new(k).map_err(|_| "키에 쓸 수 없는 글자가 있습니다".to_owned())?),
    };
    let http = OpenAiClient::direct(base_url, key, limits(Duration::from_secs(10)), plain_remote)
        .map_err(|e| e.to_string())?;
    match ChatClient::new(http).models().await {
        Ok(models) => Ok(models.into_iter().map(|m| m.id).collect()),
        Err(e) => match e.status() {
            Some(404) => Ok(Vec::new()),
            Some(401 | 403) => Err("키가 받아들여지지 않았습니다".to_owned()),
            _ => Err(e.to_string()),
        },
    }
}

/// 키가 실제로 갈 곳 — 요청을 만드는 쪽의 해석을 그대로 쓴다. 적은 글을 손으로 가르면 다르게 읽힐 수 있다.
pub fn origin_of(base_url: &str) -> String {
    OpenAiClient::direct(base_url, None, limits(Duration::from_secs(1)), true)
        .map_or_else(|_| base_url.to_owned(), |c| c.origin())
}
