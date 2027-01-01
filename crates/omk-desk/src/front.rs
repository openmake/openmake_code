//! 붙이는 코드가 화면에서 받는 것과 화면에 넘기는 것 — 묻는 자리([`Front`]), 알리는 자리([`Notes`]), 키와 환경 변수, 질문 하나를 둘러싼
//! 것([`Around`]). 터미널과 앱이 저마다 채운다([`Given`]).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use omk_agent::{
    AgentError, AgentOptions, Began, Change, ChangeAnswer, Event, GuidanceSlot, McpAnswer, McpCall,
    Outcome,
};
use omk_bridge_core::exec::{ConfirmAnswer, ConfirmRequest};

use crate::agent_config::Settings;
use crate::early::Early;
use crate::extensions::SkillFile;
use crate::link::Link;
use crate::providers::Provider;

pub type Asked<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// 허용을 묻는 자리.
pub trait Front: Send + Sync {
    /// 지금 물을 수 있는가. 거짓이면 묻지 않고 거절한다.
    fn can_ask(&self) -> bool;
    /// 받은 확장을 새로 허락받을 수 있는가 — 답은 `trust.json` 에 남으므로, 그 물음을 보이지 못하는 화면은 거짓을 준다.
    fn can_grant(&self) -> bool;
    /// 물음은 `req.settled` 가 닫히면 스스로 거둔다 — 코어가 따로 띄운 태스크에서 돌아, 질문을 끊어도 남는다.
    /// 나머지 셋([`Front::change`]·[`Front::mcp`]·[`Front::early`])은 돌려준 future 가 버려지면 물음을 거둔다 — 질문을 끊으면
    /// 버려지고, 그 뒤의 답은 갈 곳이 없다.
    fn exec(&self, req: ConfirmRequest, more: ExecMore) -> Asked<ConfirmAnswer>;
    fn change(&self, change: Change, subagent: Option<String>) -> Asked<ChangeAnswer>;
    fn mcp(&self, call: McpCall, subagent: Option<String>) -> Asked<McpAnswer>;
    /// 준비하는 동안의 예/아니오. 물을 수 없으면 거짓이고, 한 화면에 다 보일 수 없어 묻지 않았으면 `None` 이다.
    fn early(&self, what: Early) -> Asked<Option<bool>>;
    /// 허용한 명령을 코어가 실행하지 않았다(기다리는 동안 만료·취소).
    fn abandoned(&self, error: &str);
}

/// 명령 실행을 물을 때 요청 말고 보일 것.
pub struct ExecMore {
    /// 일괄 승인의 범위. 내놓지 않으면 `None`.
    pub bulk: Option<&'static str>,
    pub subagent: Option<String>,
    /// 스킬에 딸린 파일을 부르는 명령이면 그 파일. 경계가 아니라 알림이다.
    pub skill: Option<SkillFile>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
}

/// 하는 말 하나 — 알림이거나 멈춘 까닭이다. 글은 CLI 의 것이라, 다른 화면은 이름으로 제 문구를 고르고 값을 곁에 보인다. 모르는
/// 이름이면 글을 그대로 보인다. 글을 나눠 읽어 값을 꺼내지 않는다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    /// 바뀌지 않는 이름. 따로 부를 일이 없는 말이면 비었다.
    pub name: &'static str,
    /// 글에 든 값 — 주소·이름·수. 차례는 이름마다 정해져 있다. 받은 그대로라 보이는 쪽이 숨은 글자를 드러낸다.
    pub given: Vec<String>,
    /// 터미널의 글 그대로다 — ANSI 색이 들 수 있다.
    pub text: String,
}

impl Said {
    pub fn new(name: &'static str, given: &[&str], text: impl Into<String>) -> Said {
        Said {
            name,
            given: given.iter().map(|&g| g.to_owned()).collect(),
            text: text.into(),
        }
    }

    /// 글만 바꾼다 — 부르는 쪽이 말머리를 붙일 때.
    pub fn told(self, text: impl FnOnce(String) -> String) -> Said {
        Said {
            text: text(self.text),
            ..self
        }
    }
}

impl From<String> for Said {
    fn from(text: String) -> Said {
        Said::new("", &[], text)
    }
}

/// 글만 쓰는 쪽(터미널)의 것.
impl From<Said> for String {
    fn from(said: Said) -> String {
        said.text
    }
}

/// 알리는 글 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub level: Level,
    pub said: Said,
}

pub trait Notes: Send + Sync {
    fn say(&self, note: Note);

    /// 받은 이름이 섞인 글을 이 화면에 보일 꼴로 — 이름이 다음 줄을 프로그램의 말처럼 보이게 하지 못한다.
    fn received(&self, text: &str) -> String;

    fn info(&self, name: &'static str, text: &str) {
        self.say(Note {
            level: Level::Info,
            said: Said::new(name, &[], text),
        });
    }

    fn warn(&self, name: &'static str, text: &str) {
        self.warned(Said::new(name, &[], text));
    }

    /// 값이 든 주의.
    fn warned(&self, said: Said) {
        self.say(Note {
            level: Level::Warn,
            said,
        });
    }
}

type Key = dyn Fn(&Provider) -> Result<Option<String>, String> + Send + Sync;
pub type Env = dyn Fn(&str) -> Option<String> + Send + Sync;

/// 붙이는 코드가 밖에서 받는 것. 키와 표준 출력에 스스로 손대지 않고, 무엇을 묻고 가둘지를 프로세스의 환경에서 정하지 않는다.
/// 명령과 서버에 물려줄 환경(`env_snapshot`)과 도구의 시간 제한은 아직 프로세스의 것이다.
pub struct Given {
    pub front: Arc<dyn Front>,
    pub notes: Arc<dyn Notes>,
    /// 고른 연결의 키. 키가 없는 연결이면 `None`. 받은 키는 명령의 출력과 오류에서 가린다.
    pub key: Box<Key>,
    pub env: Box<Env>,
    /// 명령을 묻지 않고 허용하는가.
    pub auto_approve: bool,
    /// 셸 명령과 로컬 MCP 서버를 가두는가 — 가둘 수 있는 OS 에서만 뜻이 있다.
    pub sandbox: bool,
    /// 질문 하나에 모델을 부르는 횟수의 상한. 이번에 고른 것([`crate::Wants`])과 설정이 먼저다.
    pub max_steps: usize,
    pub around: Option<Box<dyn Around>>,
}

/// 질문 하나를 둘러싼 것 — 증거 기록·올리기·서버 지침. 서버와 짝을 맞춘 것이라 CLI 만 채운다.
pub trait Around: Send + Sync {
    /// 설정을 읽은 직후. 서버에 닿기 전이다.
    fn settled(&self, settings: &Settings);
    /// 연결이 된 뒤.
    fn open(&mut self, folder: &str, settings: &Settings, link: &Link) -> Result<(), String>;
    fn guidance(&self) -> GuidanceSlot;
    /// 질문 앞. 돌려준 것이 [`During::end`] 없이 버려지면 중단된 질문이다.
    fn begin<'a>(
        &'a self,
        q: Question<'a>,
    ) -> Pin<Box<dyn Future<Output = Box<dyn During + 'a>> + 'a>>;
    /// 창을 끝낼 때.
    fn finish(&self) -> Pin<Box<dyn Future<Output = ()> + '_>>;
}

/// 이제 시작하는 질문.
pub struct Question<'a> {
    pub opts: &'a AgentOptions,
    /// 저장하지 않는 대화면 `None`.
    pub session: Option<&'a str>,
    /// 이 대화의 몇 번째인가 — 1 부터.
    pub nth: usize,
    /// 사용자가 이 질문을 시작한 때.
    pub began: Began,
}

/// 도는 질문 하나를 지켜본다.
pub trait During: Send {
    /// 글을 찍어야 하면 먼저 `close_line` 을 부른다 — 흘러오던 답의 줄을 끝낸다.
    fn see(&mut self, e: &Event<'_>, close_line: &mut dyn FnMut());
    fn end(&mut self, done: &Result<Outcome, AgentError>);
}

/// 도는 턴의 진행을 받아 보이는 쪽.
pub trait Progress: Send {
    fn show(&mut self, e: &Event<'_>);
    /// 줄바꿈 없이 끝난 답 뒤에 다른 글이 붙지 않게 한다.
    fn close_line(&mut self);
}

/// 시험의 알림 — 버린다.
#[cfg(test)]
pub(crate) struct Plain;

#[cfg(test)]
impl Notes for Plain {
    fn say(&self, _: Note) {}

    fn received(&self, text: &str) -> String {
        omk_bridge_host::visible::received(text)
    }
}
