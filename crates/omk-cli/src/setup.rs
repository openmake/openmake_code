//! 설정 마법사의 상태 기계 — 화면 없이 전이만 정한다. 키 값은 `Shown`·`Debug`·오류 글에 나오지 않는다.

#![allow(dead_code)] // P11a 가 잇고 뗀다

use std::collections::BTreeMap;
use std::time::Duration;

use omk_agent::ChatClient;
use omk_api::{ApiKey, OpenAiClient, RequestLimits};
use omk_bridge_host::visible;

use crate::providers::{
    ENV_NAME_HERE, KeySource, Provider, looks_like_key, valid_base_url, valid_env_name, valid_name,
};

pub(crate) const LOCAL_PORTS: [(u16, &str); 4] = [
    (11434, "Ollama"),
    (1234, "LM Studio"),
    (8080, "llama.cpp"),
    (8000, "vLLM"),
];

pub(crate) const NO_UPDATE_NOTICE: &str =
    "직접 연결에서는 새 판 알림이 없습니다 — 릴리스 페이지에서 확인하세요.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub(crate) label: &'static str,
    pub(crate) base_url: String,
    pub(crate) models: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    Kind,
    Scanning,
    Pick(Vec<Found>),
    Address,
    KeyHow,
    KeyEnv,
    KeyValue,
    /// "키를 <출처> 로 보냅니다" — 키가 있을 때만.
    Confirm,
    Testing,
    Model(Vec<String>),
    Name,
    /// 부르는 쪽이 저장한다.
    Done(Provider),
    /// `openmake-code login` 안내 뒤 끝.
    Login,
    Quit,
}

/// 지금 단계에 보일 것.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shown {
    pub(crate) title: String,
    /// 설명·안내.
    pub(crate) lines: Vec<String>,
    /// 고를 것(비면 글을 받는 단계).
    pub(crate) choices: Vec<String>,
    /// 기본으로 고른 것.
    pub(crate) picked: usize,
    /// 글을 받는 단계면.
    pub(crate) input: Option<Input>,
    /// 방금 틀린 까닭.
    pub(crate) error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Input {
    Plain,
    /// 화면이 글자를 가린다.
    Secret,
}

#[derive(Clone)]
struct Snapshot {
    step: Step,
    base_url: Option<String>,
    key: KeySource,
    model: Option<String>,
    error: Option<String>,
    replace: Option<String>,
    env_missing: bool,
}

/// `Debug`를 두지 않는다 — 키 값을 들고 있다.
pub(crate) struct Setup {
    unconfined: bool,
    taken: Vec<String>,
    step: Step,
    base_url: Option<String>,
    key: KeySource,
    model: Option<String>,
    error: Option<String>,
    replace: Option<String>,
    env_missing: bool,
    history: Vec<Snapshot>,
}

impl Setup {
    /// `unconfined`: 명령을 가두지 못하는 PC. `taken`: 이미 있는 제공자 이름들.
    pub(crate) fn new(unconfined: bool, taken: Vec<String>) -> Setup {
        Setup {
            unconfined,
            taken,
            step: Step::Kind,
            base_url: None,
            key: KeySource::None,
            model: None,
            error: None,
            replace: None,
            env_missing: false,
            history: Vec::new(),
        }
    }

    pub(crate) fn step(&self) -> &Step {
        &self.step
    }

    fn go(&mut self, step: Step) {
        self.history.push(Snapshot {
            step: self.step.clone(),
            base_url: self.base_url.clone(),
            key: self.key.clone(),
            model: self.model.clone(),
            error: self.error.clone(),
            replace: self.replace.clone(),
            env_missing: self.env_missing,
        });
        self.step = step;
        self.error = None;
    }

    pub(crate) fn back(&mut self) {
        if matches!(self.step, Step::Done(_) | Step::Login | Step::Quit) {
            return;
        }
        let Some(s) = self.history.pop() else {
            self.step = Step::Quit;
            return;
        };
        self.step = s.step;
        self.base_url = s.base_url;
        self.key = s.key;
        self.model = s.model;
        self.error = s.error;
        self.replace = s.replace;
        self.env_missing = s.env_missing;
    }

    pub(crate) fn choose(&mut self, index: usize) {
        match &self.step {
            Step::Kind => match index {
                0 => self.go(Step::Scanning),
                1 => self.go(Step::Address),
                2 => self.go(Step::Login),
                _ => {}
            },
            Step::Pick(found) => {
                let Some(f) = found.get(index).cloned() else {
                    return;
                };
                self.base_url = Some(f.base_url);
                self.key = KeySource::None;
                self.go(Step::Model(f.models));
            }
            Step::KeyHow => match index {
                0 => self.go(Step::KeyEnv),
                1 => self.go(Step::KeyValue),
                2 => {
                    self.key = KeySource::None;
                    self.go(Step::Testing);
                }
                _ => {}
            },
            Step::Confirm => match index {
                0 => self.go(Step::Testing),
                1 => self.go(Step::KeyHow),
                _ => {}
            },
            Step::Model(models) => {
                let Some(id) = models.get(index).cloned() else {
                    return;
                };
                self.model = Some(id);
                self.go(Step::Name);
            }
            _ => {}
        }
    }

    pub(crate) fn typed(&mut self, text: &str) {
        let text = text.trim();
        match self.step {
            Step::Address => {
                if valid_base_url(text) {
                    self.base_url = Some(text.to_owned());
                    self.go(Step::KeyHow);
                } else {
                    self.error = Some("쓸 수 없는 주소입니다".to_owned());
                }
            }
            Step::KeyEnv => {
                if looks_like_key(text) {
                    self.error = Some(ENV_NAME_HERE.to_owned());
                } else if valid_env_name(text) {
                    self.env_missing = std::env::var_os(text).is_none();
                    self.key = KeySource::Env(text.to_owned());
                    self.go(Step::Confirm);
                } else {
                    self.error = Some("환경 변수 이름이 올바르지 않습니다".to_owned());
                }
            }
            Step::KeyValue => {
                if text.is_empty() {
                    self.error = Some("키가 비었습니다".to_owned());
                } else if !text.bytes().all(|b| b.is_ascii_graphic()) {
                    self.error = Some("키에 쓸 수 없는 글자가 있습니다".to_owned());
                } else {
                    self.key = KeySource::Value(text.to_owned());
                    self.go(Step::Confirm);
                }
            }
            Step::Model(_) => {
                if text.is_empty() {
                    self.error = Some("모델 이름을 적으세요".to_owned());
                } else {
                    self.model = Some(text.to_owned());
                    self.go(Step::Name);
                }
            }
            Step::Name => {
                if !valid_name(text) || text == "openmake" {
                    self.error = Some(
                        "이름은 소문자·숫자·-·_ 32자 이하여야 합니다(openmake 는 쓸 수 없습니다)"
                            .to_owned(),
                    );
                    self.replace = None;
                } else if self.taken.iter().any(|n| n == text)
                    && self.replace.as_deref() != Some(text)
                {
                    self.replace = Some(text.to_owned());
                    self.error = None;
                } else {
                    let provider = Provider {
                        name: text.to_owned(),
                        base_url: self.base_url.clone().unwrap_or_default(),
                        key: self.key.clone(),
                        model: self.model.clone(),
                        context_tokens: None,
                        models: BTreeMap::new(),
                        usage_in_stream: true,
                    };
                    self.go(Step::Done(provider));
                }
            }
            _ => {}
        }
    }

    pub(crate) fn scanned(&mut self, found: Vec<Found>) {
        if self.step != Step::Scanning {
            return;
        }
        if found.is_empty() {
            self.go(Step::Address);
            self.error = Some("이 PC 에서 모델 서버를 찾지 못했습니다".to_owned());
        } else {
            self.go(Step::Pick(found));
        }
    }

    pub(crate) fn tested(&mut self, r: Result<Vec<String>, String>) {
        if self.step != Step::Testing {
            return;
        }
        match r {
            Ok(ids) => self.go(Step::Model(ids)),
            Err(why) => {
                self.go(Step::Address);
                self.error = Some(why);
            }
        }
    }

    /// Testing 단계에서 화면이 test()에 넘길 것 — (주소, 키).
    pub(crate) fn to_test(
        &self,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<(String, Option<String>), String> {
        let base_url = self
            .base_url
            .clone()
            .ok_or_else(|| "주소가 없습니다".to_owned())?;
        let key = match &self.key {
            KeySource::None => None,
            KeySource::Value(v) => Some(v.clone()),
            KeySource::Env(name) => Some(
                env(name)
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| format!("환경 변수 {name} 이 없습니다"))?,
            ),
        };
        Ok((base_url, key))
    }

    pub(crate) fn shown(&self) -> Shown {
        let mut shown = Shown {
            title: "모델 서버 설정".to_owned(),
            lines: Vec::new(),
            choices: Vec::new(),
            picked: 0,
            input: None,
            error: self.error.clone(),
        };
        match &self.step {
            Step::Kind => {
                shown.choices = vec![
                    "이 PC 에서 찾기".to_owned(),
                    "주소 넣기".to_owned(),
                    "OpenMake 로그인".to_owned(),
                ];
            }
            Step::Scanning => {
                shown.lines = vec!["이 PC 에서 모델 서버를 찾는 중입니다".to_owned()];
            }
            Step::Pick(found) => {
                shown.title = "찾은 모델 서버".to_owned();
                shown.choices = found
                    .iter()
                    .map(|f| {
                        format!(
                            "{} — {} (모델 {}개)",
                            f.label,
                            visible::line(&f.base_url),
                            f.models.len()
                        )
                    })
                    .collect();
            }
            Step::Address => {
                shown.title = "서버 주소".to_owned();
                shown.lines =
                    vec!["OpenAI 호환 주소입니다. 예: https://api.example.com/v1".to_owned()];
                shown.input = Some(Input::Plain);
            }
            Step::KeyHow => {
                shown.title = "API 키".to_owned();
                if self.unconfined {
                    shown.lines = vec![
                        "이 PC 에서는 허용한 명령이 키 파일을 읽을 수 있습니다 — 환경 변수를 권합니다"
                            .to_owned(),
                    ];
                }
                shown.choices = vec![
                    "환경 변수에서 읽기".to_owned(),
                    "키 값 직접 넣기".to_owned(),
                    "키 없음".to_owned(),
                ];
                shown.picked = 0;
            }
            Step::KeyEnv => {
                shown.title = "환경 변수 이름".to_owned();
                shown.input = Some(Input::Plain);
            }
            Step::KeyValue => {
                shown.title = "API 키 값".to_owned();
                shown.input = Some(Input::Secret);
            }
            Step::Confirm => {
                shown.title = "키를 보낼까요".to_owned();
                let origin = self.base_url.as_deref().map(origin_of).unwrap_or_default();
                let how = match &self.key {
                    KeySource::Env(name) => format!("환경 변수 {name}"),
                    _ => "방금 넣은 값".to_owned(),
                };
                shown.lines = vec![format!(
                    "키를 {} 로 보냅니다({how}).",
                    visible::line(&origin)
                )];
                if self.env_missing {
                    shown.lines.push("지금은 이 변수가 없습니다".to_owned());
                }
                shown.choices = vec!["보낸다".to_owned(), "그만".to_owned()];
            }
            Step::Testing => {
                shown.lines = vec!["서버에 붙어 모델 목록을 읽는 중입니다".to_owned()];
            }
            Step::Model(models) => {
                shown.title = "모델".to_owned();
                if models.is_empty() {
                    shown.lines = vec!["모델 이름을 적으세요".to_owned()];
                    shown.input = Some(Input::Plain);
                } else {
                    shown.choices = models.iter().map(|id| visible::line(id)).collect();
                }
            }
            Step::Name => {
                shown.title = "제공자 이름".to_owned();
                if let Some(name) = &self.replace {
                    shown.lines = vec![
                        format!("{name} 을 바꿉니다"),
                        "바꾸려면 같은 이름을 한 번 더 적으세요".to_owned(),
                    ];
                }
                shown.input = Some(Input::Plain);
            }
            Step::Done(_) => {
                shown.title = "설정 완료".to_owned();
                shown.lines = vec![NO_UPDATE_NOTICE.to_owned()];
            }
            Step::Login => {
                shown.lines = vec!["openmake-code login 으로 로그인하세요".to_owned()];
            }
            Step::Quit => {}
        }
        shown
    }
}

/// 키가 실제로 갈 곳 — 요청을 만드는 쪽의 해석을 그대로 쓴다. 적은 글을 손으로 가르면 다르게 읽힐 수 있다.
fn origin_of(base_url: &str) -> String {
    OpenAiClient::direct(base_url, None, limits(Duration::from_secs(1)), true)
        .map_or_else(|_| base_url.to_owned(), |c| c.origin())
}

fn limits(timeout: Duration) -> RequestLimits {
    RequestLimits {
        timeout,
        body_max_bytes: 1 << 20,
    }
}

/// 루프백의 LOCAL_PORTS에 `GET /v1/models`, 하나에 1초. **키를 싣지 않는다.**
pub(crate) async fn scan() -> Vec<Found> {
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
pub(crate) async fn test(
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

#[cfg(test)]
#[path = "setup_tests.rs"]
mod tests;
