//! 설정 마법사의 상태 기계 — 화면 없이 전이만 정한다. 키 값은 `Shown`·`Debug`·오류 글에 나오지 않는다.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use omk_agent::ChatClient;
use omk_api::{ApiKey, OpenAiClient, RequestLimits};
use omk_bridge_core::platform::Platform;
use omk_bridge_core::sandbox::sandbox_enabled;
use omk_bridge_core::server_sandbox::ServerSandbox;
use omk_bridge_host::host::{env_snapshot, platform};
use omk_bridge_host::visible;

use crate::context::{Context, Stop};
use crate::out;
use crate::providers::{
    self, ENV_NAME_HERE, Kept, KeySource, Provider, looks_like_key, valid_base_url, valid_env_name,
    valid_name,
};
use crate::sessions::unix_now;
use crate::tty::{self, Terminal, Tty};

pub(crate) const LOCAL_PORTS: [(u16, &str); 4] = [
    (11434, "Ollama"),
    (1234, "LM Studio"),
    (8080, "llama.cpp"),
    (8000, "vLLM"),
];

/// 샌드박스를 알아보는 파일 읽기의 한도.
const FS_TIMEOUT_MS: u64 = 10_000;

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
        // 저절로 넘어가는 단계로는 되돌아가지 않는다 — 돌아가면 그 일(키를 보내는 시험)을 다시 하고 같은 자리로 온다.
        if !matches!(self.step, Step::Scanning | Step::Testing) {
            self.history.push(Snapshot {
                step: self.step.clone(),
                base_url: self.base_url.clone(),
                key: self.key.clone(),
                model: self.model.clone(),
                error: self.error.clone(),
                replace: self.replace.clone(),
                env_missing: self.env_missing,
            });
        }
        self.step = step;
        self.error = None;
    }

    pub(crate) fn back(&mut self) {
        if matches!(self.step, Step::Done(_) | Step::Login | Step::Quit) {
            return;
        }
        self.undo();
    }

    fn undo(&mut self) {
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

    /// 저장하려니 다른 창이 그 이름을 먼저 저장했다 — 이름 단계로 돌아가 바꿀지 묻는다.
    fn taken_meanwhile(&mut self, name: String) {
        self.undo();
        self.error = Some("그 사이에 같은 이름이 저장되었습니다".to_owned());
        self.taken.push(name.clone());
        self.replace = Some(name);
    }

    /// 답하면 돌이키기 어려운 물음 — 키를 보낼지(빈 글), 있는 제공자를 바꿀지(그 이름). 화면은 이 물음이 보인 뒤에 온 답만 받는다.
    pub(crate) fn asking(&self) -> Option<&str> {
        match self.step {
            Step::Confirm => Some(""),
            Step::Name => self.replace.as_deref(),
            _ => None,
        }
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
                        "저장된 주소·키·모델과 손으로 적은 context_tokens·models·usage_in_stream 이 사라집니다"
                            .to_owned(),
                        "바꾸려면 같은 이름을 한 번 더 적으세요".to_owned(),
                    ];
                } else {
                    shown.lines =
                        vec!["이 연결을 부를 이름을 소문자로 적으세요 (예: local)".to_owned()];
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

/// 저장된 것을 읽고 마법사를 연다. 읽지 못하는 파일은 옮기지 않고, 저장할 때 옮긴다고 알린다 —
/// 그만두면 아무 파일도 바뀌지 않는다.
pub(crate) async fn begin(ctx: &Context) -> Result<Setup, Stop> {
    let taken = match providers::load(&ctx.dir) {
        Ok(Some(p)) => p.all.iter().map(|p| p.name.clone()).collect(),
        Ok(None) => Vec::new(),
        Err(_) => {
            if let Some(why) = providers::only_permissions(&ctx.dir) {
                return Err(why.into());
            }
            out::err("읽지 못하는 providers.json 이 있습니다 — 저장할 때 옮기고 새로 만듭니다.");
            Vec::new()
        }
    };
    Ok(Setup::new(unconfined(ctx).await, taken))
}

/// 명령을 가두지 못하는 PC인가 — 알아보다 실패하면 참으로 본다(더 조심스러운 쪽).
/// [`omk_bridge_host::host::Host`] 를 만들지 않는다 — 그러려면 `device-id` 를 만들어야 하는데, 그만두면 아무 파일도 생기지 않아야 한다.
async fn unconfined(ctx: &Context) -> bool {
    let env = env_snapshot();
    let asked = env
        .iter()
        .find(|(k, _)| k == "OMK_BRIDGE_SANDBOX")
        .map(|(_, v)| v.as_str());
    match platform() {
        Platform::Linux => {
            let Ok(folder) = crate::context::cwd().and_then(|d| crate::context::realpath(&d))
            else {
                return true;
            };
            // 아직 없을 수 있는 `~/.openmake` 대신 홈을 준다 — bwrap 이 도는지만 본다.
            let found = ServerSandbox::detect(
                &folder,
                &env,
                Platform::Linux,
                &ctx.home,
                &ctx.home,
                FS_TIMEOUT_MS,
            )
            .await;
            !matches!(found, Ok(Some(_)))
        }
        other => !sandbox_enabled(other, asked),
    }
}

/// 저장한 것.
pub(crate) struct Saved {
    pub(crate) provider: Provider,
    /// 읽지 못하는 파일을 옮긴 이름.
    moved: Option<String>,
}

/// `Done` 에 닿은 것을 저장한다. 그 사이에 다른 창이 같은 이름을 저장했으면 저장하지 않고 이름 단계로 되돌린다 — `None`.
pub(crate) fn save(base: &Path, setup: &mut Setup) -> Result<Option<Saved>, String> {
    let Step::Done(p) = &setup.step else {
        return Ok(None);
    };
    let provider = p.clone();
    let agreed = setup.replace.as_deref() == Some(&provider.name);
    match providers::keep(base, provider.clone(), agreed, unix_now())? {
        Kept::Saved(moved) => Ok(Some(Saved { provider, moved })),
        Kept::Taken => {
            setup.taken_meanwhile(provider.name);
            Ok(None)
        }
    }
}

/// 저장한 뒤의 글을 찍는다.
pub(crate) fn finish(s: &Saved, continuing: bool) {
    if let Some(moved) = &s.moved {
        out::say(&format!(
            "읽지 못하는 providers.json 을 {moved} 으로 옮겼습니다. 그 파일에 API 키가 있을 수 있으니 필요 없으면 지우세요."
        ));
    }
    out::say(&format!(
        "{} 을 저장했습니다.",
        visible::line(&s.provider.name)
    ));
    if !continuing {
        out::say("openmake-code agent 로 시작하세요.");
    }
    out::say(NO_UPDATE_NOTICE);
}

/// 설정 화면 — `full` 이고 전체 화면을 쓸 수 있으면 그것을, 아니면 줄 단위로. 저장까지 한다. 그만두면 `Ok(None)`.
/// `continuing`: 끝나고 바로 대화로 이어진다.
pub(crate) async fn open(
    ctx: &Context,
    tty: &Tty,
    full: bool,
    continuing: bool,
) -> Result<Option<Provider>, Stop> {
    if full && crate::tui::usable() {
        return crate::tui::setup::run(ctx, continuing).await;
    }
    run_lines(ctx, tty, continuing).await
}

/// 줄 단위 마법사 — 저장까지 한다. 그만두면 `Ok(None)`.
async fn run_lines(ctx: &Context, tty: &Tty, continuing: bool) -> Result<Option<Provider>, Stop> {
    if !tty::interactive() {
        out::err("터미널에서 실행하세요. providers.json 을 직접 적어도 됩니다:");
        out::err(EXAMPLE);
        return Err(Stop::Exit(1));
    }
    let mut setup = begin(ctx).await?;
    let mut dialog = tty.dialog().await;
    while run_lines_on(&mut dialog, &mut setup, ctx.insecure_http)
        .await
        .is_some()
    {
        if let Some(saved) = save(&ctx.dir, &mut setup)? {
            finish(&saved, continuing);
            return Ok(Some(saved.provider));
        }
    }
    Ok(None)
}

const EXAMPLE: &str = "{\n  \"version\": 1,\n  \"default\": \"local\",\n  \"providers\": {\n    \"local\": {\n      \"base_url\": \"http://127.0.0.1:11434/v1\",\n      \"model\": \"<모델 이름>\"\n    }\n  }\n}";

/// 줄 단위 물음의 알맹이 — 저장하지 않는다.
async fn run_lines_on(
    term: &mut impl Terminal,
    setup: &mut Setup,
    plain_remote: bool,
) -> Option<Provider> {
    loop {
        match setup.step().clone() {
            Step::Done(p) => return Some(p),
            Step::Login => {
                term.say("openmake-code login 으로 로그인하세요");
                return None;
            }
            Step::Quit => return None,
            Step::Scanning => {
                term.say("이 PC 에서 모델 서버를 찾는 중입니다");
                let found = scan().await;
                setup.scanned(found);
            }
            Step::Testing => {
                let r = match setup.to_test(&|name| std::env::var(name).ok()) {
                    Ok((base_url, key)) => test(&base_url, key.as_deref(), plain_remote).await,
                    Err(e) => Err(e),
                };
                setup.tested(r);
            }
            _ => {
                let shown = setup.shown();
                term.say(&shown.title);
                for line in &shown.lines {
                    term.say(line);
                }
                if let Some(error) = &shown.error {
                    term.say(&format!("주의: {error}"));
                }
                if shown.choices.is_empty() {
                    let answer = term.ask("> ").await?;
                    if answer.trim().is_empty() {
                        setup.back();
                    } else {
                        setup.typed(&answer);
                    }
                } else {
                    // 줄 단위 화면은 키 값을 가릴 수 없어 "값"을 내놓지 않는다.
                    let hide_value = matches!(setup.step(), Step::KeyHow);
                    let shown_choices: Vec<(usize, &String)> = shown
                        .choices
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| !(hide_value && *i == 1))
                        .collect();
                    for (n, (_, choice)) in shown_choices.iter().enumerate() {
                        term.say(&format!("  {}. {choice}", n + 1));
                    }
                    if hide_value {
                        term.say("값을 넣으려면 전체 화면에서 하거나 파일에 직접 적으세요");
                    }
                    let answer = term.ask("> ").await?;
                    match answer.trim() {
                        "q" => return None,
                        "b" => setup.back(),
                        "" => {
                            let at = shown_choices
                                .iter()
                                .position(|(i, _)| *i == shown.picked)
                                .unwrap_or(0);
                            if let Some((i, _)) = shown_choices.get(at) {
                                setup.choose(*i);
                            }
                        }
                        n => match n.parse::<usize>() {
                            Ok(n) if (1..=shown_choices.len()).contains(&n) => {
                                setup.choose(shown_choices[n - 1].0);
                            }
                            _ => term.say("번호로 고르세요. b 는 뒤로, q 는 그만입니다."),
                        },
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod lines_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::pending::testing::{FakeTerm, run};
    use std::io::{Read, Write};

    fn fake_models() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { break };
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf);
                let body = r#"{"data":[{"id":"m1"}]}"#;
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        format!("http://{addr}/v1")
    }

    #[test]
    fn the_line_wizard_runs_to_the_end_and_saves() {
        let url = fake_models();
        let mut setup = Setup::new(false, Vec::new());
        // 주소 넣기 → 주소 → 키 없음(값은 내놓지 않는다) → 모델 → 이름
        let mut term = FakeTerm::new(&["2", &url, "2", "1", "local"]);
        // 실제 소켓에 붙는다 — `pending` 의 `run` 은 시간만 켠다.
        let p = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(run_lines_on(&mut term, &mut setup, false))
            .unwrap();
        assert_eq!(p.name, "local");
        assert_eq!(p.model.as_deref(), Some("m1"));
        assert!(
            term.said.iter().any(|l| l.contains("전체 화면")),
            "{:?}",
            term.said
        );
        assert!(
            !term.said.iter().any(|l| l.contains("키 값 직접")),
            "{:?}",
            term.said
        );

        let dir = std::env::temp_dir().join(format!("omk-setup-lines-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(p.name, "local");
        assert!(save(&dir, &mut setup).unwrap().is_some());
        let saved = providers::load(&dir).unwrap().unwrap();
        assert_eq!(saved.default.as_deref(), Some("local"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("providers.json"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quitting_changes_nothing_and_a_broken_file_moves_on_save() {
        let mut setup = Setup::new(false, Vec::new());
        let mut term = FakeTerm::new(&["q"]);
        assert!(run(run_lines_on(&mut term, &mut setup, false)).is_none());

        let dir = std::env::temp_dir().join(format!("omk-setup-broken-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("providers.json"), "{깨짐").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(
            dir.join("providers.json"),
            std::os::unix::fs::PermissionsExt::from_mode(0o600),
        )
        .unwrap();
        let p = Provider {
            name: "local".into(),
            base_url: "http://127.0.0.1:11434/v1".into(),
            key: KeySource::None,
            model: None,
            context_tokens: None,
            models: Default::default(),
            usage_in_stream: true,
        };
        setup.step = Step::Done(p);
        let saved = save(&dir, &mut setup).unwrap().unwrap();
        assert!(saved.moved.is_some());
        finish(&saved, false);
        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names
                .iter()
                .any(|n| n.starts_with("providers.json.broken-")),
            "{names:?}"
        );
        assert_eq!(
            providers::load(&dir).unwrap().unwrap().default.as_deref(),
            Some("local")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_example_shows_a_local_provider() {
        assert!(EXAMPLE.contains("\"local\"") && EXAMPLE.contains("127.0.0.1"));
    }
}

#[cfg(test)]
#[path = "setup_tests.rs"]
mod tests;
