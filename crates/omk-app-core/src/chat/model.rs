//! 대화 창의 상태기계. 입출력이 없다 — 사건([`In`])을 받아 상태를 바꾸고, 밖에서 할 일([`Out`])을 값으로 돌려준다. 화면은 [`Model::view`] 로
//! 바뀐 조각만 가져간다.
//!
//! 글은 이미 보이는 꼴을 지났다. 엔진의 타입에 기대지 않는다 — 바꿔 주는 일은 엔진을 돌리는 쪽이 한다.

use omk_agent::{Finish, Halt, How, Whole};
use serde::Serialize;

use super::blocks::{self, Part};
use super::called::{CalledName, CalledNames};
use super::changes::UndoneFile;
use super::tools::Count;
use super::work::{Ended, Mcp, Op, Tally, Touched};
use crate::l10n::Line;

/// 화면에 한 번에 주는 조각의 수.
const WINDOW: usize = 200;
/// 옛 조각을 더 달라고 할 때 주는 수.
const MORE: usize = 100;
/// 받는 질문의 길이(바이트).
pub const SEND_MAX: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    None,
    Opening,
    Idle,
    Running,
    Asking,
    Stopping,
}

/// 엔진이 알리는 것.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    /// 답의 글 조각 — 이어 붙인다.
    Text(String),
    /// 모델의 한 턴이 끝났다. 질문의 끝은 [`In::Done`] 이다.
    TurnEnd,
    ToolStart {
        call: u64,
        op: Op,
        name: String,
        shown: String,
        /// 다른 화면이 가린 뒤에 자를, 자르지 않은 인자.
        whole: String,
        /// 시작한 때(1970년부터의 밀리초).
        since: u64,
    },
    ToolEnd {
        call: u64,
        end: Ended,
    },
    /// 파일 도구가 파일을 바꿨다.
    Changed {
        path: String,
        kind: ChangeKind,
    },
    /// 방금 보낸 질문이 명령이나 스킬을 불렀다 — 모델에 간 글과 부른 스킬의 id.
    Filled {
        filled: Option<String>,
        skill: Option<String>,
    },
    Note(Line),
    Error(Line, Option<Action>),
    /// 지금까지 쓴 컨텍스트(토큰 어림).
    Used(usize),
    /// 지금 가지 — 명령이 바꿀 수 있다.
    Branch(Option<String>),
    Link(Link),
    /// MCP 서버의 수가 달라졌다.
    Tools(Count),
    /// 떠 있는 서버가 달라졌다 — 지금 떠 있는 것의 이름 전체.
    Servers(Vec<String>),
    /// 앞 세션을 닫으며 끈 서버를 말하는 글.
    ServersGone(Line),
    /// 할 일 목록 전체 — 앞의 것을 바꾼다. 이어 연 대화의 마지막 목록은 준비가 끝난 뒤에 온다.
    Todo(Vec<Todo>),
    /// 되돌린(다시 한) 결과와 그 아래의 한 줄.
    Undone {
        redo: bool,
        files: Vec<UndoneFile>,
        text: Option<String>,
    },
    /// 하위 에이전트의 것. `inner` 는 `Task` 가 아니다.
    Task {
        name: String,
        inner: Box<Update>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    New { lines: u32 },
    Edit { added: u32, removed: u32 },
    Delete,
    Unlink,
}

/// 모델 서버와의 연결 — 이미 한 요청의 결과다. 상태를 알려고 따로 묻지 않는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Link {
    /// 아직 묻지 않았다.
    Unknown,
    /// 마지막 요청에 답이 왔다.
    Ok,
    /// 서버가 키를 받지 않았다.
    Refused,
    /// 붙지 못했거나 끊겼거나, 서버가 고장을 알렸다.
    Down,
}

/// 허락한 명령을 가두는가.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Sandbox {
    On,
    /// 가두지 못한다 — 명령마다 묻는다.
    Off,
    /// 명령을 거절한다.
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Head {
    /// 전체 경로.
    pub folder: String,
    /// 폴더의 끝 이름.
    pub name: String,
    /// 홈을 `~` 로 줄인 경로.
    pub short: String,
    /// 지금 가지 — 믿는 git 폴더가 아니거나 가지에 있지 않으면 없다. 질문의 앞뒤와 앱이 앞으로 올 때 다시 읽어 달라졌으면 바꾼다([`Update::Branch`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub sandbox: Sandbox,
    /// 열 때의 값. 부르다 연결이 끊기면 바뀐다([`Update::Tools`]).
    pub tools: Count,
    pub provider: String,
    /// 모델 서버가 있는 곳 — 이 PC 면 `local`, 아니면 호스트 이름. 이름이 `local` 인 다른 PC 는 `local.` 이다.
    pub host: String,
    /// 달라지면 바꾼다([`Update::Link`]).
    pub link: Link,
    pub model: String,
    pub context: usize,
    pub lines: Vec<Line>,
    /// 이 대화의 세션. 화면은 [`crate::sessions::State::Now`] 로 받는다.
    #[serde(skip)]
    pub id: Option<String>,
    /// 부를 수 있는 이름. 화면은 [`View::called`] 로 받는다.
    #[serde(skip)]
    pub called: CalledNames,
}

/// 앞에 나눈 글 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    Question {
        text: String,
        /// 명령이나 스킬을 불렀으면 모델에 간 글.
        filled: Option<String>,
        /// 부른 스킬의 id.
        skill: Option<String>,
    },
    /// 답과 그 차례의 끝. 끝을 확인할 수 없으면 `None` — 도중에 꺼졌거나, 옛 판이 썼거나, 파일이 온전하지 않다.
    Answer(String, Option<Finish>),
    /// 그때 부른 도구. 결과가 없으면 `end` 는 어떻게 된 것인지만 안다.
    Tool {
        call: u64,
        depth: u8,
        op: Op,
        name: String,
        shown: String,
        whole: String,
        end: Result<Ended, ToolState>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum In {
    /// 대화를 연다. 열려 있으면 새 대화다.
    Open,
    /// 이어 연 대화의 앞의 글과 그 뒤에 적을 줄, 마지막 질문의 끝. 준비가 끝나기 바로 앞에 온다.
    Past(Vec<Said>, String, Option<Finished>),
    /// 엔진의 준비가 끝났다.
    Opened(Head),
    Failed(Line),
    /// 화면이 보낸 질문.
    Send(String),
    /// 되돌리기(참이면 다시 하기). 쉴 때만 듣고, 끝날 때까지 질문과 같이 도는 것으로 친다.
    Undo(bool),
    Update(Update),
    /// 허락의 물음(번호)이 떴다.
    Ask(u64),
    Answered(u64),
    Withdrawn(u64),
    Stop,
    /// 질문이나 되돌리기 하나가 끝났다.
    Done {
        end: Finished,
        ran_command: bool,
        /// 모델의 답이 온전한가.
        whole: Whole,
        /// 엔진이 이 질문에서 보낸 답의 글의 바이트 수.
        said: usize,
    },
    /// 엔진 스레드가 끝났다.
    Closed,
}

/// 밖에서 할 일.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Out {
    EngineOpen,
    EngineSend(String),
    EngineUndo(bool),
    EngineStop,
    /// 보내기를 받지 않았다.
    Rejected,
    /// 이 물음에 거부로 답한다.
    Refuse(u64),
    /// 기다리던 확인을 모두 거둔다.
    WithdrawAll,
    /// 질문이 끝났다 — 창이 닫혀 있으면 알림을 낸다.
    Ended {
        ok: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Block {
    Question {
        id: u64,
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        filled: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        skill: Option<String>,
    },
    Answer {
        id: u64,
        open: bool,
        parts: Vec<Part>,
    },
    Tool {
        id: u64,
        depth: u8,
        name: String,
        shown: String,
        result: Option<String>,
        /// 읽은 줄이나 찾은 곳의 수.
        #[serde(skip_serializing_if = "Option::is_none")]
        count: Option<Tally>,
        state: ToolState,
        op: Op,
        /// MCP 도구면 서버와 도구의 이름.
        #[serde(skip_serializing_if = "Option::is_none")]
        mcp: Option<Mcp>,
        /// 걸린 시간. 확인 창의 답을 기다린 때는 뺀다. 옛 세션 파일의 것은 없다.
        #[serde(skip_serializing_if = "Option::is_none")]
        ms: Option<u64>,
        /// 명령의 종료 코드.
        #[serde(skip_serializing_if = "Option::is_none")]
        code: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        change: Option<Touched>,
        /// 펴 볼 것이 있다.
        detail: bool,
        /// 엔진이 센 호출의 번호.
        #[serde(skip)]
        call: u64,
        /// 자르지 않은 인자. 다른 화면의 `shown` 은 이것을 가린 뒤에 자른 것이다.
        #[serde(skip)]
        whole: String,
    },
    Changed {
        id: u64,
        files: Vec<FileChange>,
        commands: bool,
    },
    /// 되돌린(다시 한) 결과.
    Undone {
        id: u64,
        redo: bool,
        files: Vec<UndoneFile>,
        text: Option<String>,
    },
    Note {
        id: u64,
        depth: u8,
        #[serde(flatten)]
        line: Line,
    },
    Error {
        id: u64,
        depth: u8,
        #[serde(flatten)]
        line: Line,
        action: Option<Action>,
    },
}

/// 오류 조각에 붙는 단추.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    /// 연결 창을 연다.
    Connect,
    /// 새 대화를 연다.
    New,
    /// 횟수의 상한에 닿아 멈췄다 — 이어서 하면 된다.
    Resume,
    /// 되풀이하다 멈췄다 — 같은 일을 다시 맡긴다.
    Retry,
}

/// 이미 일어난 일인가 — 멈춘 뒤에 와도 사실이라 버리지 않는다. 엔진은 파일을 쓴 뒤에 알린다.
fn happened(update: &Update) -> bool {
    match update {
        Update::Changed { .. }
        | Update::ToolEnd { .. }
        | Update::Undone { .. }
        | Update::Branch(_)
        | Update::Link(_)
        | Update::Tools(_)
        | Update::Servers(_) => true,
        Update::Task { inner, .. } => {
            matches!(**inner, Update::Changed { .. } | Update::ToolEnd { .. })
        }
        _ => false,
    }
}

impl Block {
    pub(crate) fn id(&self) -> u64 {
        match self {
            Block::Question { id, .. }
            | Block::Answer { id, .. }
            | Block::Tool { id, .. }
            | Block::Changed { id, .. }
            | Block::Undone { id, .. }
            | Block::Note { id, .. }
            | Block::Error { id, .. } => *id,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolState {
    Running,
    Done,
    #[default]
    Failed,
    /// 사용자가 확인에서 거부했다. 앱이 스스로 막은 것은 실패다.
    Denied,
    /// 사용자가 멈춰서 끝을 듣지 못했다.
    Stopped,
    /// 다시 연 대화의 옛 파일이 어떻게 끝났는지 말하지 않는다.
    Unknown,
}

impl From<How> for ToolState {
    fn from(how: How) -> ToolState {
        match how {
            How::Done => ToolState::Done,
            How::Failed => ToolState::Failed,
            How::Denied => ToolState::Denied,
        }
    }
}

/// 맡긴 일이 어떻게 끝났나.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Finished {
    Done,
    /// 사용자가 멈췄다.
    Stopped,
    /// 앱이 묻지 않고 거절했다. 화면은 끝난 답도 오류도 보이지 않는다.
    Refused,
    Failed,
    /// 저장된 차례가 횟수의 상한에 닿아 멈췄다. 도는 것을 본 차례면 [`Finished::Failed`] 와 까닭의 [`Action::Resume`] 이 온다.
    Limit,
    /// 저장된 차례가 되풀이하다 멈췄다. 도는 것을 본 차례면 [`Finished::Failed`] 와 [`Action::Retry`] 가 온다.
    Loop,
}

impl From<Finish> for Finished {
    fn from(how: Finish) -> Finished {
        match how {
            Finish::Done(_) => Finished::Done,
            Finish::Stopped => Finished::Stopped,
            Finish::Failed => Finished::Failed,
            Finish::Halted(Halt::StepLimit) => Finished::Limit,
            Finish::Halted(Halt::SameFailure | Halt::SameResult) => Finished::Loop,
        }
    }
}

/// 모델이 적은 할 일 하나.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Todo {
    pub state: TodoState,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TodoState {
    Pending,
    Doing,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileChange {
    pub path: String,
    pub added: u32,
    pub removed: u32,
    pub new: bool,
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct View {
    pub seq: u64,
    pub state: State,
    /// 여는 중인데 답을 기다리는 물음이 있다 — 사람을 기다리는 것이라 오래 걸려도 멈춘 것이 아니다. 없으면 자리째 없다.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub waits: bool,
    pub head: Option<Head>,
    pub used: usize,
    pub from: u64,
    pub blocks: Vec<Block>,
    /// 지금 도는 도구. 먼저 시작한 것이 앞에 온다. 하위 에이전트의 것도 있다.
    pub running: Vec<Now>,
    /// 이 세션이 띄워 지금 떠 있는 서버의 이름. 스스로 끝난 것은 곧 빠진다. 없으면 자리째 없다.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub servers: Vec<String>,
    /// 할 일 목록. 화면이 본 뒤로 그대로면 `None`, 없어졌으면 빈 목록이다.
    pub todos: Option<Vec<Todo>>,
    /// 부를 수 있는 이름. 세션이 열린 뒤 처음 볼 때만 있다 — 여는 동안에는 바뀌지 않는다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub called: Option<Vec<CalledName>>,
    /// 지금 열려 있는 세션. 없으면 자리째 없다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live: Option<Live>,
    /// 여는 데 드는 것 가운데 골라 둔 것. `head` 가 있으면 자리째 없다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup: Option<Setup>,
    /// 이 앱의 새 판. 아는 것이 없으면 자리째 없다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update: Option<NewVersion>,
    /// 마지막으로 맡긴 일의 끝. 도는 중이거나, 맡긴 일이 없거나, 옛 세션 파일이라 모르면 자리째 없다. 되돌리기는 바꾸지 않는다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended: Option<Finished>,
}

/// 확인해 둔 새 판.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewVersion {
    pub version: String,
    /// 받고 있다.
    pub fetching: bool,
}

/// 처음 화면의 두 단계 — 고른 연결과 지난번 폴더. 고르지 않은 것은 `null` 이다.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Setup {
    /// 연결을 골랐어도 모델을 정하지 않았으면 `null`.
    pub model: Option<String>,
    /// [`Head::host`] 와 같다. 연결을 골랐으면 있다.
    pub host: Option<String>,
    /// 폴더의 끝 이름과 짧은 경로.
    pub name: Option<String>,
    pub short: Option<String>,
}

/// 앱은 한 번에 한 세션만 연다 — 그것이 무엇이고 지금 무엇을 하는가.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Live {
    pub id: String,
    pub state: State,
}

/// 기록의 한 쪽 — 옛 것이 앞에 온다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leaf {
    pub blocks: Vec<Block>,
    /// 이보다 앞의 것이 더 있다.
    pub more: bool,
}

/// 도는 도구 하나. `id` 는 조각의 번호다 — 조각은 창에서 벗어나 있을 수 있다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Now {
    pub id: u64,
    pub op: Op,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp: Option<Mcp>,
    /// 시작한 때(1970년부터의 밀리초). 확인 창의 답을 기다린 때도 든다.
    pub since: u64,
}

/// 열지 않은 대화의 조각은 여기서부터 센다 — 열린 대화의 번호와 겹치면 다른 대화의 내용을 펴 보이게 된다. JavaScript 의 수로도 정확하다.
pub const STORED: u64 = 1 << 40;

/// 조각과, 그것이 마지막으로 바뀐 때(`seq`).
struct Kept {
    block: Block,
    seq: u64,
    /// 답의 원문. 다른 것은 비어 있다.
    raw: String,
    /// 답이 든 차례의 끝과 그때(`seq`). 도는 중이면 없다.
    over: Option<(Over, u64)>,
}

/// 답이 든 차례가 어떻게 끝났나 — 다른 화면에는 정상으로 끝난 차례의 답만 나간다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Over {
    Done,
    Stopped,
    Failed,
    /// 모델의 길이 상한 따위로 답이 도중에 끊겼다. 책상에는 정상 끝이다.
    Cut,
    /// 답이 온전한지 확인할 수 없다.
    Unknown,
}

impl Over {
    /// 도는 것을 본 차례. `heard` 는 엔진이 보낸 글을 조각이 빠짐없이 받았는가 — 모델의 답이 온전해도 받은 것이 모자라면 온전하지 않다.
    fn of(end: Finished, whole: Whole, heard: bool) -> Over {
        match (end, whole) {
            (Finished::Done, Whole::Yes) if heard => Over::Done,
            (Finished::Done, Whole::Cut) => Over::Cut,
            (Finished::Done, _) => Over::Unknown,
            (Finished::Stopped, _) => Over::Stopped,
            (Finished::Refused | Finished::Failed | Finished::Limit | Finished::Loop, _) => {
                Over::Failed
            }
        }
    }

    /// 저장된 차례. 글은 파일에서 읽은 그대로라 받다가 빠뜨린 것이 없다.
    fn past(end: Option<Finish>) -> Over {
        match end {
            Some(Finish::Done(whole)) => Over::of(Finished::Done, whole, true),
            Some(Finish::Stopped) => Over::Stopped,
            Some(Finish::Failed | Finish::Halted(_)) => Over::Failed,
            None => Over::Unknown,
        }
    }
}

pub struct Model {
    state: State,
    head: Option<Head>,
    used: usize,
    todos: Vec<Todo>,
    /// 할 일 목록이 마지막으로 바뀐 때.
    listed: u64,
    /// 준비가 끝난 때.
    opened: u64,
    /// 무엇이든 바뀔 때마다 는다.
    seq: u64,
    /// 다음 조각의 번호. 새 대화에서도 이어 간다.
    next_id: u64,
    kept: Vec<Kept>,
    /// 지금 대화를 열며 비운 때 — 그 전을 본 화면은 가진 것을 버려야 한다.
    cleared: u64,
    /// 답을 기다리는 물음의 번호. 준비 중에도 온다.
    waiting: Vec<u64>,
    /// 이 질문에서 바뀐 파일.
    files: Vec<FileChange>,
    /// 도는 도구의 (번호, 깊이), `kept` 의 자리, 시작한 때.
    running: Vec<((u64, u8), usize, u64)>,
    /// 떠 있는 서버의 이름.
    servers: Vec<String>,
    ended: Option<Finished>,
    /// 도는 것이 질문이 아니라 되돌리기다.
    undoing: bool,
    /// 마지막 끝 뒤로 답의 조각에 담은 글의 바이트 수.
    heard: usize,
}

impl Default for Model {
    fn default() -> Model {
        Model::new()
    }
}

impl Model {
    pub fn new() -> Model {
        Model {
            state: State::None,
            head: None,
            used: 0,
            todos: Vec::new(),
            listed: 0,
            opened: 0,
            seq: 0,
            next_id: 1,
            kept: Vec::new(),
            cleared: 0,
            waiting: Vec::new(),
            files: Vec::new(),
            running: Vec::new(),
            servers: Vec::new(),
            ended: None,
            undoing: false,
            heard: 0,
        }
    }

    /// 저장해 둔 대화를 보기만 할 때의 것 — 조각은 이어 연 대화와 같고, 번호는 [`STORED`] 부터다.
    pub fn of_past(said: Vec<Said>) -> Model {
        let mut m = Model {
            next_id: STORED,
            ..Model::new()
        };
        m.step(In::Open);
        m.step(In::Past(said, String::new(), None));
        // 이어 여는 자리가 아니니 여기까지라는 줄은 없다.
        m.kept.pop();
        m
    }

    /// 열린 대화의 세션.
    pub fn session(&self) -> Option<&str> {
        self.head.as_ref()?.id.as_deref()
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// 열린 대화가 있다 — 여는 중이 아니다. 질문이 도는 중일 수 있다.
    pub fn is_talking(&self) -> bool {
        self.head.is_some() && !matches!(self.state, State::None | State::Opening)
    }

    /// 대화를 연 적이 없다 — 보일 것이 없다.
    pub fn is_unused(&self) -> bool {
        self.state == State::None && self.kept.is_empty()
    }

    fn enter(&mut self, state: State) {
        self.state = state;
        self.seq += 1;
    }

    fn add(&mut self, make: impl FnOnce(u64) -> Block) {
        self.seq += 1;
        self.kept.push(Kept {
            block: make(self.next_id),
            seq: self.seq,
            raw: String::new(),
            over: None,
        });
        self.next_id += 1;
    }

    /// 열린 답은 마지막 조각일 때만 열려 있다 — 다른 조각이 붙기 전에 닫는다.
    fn close_answer(&mut self) {
        if let Some(Kept {
            block: Block::Answer { open, .. },
            seq,
            ..
        }) = self.kept.last_mut()
            && *open
        {
            *open = false;
            self.seq += 1;
            *seq = self.seq;
        }
    }

    fn add_tool(
        &mut self,
        (call, depth): (u64, u8),
        op: Op,
        name: String,
        shown: String,
        whole: String,
    ) {
        let mcp = Mcp::of(op, &name);
        self.add(|id| Block::Tool {
            id,
            depth,
            name,
            shown,
            result: None,
            count: None,
            state: ToolState::Running,
            mcp,
            op,
            ms: None,
            code: None,
            change: None,
            detail: false,
            call,
            whole,
        });
    }

    /// 그 번호의 조각이 도구의 줄이면 엔진이 센 호출의 번호.
    pub fn call(&self, block: u64) -> Option<u64> {
        self.kept.iter().find_map(|k| match k.block {
            Block::Tool { id, call, .. } if id == block => Some(call),
            _ => None,
        })
    }

    /// 도구 하나를 끝난 것으로 바꾼다. 끝을 듣지 못했으면 어떻게 된 것인지만 안다.
    fn end_tool(&mut self, at: usize, end: Result<Ended, ToolState>) {
        if let Some(Kept {
            block:
                Block::Tool {
                    result,
                    count,
                    state,
                    op,
                    ms,
                    code,
                    change,
                    detail,
                    ..
                },
            seq,
            ..
        }) = self.kept.get_mut(at)
        {
            let told = end.is_ok();
            let end = end.unwrap_or_else(|state| Ended {
                state,
                ..Ended::default()
            });
            *result = told.then_some(end.result);
            *count = end.count;
            *op = end.op.unwrap_or(*op);
            (*ms, *code, *change, *detail) = (end.ms, end.code, end.change, end.detail);
            *state = end.state;
            self.seq += 1;
            *seq = self.seq;
        }
    }

    /// 기다리던 물음이 남아 있으면 거두게 한다.
    fn withdraw(&mut self) -> Vec<Out> {
        if std::mem::take(&mut self.waiting).is_empty() {
            vec![]
        } else {
            vec![Out::WithdrawAll]
        }
    }

    /// 이 질문에서 바뀐 파일을 보인다.
    fn show_changed(&mut self, commands: bool) {
        let files = std::mem::take(&mut self.files);
        if !files.is_empty() {
            self.add(|id| Block::Changed {
                id,
                files,
                commands,
            });
        }
    }

    /// 질문이 끝나면 열린 것이 남지 않게 한다. 멈춘 도구는 끝을 알리지 않으므로, 두면 계속 도는 것으로 보인다.
    fn settle(&mut self, left: ToolState) {
        self.close_answer();
        for (_, at, _) in std::mem::take(&mut self.running) {
            self.end_tool(at, Err(left));
        }
    }

    /// 하위 에이전트의 것은 `depth` 가 1 이다. 그 글과 쓴 양은 보이지 않는다.
    fn update(&mut self, update: Update, depth: u8) {
        match update {
            Update::Text(_) | Update::TurnEnd | Update::Used(_) if depth > 0 => {}
            Update::Text(text) => {
                self.heard += text.len();
                self.answer(&text);
            }
            Update::TurnEnd => self.close_answer(),
            Update::Used(n) => {
                self.used = n;
                self.seq += 1;
            }
            Update::Branch(name) => {
                if let Some(head) = &mut self.head {
                    head.branch = name;
                    self.seq += 1;
                }
            }
            Update::Link(link) => {
                if let Some(head) = &mut self.head {
                    head.link = link;
                    self.seq += 1;
                }
            }
            Update::Servers(up) => {
                self.servers = up;
                self.seq += 1;
            }
            Update::ServersGone(line) => self.add(|id| Block::Note { id, depth, line }),
            Update::Tools(count) => {
                if let Some(head) = &mut self.head {
                    head.tools = count;
                    self.seq += 1;
                }
            }
            Update::ToolStart {
                call,
                op,
                name,
                shown,
                whole,
                since,
            } => {
                self.close_answer();
                self.running.push(((call, depth), self.kept.len(), since));
                self.add_tool((call, depth), op, name, shown, whole);
            }
            Update::ToolEnd { call, end } => {
                let found = self.running.iter().rposition(|(k, ..)| *k == (call, depth));
                if let Some(found) = found {
                    let (_, at, _) = self.running.remove(found);
                    self.end_tool(at, Ok(end));
                }
            }
            Update::Changed { path, kind } => self.changed(path, kind),
            Update::Filled { filled, skill } => self.fill(filled, skill),
            Update::Note(line) => {
                self.close_answer();
                self.add(|id| Block::Note { id, depth, line });
            }
            Update::Error(line, action) => {
                self.close_answer();
                self.add(|id| Block::Error {
                    id,
                    depth,
                    line,
                    action,
                });
            }
            // 하위의 하위는 없다.
            Update::Task { inner, .. } if depth == 0 => self.update(*inner, 1),
            Update::Undone { redo, files, text } => self.add(|id| Block::Undone {
                id,
                redo,
                files,
                text,
            }),
            // 하위 에이전트의 목록은 이 대화의 것이 아니다.
            Update::Task { .. } | Update::Todo(_) => {}
        }
    }

    /// 마지막 질문에 붙인다.
    fn fill(&mut self, now: Option<String>, id: Option<String>) {
        let asked = self.kept.iter_mut().rev().find_map(|k| match &mut k.block {
            Block::Question { filled, skill, .. } => Some((filled, skill, &mut k.seq)),
            _ => None,
        });
        if let Some((filled, skill, seq)) = asked {
            (*filled, *skill) = (now, id);
            self.seq += 1;
            *seq = self.seq;
        }
    }

    fn answer(&mut self, text: &str) {
        if let Some(Kept {
            block: Block::Answer {
                open: true, parts, ..
            },
            seq,
            raw,
            ..
        }) = self.kept.last_mut()
        {
            raw.push_str(text);
            *parts = blocks::split(raw);
            self.seq += 1;
            *seq = self.seq;
            return;
        }
        let parts = blocks::split(text);
        self.add(|id| Block::Answer {
            id,
            open: true,
            parts,
        });
        if let Some(k) = self.kept.last_mut() {
            text.clone_into(&mut k.raw);
        }
    }

    /// 차례가 끝났다. 정상으로 끝났으면 그 답의 글이 다른 화면에도 나가고, 아니면 어떻게 끝났는지만 나간다 — 반쯤 온 비밀은 비밀로 보이지 않는다.
    fn turn_over(&mut self, over: Over) {
        for k in &mut self.kept {
            if k.over.is_none() && matches!(k.block, Block::Answer { .. }) {
                k.over = Some((over, self.seq));
            }
        }
    }

    fn past_answer(&mut self, text: &str, over: Over) {
        self.answer(text);
        self.close_answer();
        self.turn_over(over);
    }

    /// 조각 `id` 가 답이면 그 차례의 끝.
    pub(crate) fn over(&self, id: u64) -> Option<Over> {
        let at = self.kept.binary_search_by_key(&id, |k| k.block.id()).ok()?;
        Some(self.kept.get(at)?.over?.0)
    }

    /// 정상으로 끝난 차례의 답 — 번호와 나누기 전 글을 차례마다 모은다. 조각 `from` 이 든 차례부터다.
    pub(crate) fn told(&self, from: u64) -> Vec<Vec<(u64, &str)>> {
        let is_question = |k: &Kept| matches!(k.block, Block::Question { .. });
        let at = self.kept.partition_point(|k| k.block.id() <= from);
        let (before, _) = self.kept.split_at(at);
        let start = before.iter().rposition(is_question).unwrap_or(0);
        let mut turns = vec![vec![]];
        for k in self.kept.iter().skip(start) {
            if is_question(k) {
                turns.push(vec![]);
            } else if matches!(k.over, Some((Over::Done, _)))
                && let Some(turn) = turns.last_mut()
            {
                turn.push((k.block.id(), k.raw.as_str()));
            }
        }
        turns
    }

    /// 파일마다 한 줄로 모은다. 질문이 끝날 때 보인다.
    fn changed(&mut self, path: String, kind: ChangeKind) {
        let at = self.files.iter().position(|f| f.path == path);
        let at = at.unwrap_or_else(|| {
            self.files.push(FileChange {
                path,
                added: 0,
                removed: 0,
                new: false,
                deleted: false,
            });
            self.files.len() - 1
        });
        let Some(file) = self.files.get_mut(at) else {
            return;
        };
        match kind {
            ChangeKind::New { lines } => {
                file.new = true;
                file.deleted = false;
                file.added = file.added.saturating_add(lines);
            }
            ChangeKind::Edit { added, removed } => {
                file.added = file.added.saturating_add(added);
                file.removed = file.removed.saturating_add(removed);
            }
            ChangeKind::Delete | ChangeKind::Unlink => file.deleted = true,
        }
    }

    /// 상태를 바꾸는 유일한 길 — 밖에서 할 일을 돌려준다. 지금 상태에 맞지 않는 사건은 아무것도 바꾸지 않는다.
    pub fn step(&mut self, input: In) -> Vec<Out> {
        use State::{Asking, Idle, None, Opening, Running, Stopping};
        match (self.state, input) {
            (None | Idle, In::Open) => {
                self.kept.clear();
                self.heard = 0;
                self.files.clear();
                self.running.clear();
                self.head = Option::None;
                self.used = 0;
                self.servers.clear();
                self.todos.clear();
                self.ended = Option::None;
                self.enter(Opening);
                self.cleared = self.seq;
                self.listed = self.seq;
                vec![Out::EngineOpen]
            }
            (Opening, In::Past(said, end, ended)) => {
                self.ended = ended;
                for s in said {
                    match s {
                        Said::Question {
                            text,
                            filled,
                            skill,
                        } => self.add(|id| Block::Question {
                            id,
                            text,
                            filled,
                            skill,
                        }),
                        Said::Answer(text, end) => self.past_answer(&text, Over::past(end)),
                        Said::Tool {
                            call,
                            depth,
                            op,
                            name,
                            shown,
                            whole,
                            end,
                        } => {
                            self.add_tool((call, depth), op, name, shown, whole);
                            self.end_tool(self.kept.len() - 1, end);
                        }
                    }
                }
                self.add(|id| Block::Note {
                    id,
                    depth: 0,
                    line: end.into(),
                });
                vec![]
            }
            (Opening, In::Opened(head)) => {
                self.head = Some(head);
                self.enter(Idle);
                self.opened = self.seq;
                self.withdraw()
            }
            (Opening, In::Failed(line)) => {
                self.enter(None);
                self.add(|id| Block::Error {
                    id,
                    depth: 0,
                    line,
                    action: Some(Action::Connect),
                });
                self.withdraw()
            }
            // 멈춘 준비가 끝났다. 멈출 때 바로 닫으면 늦게 온 `Opened` 가 다음 대화의 것이 된다.
            (Stopping, In::Opened(_) | In::Failed(_)) if self.head.is_none() => {
                self.enter(None);
                vec![]
            }
            (Idle, In::Send(text)) if !text.trim().is_empty() && text.len() <= SEND_MAX => {
                self.files.clear();
                self.undoing = false;
                self.ended = Option::None;
                self.enter(Running);
                self.add(|id| Block::Question {
                    id,
                    text: text.clone(),
                    filled: Option::None,
                    skill: Option::None,
                });
                vec![Out::EngineSend(text)]
            }
            (Idle, In::Undo(redo)) => {
                self.undoing = true;
                self.enter(Running);
                vec![Out::EngineUndo(redo)]
            }
            (_, In::Send(_) | In::Undo(_)) => vec![Out::Rejected],
            // 이어 연 대화의 목록은 쉬는 동안에 온다.
            (Idle | Running | Asking | Stopping, In::Update(Update::Todo(todos))) => {
                self.seq += 1;
                self.listed = self.seq;
                self.todos = todos;
                vec![]
            }
            // 이어 연 대화가 이미 쓴 만큼은 쉬는 때에 온다.
            (Idle, In::Update(update @ (Update::Used(_) | Update::Servers(_))))
            // 열지 못했어도 앞 세션의 서버는 꺼졌다.
            | (None | Idle, In::Update(update @ Update::ServersGone(_)))
            | (Running | Asking, In::Update(update)) => {
                self.update(update, 0);
                vec![]
            }
            (Stopping, In::Update(update)) if happened(&update) => {
                self.update(update, 0);
                vec![]
            }
            // 묻는 동안에도 준비 중이다.
            (Opening, In::Ask(n)) => {
                self.waiting.push(n);
                self.seq += 1;
                vec![]
            }
            (Opening, In::Answered(n) | In::Withdrawn(n)) => {
                self.waiting.retain(|w| *w != n);
                self.seq += 1;
                vec![]
            }
            (Running | Asking, In::Ask(n)) => {
                self.waiting.push(n);
                self.enter(Asking);
                vec![]
            }
            (Asking, In::Answered(n) | In::Withdrawn(n)) if self.waiting.contains(&n) => {
                self.waiting.retain(|w| *w != n);
                self.enter(if self.waiting.is_empty() {
                    Running
                } else {
                    Asking
                });
                vec![]
            }
            (Opening | Running | Asking, In::Stop) => {
                self.close_answer();
                self.waiting.clear();
                self.enter(Stopping);
                vec![Out::EngineStop, Out::WithdrawAll]
            }
            (None | Idle | Stopping, In::Ask(n)) => vec![Out::Refuse(n)],
            (
                Running | Asking | Stopping,
                In::Done {
                    end,
                    ran_command,
                    whole,
                    said,
                },
            ) if self.head.is_some() => {
                let heard = std::mem::take(&mut self.heard) == said;
                // 멈춤을 누른 뒤에 온 글은 버렸다. 그사이에 정상으로 끝났어도 이 조각은 그 답이 아니다.
                let over = match self.state {
                    Stopping => Over::Stopped,
                    _ => Over::of(end, whole, heard),
                };
                self.settle(match end {
                    Finished::Stopped => ToolState::Stopped,
                    _ => ToolState::Failed,
                });
                self.finish(end);
                self.enter(Idle);
                self.turn_over(over);
                self.show_changed(ran_command);
                let mut out = self.withdraw();
                out.push(Out::Ended {
                    ok: end != Finished::Failed,
                });
                out
            }
            (Opening | Running | Asking | Stopping, In::Closed) => {
                self.settle(ToolState::Failed);
                self.servers.clear();
                if self.head.is_some() {
                    self.finish(Finished::Failed);
                }
                self.turn_over(Over::Failed);
                self.enter(None);
                // 명령을 실행했는지 듣지 못했다 — 실행했다고 본다.
                self.show_changed(true);
                // 까닭의 글은 밖에서 화면의 언어로 넣는다.
                self.add(|id| Block::Error {
                    id,
                    depth: 0,
                    line: Line::default(),
                    action: Some(Action::New),
                });
                self.withdraw()
            }
            (Idle, In::Closed) => {
                self.servers.clear();
                self.enter(None);
                vec![]
            }
            _ => vec![],
        }
    }

    fn finish(&mut self, end: Finished) {
        if !std::mem::take(&mut self.undoing) {
            self.ended = Some(end);
        }
    }

    /// 마지막으로 맡긴 일의 끝 — 쉬고 있을 때만 말한다.
    pub fn ended(&self) -> Option<Finished> {
        let rests = matches!(self.state, State::Idle | State::None);
        self.ended.filter(|_| rests)
    }

    /// 질문과 상관없는 알림을 대화에 남긴다. 상태는 그대로다. 바로 앞의 것과 같으면 되풀이하지 않는다.
    pub fn remark(&mut self, text: &str) {
        let last = self.view(0).blocks.pop();
        if !matches!(last, Some(Block::Note { line, .. }) if line.text == text) {
            self.update(Update::Note(text.into()), 0);
        }
    }

    /// `since` 뒤로 바뀐 것. 화면은 가진 조각 가운데 번호가 `from` 이상인 것을 버리고 `blocks` 를 잇는다.
    pub fn view(&self, since: u64) -> View {
        self.view_of(since, |k| k.seq > since)
    }

    /// 다른 화면의 것 — 차례가 끝난 답도 바뀐 것이다.
    pub(crate) fn away_view(&self, since: u64) -> View {
        self.view_of(since, |k| k.seq.max(k.over.map_or(0, |(_, at)| at)) > since)
    }

    fn view_of(&self, since: u64, is_new: impl Fn(&Kept) -> bool) -> View {
        let window = self.kept.len().saturating_sub(WINDOW);
        let first = self.kept.iter().position(is_new).unwrap_or(self.kept.len());
        let start = first.max(window);
        let from = if since > 0 && (since < self.cleared || first < window) {
            // 앞 대화를 보고 있거나 사이가 창을 벗어나 다 줄 수 없다 — 가진 것을 모두 버리게 한다.
            1
        } else {
            self.kept.get(start).map_or(self.next_id, |k| k.block.id())
        };
        View {
            seq: self.seq,
            state: self.state,
            waits: self.state == State::Opening && !self.waiting.is_empty(),
            head: self.head.clone(),
            used: self.used,
            from,
            blocks: self.blocks(start, self.kept.len()),
            running: self.now(),
            servers: self.servers.clone(),
            todos: (since == 0 || self.listed > since).then(|| self.todos.clone()),
            called: (self.head.as_ref())
                .filter(|_| since < self.opened)
                .map(|h| h.called.list.to_vec()),
            live: self.live(),
            setup: None,
            update: None,
            ended: self.ended(),
        }
    }

    fn live(&self) -> Option<Live> {
        let id = self.session().filter(|_| self.state != State::None)?;
        Some(Live {
            id: id.to_owned(),
            state: self.state,
        })
    }

    /// 마지막 질문에서 바뀐 파일의 수 — 도는 동안에는 지금까지다. 되돌렸으면 0, 다시 했으면 그 파일들이다.
    pub fn changed_files(&self) -> usize {
        if !self.files.is_empty() {
            return self.files.len();
        }
        let last = self.kept.iter().rev().find_map(|k| match &k.block {
            Block::Changed { files, .. } => Some(files.len()),
            Block::Undone { redo, files, .. } => Some(if *redo { files.len() } else { 0 }),
            Block::Question { .. } => Some(0),
            Block::Answer { .. }
            | Block::Tool { .. }
            | Block::Note { .. }
            | Block::Error { .. } => None,
        });
        last.unwrap_or(0)
    }

    pub fn head(&self) -> Option<&Head> {
        self.head.as_ref()
    }

    pub fn todos(&self) -> &[Todo] {
        &self.todos
    }

    /// `before` 앞의 한 쪽. 없으면 맨 끝의 것이다. 나누는 크기는 [`view`](Self::view)·[`more`](Self::more) 와 같다.
    pub fn leaf(&self, before: Option<u64>) -> Leaf {
        let blocks = match before {
            Some(n) => self.more(n),
            None => self.view(0).blocks,
        };
        let first = self.kept.first().map(|k| k.block.id());
        Leaf {
            more: blocks.first().is_some_and(|b| Some(b.id()) != first),
            blocks,
        }
    }

    fn now(&self) -> Vec<Now> {
        let one = |&(_, at, since): &(_, usize, u64)| match &self.kept.get(at)?.block {
            Block::Tool {
                id, op, name, mcp, ..
            } => Some(Now {
                id: *id,
                op: *op,
                name: name.clone(),
                mcp: mcp.clone(),
                since,
            }),
            _ => None,
        };
        self.running.iter().filter_map(one).collect()
    }

    /// 번호가 `before` 보다 작은 것 가운데 가장 새 것부터 [`MORE`] 개까지, 옛 것이 앞에 온다.
    pub fn more(&self, before: u64) -> Vec<Block> {
        let end = self.kept.partition_point(|k| k.block.id() < before);
        self.blocks(end.saturating_sub(MORE), end)
    }

    fn blocks(&self, start: usize, end: usize) -> Vec<Block> {
        let some = self.kept.get(start..end).unwrap_or_default();
        some.iter().map(|k| k.block.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::super::blocks::Run;
    use super::*;

    fn head() -> Head {
        Head {
            folder: "~/work".into(),
            name: "w".into(),
            short: "~/w".into(),
            branch: None,
            sandbox: Sandbox::On,
            tools: Count::default(),
            provider: "p".into(),
            host: "local".into(),
            link: Link::Unknown,
            model: "m".into(),
            context: 1000,
            lines: vec![],
            id: Some("s".into()),
            called: CalledNames::default(),
        }
    }
    fn question(text: &str) -> Said {
        Said::Question {
            text: text.into(),
            filled: None,
            skill: None,
        }
    }
    fn idle() -> Model {
        let mut m = Model::new();
        assert_eq!(m.step(In::Open), [Out::EngineOpen]);
        assert_eq!(m.step(In::Opened(head())), []);
        m
    }
    fn asked() -> Model {
        let mut m = idle();
        assert_eq!(
            m.step(In::Send("안녕".into())),
            [Out::EngineSend("안녕".into())]
        );
        m
    }
    fn up(m: &mut Model, u: Update) {
        assert_eq!(m.step(In::Update(u)), []);
    }
    fn text(s: &str) -> Update {
        Update::Text(s.into())
    }
    fn note(s: &str) -> Update {
        Update::Note(s.into())
    }
    fn start(call: u64) -> Update {
        Update::ToolStart {
            call,
            op: Op::Edit,
            name: "write".into(),
            shown: "a.txt".into(),
            whole: String::new(),
            since: 7,
        }
    }
    fn end(call: u64, ok: bool) -> Update {
        Update::ToolEnd {
            call,
            end: Ended {
                state: match ok {
                    true => ToolState::Done,
                    false => ToolState::Failed,
                },
                result: "고쳤습니다(+1 −0)".into(),
                ..Ended::default()
            },
        }
    }
    fn task(inner: Update) -> Update {
        Update::Task {
            name: "찾기".into(),
            inner: Box::new(inner),
        }
    }
    fn changed(path: &str, kind: ChangeKind) -> Update {
        Update::Changed {
            path: path.into(),
            kind,
        }
    }
    fn done(ok: bool) -> In {
        In::Done {
            end: match ok {
                true => Finished::Done,
                false => Finished::Failed,
            },
            ran_command: true,
            whole: Whole::Yes,
            said: 0,
        }
    }
    fn answer(id: u64, open: bool, s: &str) -> Block {
        let runs = vec![Run {
            s: s.into(),
            bold: false,
            code: false,
        }];
        Block::Answer {
            id,
            open,
            parts: vec![Part::P { runs }],
        }
    }
    fn tool(id: u64, depth: u8, result: Option<&str>, state: ToolState) -> Block {
        Block::Tool {
            id,
            depth,
            name: "write".into(),
            shown: "a.txt".into(),
            result: result.map(Into::into),
            count: None,
            state,
            op: Op::Edit,
            mcp: None,
            ms: None,
            code: None,
            change: None,
            detail: false,
            call: 0,
            whole: String::new(),
        }
    }
    /// 호출의 번호는 따로 본다.
    fn blocks(m: &Model) -> Vec<Block> {
        let mut all = m.view(0).blocks;
        for b in &mut all {
            if let Block::Tool { call, .. } = b {
                *call = 0;
            }
        }
        all
    }
    const RESULT: Option<&str> = Some("고쳤습니다(+1 −0)");

    /// 채운 글은 보낸 질문에 붙고, 이어 연 대화의 것과 같다. 도는 것이 없으면 버린다.
    #[test]
    fn what_was_filled_is_kept_with_the_question() {
        let filled = || {
            In::Update(Update::Filled {
                filled: Some("채운 글".into()),
                skill: Some("deep".into()),
            })
        };
        let mut m = idle();
        m.step(In::Send("/deep".into()));
        m.step(In::Update(Update::Note("알림".into())));
        let seq = m.view(0).seq;
        m.step(filled());
        let asked = |b: &Block| {
            matches!(b, Block::Question { text, filled: Some(f), skill: Some(s), .. }
                if text == "/deep" && f == "채운 글" && s == "deep")
        };
        assert!(asked(&m.view(seq).blocks[0]), "{:?}", m.view(seq).blocks);
        let past = Model::of_past(vec![Said::Question {
            text: "/deep".into(),
            filled: Some("채운 글".into()),
            skill: Some("deep".into()),
        }]);
        assert!(asked(&past.view(0).blocks[0]));

        m.step(In::Stop);
        let seq = m.view(0).seq;
        m.step(filled());
        assert_eq!(m.view(0).seq, seq);
        let plain = serde_json::to_value(&idle_asked().view(0).blocks[0]).unwrap();
        assert!(plain.get("filled").is_none() && plain.get("skill").is_none());
    }

    fn idle_asked() -> Model {
        let mut m = idle();
        m.step(In::Send("그냥".into()));
        m
    }

    /// 이름의 목록은 세션이 열린 뒤 처음 볼 때만 싣는다 — 답이 흐르는 동안 되풀이하지 않는다.
    #[test]
    fn the_names_are_given_once_after_opening() {
        let mut m = Model::new();
        m.step(In::Open);
        let opening = m.view(0);
        assert_eq!(opening.called, None);
        let name = CalledName {
            name: "look".into(),
            description: String::new(),
            from: "mine",
            kind: "command",
            read_only: false,
            direct: false,
        };
        m.step(In::Opened(Head {
            called: CalledNames {
                list: [name.clone()].into(),
                hidden: false,
            },
            ..head()
        }));
        let v = m.view(opening.seq);
        assert_eq!(v.called, Some(vec![name]));
        assert!(
            serde_json::to_value(&v).unwrap()["head"]
                .get("called")
                .is_none()
        );
        m.step(In::Send("안녕".into()));
        assert_eq!(m.view(v.seq).called, None);
        // 창을 다시 열면 처음부터 본다.
        assert!(m.view(0).called.is_some());
    }

    #[test]
    fn opens_and_sends() {
        let mut m = Model::new();
        assert_eq!((m.state(), m.view(0).from), (State::None, 1));
        assert_eq!(m.step(In::Open), [Out::EngineOpen]);
        assert_eq!(m.state(), State::Opening);
        m.step(In::Opened(head()));
        assert_eq!((m.state(), m.view(0).head), (State::Idle, Some(head())));

        let seq = m.view(0).seq;
        for bad in ["  \n".to_owned(), "a".repeat(SEND_MAX + 1)] {
            assert_eq!(m.step(In::Send(bad)), [Out::Rejected]);
        }
        assert_eq!(m.view(0).seq, seq);
        assert_eq!(
            m.step(In::Send("안녕".into())),
            [Out::EngineSend("안녕".into())]
        );
        assert_eq!(m.step(In::Send("또".into())), [Out::Rejected]);
        assert_eq!(m.state(), State::Running);
        assert_eq!(
            blocks(&m),
            [Block::Question {
                id: 1,
                text: "안녕".into(),
                filled: None,
                skill: None,
            }]
        );
    }

    #[test]
    fn an_answer_grows_until_something_follows_it() {
        let mut m = asked();
        up(&mut m, text("가"));
        let seq = m.view(0).seq;
        up(&mut m, text("나"));
        let v = m.view(seq);
        assert_eq!((v.from, v.blocks), (2, vec![answer(2, true, "가나")]));

        up(&mut m, start(7));
        assert_eq!(
            blocks(&m)[1..],
            [
                answer(2, false, "가나"),
                tool(3, 0, None, ToolState::Running)
            ]
        );
        up(&mut m, end(7, true));
        assert_eq!(blocks(&m)[2], tool(3, 0, RESULT, ToolState::Done));
        let seq = m.view(0).seq;
        up(&mut m, end(99, true));
        up(&mut m, end(7, false));
        up(&mut m, Update::TurnEnd);
        assert_eq!(m.view(0).seq, seq);

        // 사이에 다른 것이 끼면 새 답이다.
        up(&mut m, text("다"));
        up(&mut m, note("알림"));
        up(&mut m, text("라"));
        up(&mut m, Update::TurnEnd);
        up(&mut m, text("마"));
        let all = blocks(&m);
        assert_eq!(all[3], answer(4, false, "다"));
        assert_eq!(all[5..], [answer(6, false, "라"), answer(7, true, "마")]);
        up(&mut m, Update::Used(12));
        let v = m.view(m.view(0).seq - 1);
        assert_eq!((v.used, v.from, v.blocks), (12, 8, vec![]));
    }

    #[test]
    fn asking_waits_for_every_answer() {
        let mut m = asked();
        m.step(In::Ask(5));
        m.step(In::Ask(6));
        let seq = m.view(0).seq;
        m.step(In::Answered(9));
        assert_eq!((m.state(), m.view(0).seq), (State::Asking, seq));
        m.step(In::Answered(5));
        assert_eq!(m.state(), State::Asking);
        m.step(In::Withdrawn(6));
        assert_eq!(m.state(), State::Running);
    }

    #[test]
    fn stopping_drops_what_comes_late() {
        let mut m = asked();
        up(&mut m, start(1));
        up(&mut m, text("가"));
        m.step(In::Ask(5));
        assert_eq!(m.step(In::Stop), [Out::EngineStop, Out::WithdrawAll]);
        assert_eq!(blocks(&m)[2], answer(3, false, "가"));
        let seq = m.view(0).seq;
        for late in [text("늦은 글"), start(2), note("n"), Update::Used(9)] {
            up(&mut m, late.clone());
            up(&mut m, task(late));
        }
        up(&mut m, end(2, true));
        assert_eq!(m.step(In::Ask(9)), [Out::Refuse(9)]);
        assert_eq!(m.step(In::Stop), []);
        assert_eq!((m.state(), m.view(0).seq), (State::Stopping, seq));
        assert_eq!(m.step(done(false)), [Out::Ended { ok: false }]);
        assert_eq!(m.state(), State::Idle);
        // 끝난 도구가 도는 것으로 남지 않는다.
        assert_eq!(blocks(&m)[1], tool(2, 0, None, ToolState::Failed));
    }

    /// 떠 있는 서버는 지금 것만 있고, 없으면 자리째 없다. 앞 세션과 함께 꺼진 것은 열지 못한 뒤에도 말한다.
    #[test]
    fn servers_belong_to_the_session_that_started_them() {
        let now = |m: &Model| {
            serde_json::to_value(m.view(0))
                .unwrap()
                .get("servers")
                .cloned()
        };
        let web = || Update::Servers(vec!["web".into()]);
        let mut m = asked();
        assert_eq!(now(&m), None);
        let seq = m.view(0).seq;
        up(&mut m, web());
        assert!(m.view(0).seq > seq);
        assert_eq!(now(&m), Some(serde_json::json!(["web"])));
        // 멈추는 동안과 쉬는 동안에 온 것도 듣는다.
        m.step(In::Stop);
        up(&mut m, Update::Servers(vec![]));
        assert_eq!(now(&m), None);
        m.step(done(false));
        up(&mut m, web());
        assert_eq!(now(&m), Some(serde_json::json!(["web"])));

        m.step(In::Open);
        assert_eq!(now(&m), None);
        m.step(In::Failed("까닭".into()));
        up(&mut m, Update::ServersGone("껐습니다".into()));
        let last = blocks(&m).pop();
        assert!(matches!(last, Some(Block::Note { line, .. }) if line.text == "껐습니다"));

        for idle in [false, true] {
            let mut m = asked();
            if idle {
                m.step(done(false));
            }
            up(&mut m, web());
            m.step(In::Closed);
            assert_eq!(now(&m), None);
        }
    }

    /// 화면과 정한 모양 — 가지가 없으면 자리째 없다. 멈춘 질문의 명령이 바꾼 가지도 보인다.
    #[test]
    fn the_head_tells_the_branch_of_now() {
        let mut m = asked();
        let now = |m: &Model| serde_json::to_value(m.view(0).head).unwrap();
        let shown = now(&m);
        assert_eq!(
            (&shown["name"], &shown["short"], &shown["sandbox"]),
            (&"w".into(), &"~/w".into(), &"on".into())
        );
        assert!(shown.get("branch").is_none());
        let live = |m: &Model| {
            serde_json::to_value(m.view(0))
                .unwrap()
                .get("live")
                .cloned()
        };
        assert_eq!(live(&Model::new()), None);
        assert_eq!(
            live(&m).unwrap(),
            serde_json::json!({"id": "s", "state": "running"})
        );
        up(&mut m, Update::Branch(Some("topic/x".into())));
        assert_eq!(now(&m)["branch"], "topic/x");
        m.step(In::Stop);
        up(&mut m, Update::Branch(None));
        assert!(now(&m).get("branch").is_none());
        // MCP 서버의 수도 머리에 실려 간다. 바뀌면 화면이 다시 가져갈 번호가 오른다.
        let before = m.view(0).seq;
        up(&mut m, Update::Tools(Count { on: 2, bad: 1 }));
        assert_eq!(now(&m)["tools"], serde_json::json!({"on": 2, "bad": 1}));
        assert!(m.view(0).seq > before);
        for (s, word) in [(Sandbox::Off, "off"), (Sandbox::None, "none")] {
            assert_eq!(serde_json::to_value(s).unwrap(), word);
        }
    }

    /// 화면이 앞의 조각을 버렸어도 무엇이 도는지 안다.
    #[test]
    fn what_runs_now_is_told_apart_from_the_blocks() {
        let mut m = asked();
        let mcp = |call, since| Update::ToolStart {
            call,
            op: Op::Mcp,
            name: "notes__find__all".into(),
            shown: String::new(),
            whole: String::new(),
            since,
        };
        let inner = |u| Update::Task {
            name: "look".into(),
            inner: Box::new(u),
        };
        let now = |m: &Model| serde_json::to_value(m.view(m.view(0).seq).running).unwrap();
        up(&mut m, start(1));
        up(&mut m, inner(mcp(2, 9)));
        let names = serde_json::json!({"server": "notes", "tool": "find__all"});
        let (first, second) = (m.view(0).running[0].id, m.view(0).running[1].id);
        assert_eq!(
            now(&m),
            serde_json::json!([
                {"id": first, "op": "edit", "name": "write", "since": 7},
                {"id": second, "op": "mcp", "name": "notes__find__all", "mcp": names, "since": 9},
            ])
        );
        let block = serde_json::to_value(m.view(0).blocks).unwrap();
        let row = |id: u64| {
            let all = block.as_array().unwrap();
            all.iter().find(|b| b["id"] == id).unwrap().clone()
        };
        assert_eq!(row(second)["mcp"], names);
        assert!(row(first).get("mcp").is_none());
        up(&mut m, inner(end(2, true)));
        assert_eq!(now(&m).as_array().unwrap().len(), 1);
        // 끝을 듣지 못한 것도 질문과 함께 끝난다.
        m.step(In::Stop);
        m.step(In::Done {
            end: Finished::Stopped,
            ran_command: false,
            whole: Whole::Yes,
            said: 0,
        });
        assert_eq!(now(&m), serde_json::json!([]));
    }

    /// 맡긴 일의 끝은 쉬고 있을 때만 말하고, 되돌리기는 그것을 바꾸지 않는다.
    #[test]
    fn how_the_last_question_ended_is_told() {
        let end = |end| In::Done {
            end,
            ran_command: false,
            whole: Whole::Yes,
            said: 0,
        };
        let told = |m: &Model| {
            serde_json::to_value(m.view(0))
                .unwrap()
                .get("ended")
                .cloned()
        };
        for (how, word) in [
            (Finished::Done, "done"),
            (Finished::Stopped, "stopped"),
            (Finished::Refused, "refused"),
            (Finished::Failed, "failed"),
        ] {
            let mut m = asked();
            assert_eq!(told(&m), None);
            m.step(end(how));
            assert_eq!(told(&m), Some(word.into()));
            for undone in [Finished::Done, Finished::Stopped, Finished::Failed] {
                m.step(In::Undo(false));
                assert_eq!(told(&m), None);
                m.step(end(undone));
                assert_eq!(told(&m), Some(word.into()));
            }
            // 되돌리다 엔진이 죽어도 맡긴 일의 끝은 그대로다.
            m.step(In::Undo(false));
            m.step(In::Closed);
            assert_eq!(told(&m), Some(word.into()));
            m.step(In::Open);
            assert_eq!(told(&m), None);
            m.step(In::Past(vec![], String::new(), Some(how)));
            m.step(In::Opened(head()));
            assert_eq!(told(&m), Some(word.into()));
            m.step(In::Send("또".into()));
            assert_eq!(told(&m), None);
            m.step(In::Closed);
            assert_eq!(told(&m), Some("failed".into()));
        }
    }

    /// 끝을 듣지 못한 도구는 멈췄으면 멈춘 것이고, 엔진이 죽었으면 실패다.
    #[test]
    fn a_tool_that_was_stopped_did_not_fail() {
        for (last, want) in [
            (
                In::Done {
                    end: Finished::Stopped,
                    ran_command: false,
                    whole: Whole::Yes,
                    said: 0,
                },
                ToolState::Stopped,
            ),
            (In::Closed, ToolState::Failed),
        ] {
            let mut m = asked();
            up(&mut m, start(1));
            m.step(In::Stop);
            m.step(last);
            assert_eq!(blocks(&m)[1], tool(2, 0, None, want));
        }
        let words = [ToolState::Denied, ToolState::Stopped, ToolState::Unknown];
        assert_eq!(
            serde_json::to_value(words).unwrap(),
            serde_json::json!(["denied", "stopped", "unknown"])
        );
    }

    /// 열지 않은 대화의 번호는 열린 대화의 것과 겹치지 않는다.
    #[test]
    fn a_stored_row_has_a_number_of_its_own() {
        let m = Model::of_past(vec![question("하나")]);
        assert!(m.view(0).blocks.iter().all(|b| b.id() >= STORED));
        assert!(asked().view(0).blocks.iter().all(|b| b.id() < STORED));
    }

    /// 멈춘 질문의 요청이 알려 준 연결도 보인다.
    #[test]
    fn the_head_tells_the_link_of_now() {
        let mut m = asked();
        let now = |m: &Model| serde_json::to_value(m.view(0).head).unwrap();
        assert_eq!(
            (&now(&m)["host"], &now(&m)["link"]),
            (&"local".into(), &"unknown".into())
        );
        for (link, word) in [(Link::Ok, "ok"), (Link::Refused, "refused")] {
            up(&mut m, Update::Link(link));
            assert_eq!(now(&m)["link"], word);
        }
        m.step(In::Stop);
        up(&mut m, Update::Link(Link::Down));
        assert_eq!(now(&m)["link"], "down");
    }

    /// 이미 일어난 일은 멈춘 뒤에 와도 보인다 — 바뀐 파일이 목록에서 빠지거나 끝난 도구가 실패로 보이지 않는다.
    #[test]
    fn what_already_happened_counts_after_stopping() {
        let mut m = asked();
        for u in [start(1), start(2), task(start(1))] {
            up(&mut m, u);
        }
        up(&mut m, changed("a", ChangeKind::Delete));
        m.step(In::Stop);
        up(&mut m, changed("b", ChangeKind::New { lines: 1 }));
        up(&mut m, task(changed("c", ChangeKind::Delete)));
        let seq = m.view(0).seq;
        up(&mut m, end(1, true));
        assert_eq!(m.view(0).seq, seq + 1);
        up(&mut m, task(end(1, false)));
        assert_eq!(m.step(done(false)), [Out::Ended { ok: false }]);
        let all = blocks(&m);
        assert_eq!(
            all[1..4],
            [
                tool(2, 0, RESULT, ToolState::Done),
                tool(3, 0, None, ToolState::Failed),
                tool(4, 1, RESULT, ToolState::Failed),
            ]
        );
        let Block::Changed { files, .. } = &all[4] else {
            panic!("{all:?}");
        };
        let paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["a", "b", "c"]);
    }

    #[test]
    fn files_are_shown_even_if_the_engine_dies() {
        for stop in [false, true] {
            let mut m = asked();
            up(&mut m, changed("a", ChangeKind::Delete));
            if stop {
                m.step(In::Stop);
            }
            m.step(In::Closed);
            let all = blocks(&m);
            assert!(
                matches!(
                    &all[1..],
                    [Block::Changed { files, commands: true, .. }, Block::Error { .. }] if files.len() == 1
                ),
                "{all:?}"
            );
        }
    }

    /// 물음이 떠 있는 채 그 일이 끝나면 거둔다. 받을 수 없는 물음에는 거부로 답한다.
    #[test]
    fn no_question_is_left_up() {
        let mut m = asked();
        m.step(In::Ask(5));
        assert_eq!(
            m.step(done(true)),
            [Out::WithdrawAll, Out::Ended { ok: true }]
        );
        assert_eq!(m.step(In::Ask(6)), [Out::Refuse(6)]);
        assert_eq!(Model::new().step(In::Ask(6)), [Out::Refuse(6)]);
        for last in [In::Opened(head()), In::Failed("x".into()), In::Closed] {
            for answered in [false, true] {
                let mut m = Model::new();
                m.step(In::Open);
                assert_eq!(m.step(In::Ask(1)), []);
                if answered {
                    m.step(In::Answered(1));
                }
                let want: &[Out] = if answered { &[] } else { &[Out::WithdrawAll] };
                assert_eq!(m.step(last.clone()), want, "{last:?}");
            }
        }
    }

    /// 준비를 멈추면 엔진의 답을 기다렸다가 닫는다 — 바로 닫으면 늦게 온 `Opened` 가 다음 대화의 것이 된다.
    #[test]
    fn opening_can_be_stopped() {
        for late in [In::Opened(head()), In::Failed("멈춤".into())] {
            let mut m = Model::new();
            m.step(In::Open);
            assert_eq!(m.step(In::Stop), [Out::EngineStop, Out::WithdrawAll]);
            assert_eq!((m.step(In::Open), m.state()), (vec![], State::Stopping));
            assert_eq!(m.step(late), []);
            let v = m.view(0);
            assert_eq!((v.state, v.head, v.blocks), (State::None, None, vec![]));
            assert_eq!(m.step(In::Open), [Out::EngineOpen]);
        }
    }

    #[test]
    fn changed_files_are_summed_at_the_end() {
        let mut m = asked();
        let seq = m.view(0).seq;
        let edit = |added, removed| ChangeKind::Edit { added, removed };
        up(
            &mut m,
            changed("src/Login.tsx", ChangeKind::New { lines: 42 }),
        );
        up(&mut m, changed("src/App.tsx", edit(3, 1)));
        up(&mut m, task(changed("src/App.tsx", edit(2, 0))));
        up(&mut m, changed("old", edit(u32::MAX, 1)));
        up(&mut m, changed("old", edit(1, 0)));
        up(&mut m, changed("old", ChangeKind::Delete));
        up(&mut m, changed("back", ChangeKind::Unlink));
        up(&mut m, changed("back", ChangeKind::New { lines: 1 }));
        assert_eq!(m.view(0).seq, seq);
        m.step(done(true));
        let file = |path: &str, added, removed, new, deleted| FileChange {
            path: path.into(),
            added,
            removed,
            new,
            deleted,
        };
        assert_eq!(
            blocks(&m)[1..],
            [Block::Changed {
                id: 2,
                files: vec![
                    file("src/Login.tsx", 42, 0, true, false),
                    file("src/App.tsx", 5, 1, false, false),
                    file("old", u32::MAX, 1, false, true),
                    file("back", 1, 0, true, false),
                ],
                commands: true,
            }]
        );
        // 다음 질문의 목록은 비어서 시작한다.
        m.step(In::Send("또".into()));
        m.step(done(true));
        assert_eq!(blocks(&m).len(), 3);
    }

    #[test]
    fn the_engine_can_end_at_any_time() {
        let mut m = asked();
        up(&mut m, start(1));
        up(&mut m, text("가"));
        m.step(In::Ask(1));
        assert_eq!(m.step(In::Closed), [Out::WithdrawAll]);
        assert_eq!(m.state(), State::None);
        assert_eq!(
            blocks(&m)[1..],
            [
                tool(2, 0, None, ToolState::Failed),
                answer(3, false, "가"),
                Block::Error {
                    id: 4,
                    depth: 0,
                    line: Line::default(),
                    action: Some(Action::New),
                }
            ]
        );
        assert_eq!(asked().step(In::Closed), []);
        let mut m = idle();
        let seq = m.view(0).seq;
        assert_eq!(m.step(In::Closed), []);
        assert_eq!((m.state(), m.view(0).seq), (State::None, seq + 1));
        m.step(In::Closed);
        assert_eq!(m.view(0).seq, seq + 1);
    }

    #[test]
    fn only_the_newest_are_given() {
        let mut m = asked();
        let early = m.view(0).seq;
        for _ in 0..250 {
            up(&mut m, note("n"));
        }
        let v = m.view(0);
        assert_eq!((v.from, v.blocks.len()), (52, 200));
        assert_eq!(v.blocks[0].id(), 52);
        let ids = |b: Vec<Block>| b.iter().map(Block::id).collect::<Vec<_>>();
        assert_eq!(ids(m.more(52)), (1..=51).collect::<Vec<_>>());
        assert_eq!(ids(m.more(150)), (50..=149).collect::<Vec<_>>());
        assert!(m.more(1).is_empty());
        // 사이가 비므로 화면이 가진 것을 버리게 한다.
        let v = m.view(early);
        assert_eq!((v.from, v.blocks[0].id(), v.blocks.len()), (1, 52, 200));
        let v = m.view(m.view(0).seq - 1);
        assert_eq!((v.from, v.blocks.len()), (251, 1));
    }

    #[test]
    fn a_new_talk_replaces_the_old_one() {
        let mut m = asked();
        up(&mut m, text("가"));
        m.step(done(true));
        let old = m.view(0).seq;
        assert_eq!(m.step(In::Open), [Out::EngineOpen]);
        let v = m.view(old);
        assert_eq!((v.from, v.blocks, v.head, v.used), (1, vec![], None, 0));
        // 비운 것을 본 화면에는 새 것만 준다.
        let seq = v.seq;
        m.step(In::Opened(head()));
        m.step(In::Send("새로".into()));
        let v = m.view(seq);
        assert_eq!((v.from, v.blocks.len()), (3, 1));
    }

    /// 이어 연 대화가 이미 쓴 양은 묻기 전에 온다. 쉬는 동안의 다른 조각은 여전히 버린다.
    #[test]
    fn a_past_talk_tells_what_it_uses_before_a_question() {
        let mut m = Model::default();
        m.step(In::Open);
        m.step(In::Past(vec![question("앞")], "끝".into(), None));
        m.step(In::Opened(head()));
        let seen = m.view(0).seq;
        up(&mut m, Update::Used(12));
        let v = m.view(0);
        assert!(v.used == 12 && v.seq > seen);
        up(&mut m, text("늦은 글"));
        assert_eq!((m.view(0).seq, m.state()), (v.seq, State::Idle));
    }

    #[test]
    fn a_subagent_is_indented_and_its_calls_are_its_own() {
        let mut m = asked();
        up(&mut m, start(7));
        up(&mut m, task(start(7)));
        let seq = m.view(0).seq;
        for u in [text("x"), Update::TurnEnd, Update::Used(1), task(note("x"))] {
            up(&mut m, task(u));
        }
        assert_eq!(m.view(0).seq, seq);
        up(&mut m, end(7, true));
        up(&mut m, task(note("n")));
        assert_eq!(
            blocks(&m)[1..],
            [
                tool(2, 0, RESULT, ToolState::Done),
                tool(3, 1, None, ToolState::Running),
                Block::Note {
                    id: 4,
                    depth: 1,
                    line: "n".into()
                }
            ]
        );
        up(&mut m, task(end(7, false)));
        assert_eq!(blocks(&m)[2], tool(3, 1, RESULT, ToolState::Failed));
    }

    /// 전이 표를 그대로 옮긴 것 — 다음 상태와 돌려주는 것. `opened` 는 대화의 머리가 있는가, `asks` 는 기다리는 물음이다.
    fn table(from: State, opened: bool, asks: &mut Vec<u64>, input: &In) -> (State, Vec<Out>) {
        use State::*;
        let left = if asks.is_empty() {
            vec![]
        } else {
            vec![Out::WithdrawAll]
        };
        let (to, out) = match (from, input) {
            (State::None | Idle, In::Open) => (Opening, vec![Out::EngineOpen]),
            (Opening, In::Opened(_)) => (Idle, left),
            (Opening, In::Failed(_)) => (State::None, left),
            (Stopping, In::Opened(_) | In::Failed(_)) if !opened => (State::None, vec![]),
            (Idle, In::Send(t)) if t != " " => (Running, vec![Out::EngineSend(t.clone())]),
            (Idle, In::Undo(r)) => (Running, vec![Out::EngineUndo(*r)]),
            (s, In::Send(_) | In::Undo(_)) => (s, vec![Out::Rejected]),
            (Opening, In::Ask(n)) => {
                asks.push(*n);
                (Opening, vec![])
            }
            (Running | Asking, In::Ask(n)) => {
                asks.push(*n);
                (Asking, vec![])
            }
            (s @ (State::None | Idle | Stopping), In::Ask(n)) => (s, vec![Out::Refuse(*n)]),
            (Opening, In::Answered(n) | In::Withdrawn(n)) => {
                asks.retain(|a| a != n);
                (Opening, vec![])
            }
            (Asking, In::Answered(n) | In::Withdrawn(n)) => {
                asks.retain(|a| a != n);
                (if asks.is_empty() { Running } else { Asking }, vec![])
            }
            (Opening | Running | Asking, In::Stop) => {
                (Stopping, vec![Out::EngineStop, Out::WithdrawAll])
            }
            (Running | Asking | Stopping, In::Done { end, .. }) if opened => {
                let ok = *end != Finished::Failed;
                (Idle, [left, vec![Out::Ended { ok }]].concat())
            }
            (_, In::Closed) => (State::None, left),
            (s, _) => (s, vec![]),
        };
        if !matches!(to, Opening | Asking) {
            asks.clear();
        }
        (to, out)
    }

    /// 어느 상태에서든 셋까지의 모든 차례가 표와 같고, 상태가 바뀌면 `seq` 도 는다.
    #[test]
    fn every_order_follows_the_table() {
        let inputs = [
            In::Open,
            In::Opened(head()),
            In::Failed("x".into()),
            In::Send("a".into()),
            In::Send(" ".into()),
            In::Undo(true),
            In::Update(text("a")),
            In::Update(start(1)),
            In::Update(task(end(1, true))),
            In::Update(changed("a", ChangeKind::Delete)),
            In::Ask(1),
            In::Ask(2),
            In::Answered(1),
            In::Withdrawn(2),
            In::Stop,
            done(true),
            In::Closed,
        ];
        let begin = [
            vec![],
            vec![In::Open],
            vec![In::Open, In::Ask(1)],
            vec![In::Open, In::Stop],
            vec![In::Open, In::Opened(head())],
            vec![In::Open, In::Opened(head()), In::Send("a".into())],
            vec![
                In::Open,
                In::Opened(head()),
                In::Send("a".into()),
                In::Ask(1),
            ],
            vec![In::Open, In::Opened(head()), In::Send("a".into()), In::Stop],
        ];
        let n = inputs.len();
        for (first, order) in begin
            .iter()
            .flat_map(|b| (0..n.pow(3)).map(move |o| (b, o)))
        {
            let rest = [order / n / n, order / n % n, order % n].map(|k| inputs[k].clone());
            let (mut m, mut state, mut asks) = (Model::new(), State::None, vec![]);
            let mut opened = false;
            for input in first.iter().chain(&rest) {
                let seq = m.view(0).seq;
                let (to, out) = table(state, opened, &mut asks, input);
                assert_eq!(m.step(input.clone()), out, "{state:?} {input:?}");
                assert_eq!(m.state(), to, "{state:?} {input:?}");
                assert!(to == state || m.view(0).seq > seq, "{state:?} {input:?}");
                opened = match (state, to) {
                    (_, State::Opening) => false,
                    (State::Opening, State::Idle) => true,
                    _ => opened,
                };
                state = to;
            }
        }
    }

    #[test]
    fn json_shape() {
        let mut m = asked();
        up(&mut m, start(1));
        let v = serde_json::to_value(m.view(0)).unwrap();
        assert_eq!(v["state"], "running");
        assert_eq!(v["blocks"][0]["kind"], "question");
        assert_eq!(v["blocks"][1]["kind"], "tool");
        assert_eq!(v["blocks"][1]["state"], "running");
        assert_eq!(v["blocks"][1]["op"], "edit");
        assert_eq!(v["blocks"][1]["detail"], false);
        for key in ["ms", "code", "change", "call"] {
            assert_eq!(v["blocks"][1].get(key), None, "{key}");
        }
        let full = Ended {
            state: ToolState::Done,
            op: Some(Op::Make),
            result: String::new(),
            count: None,
            ms: Some(12),
            code: Some(0),
            change: Some(Touched {
                path: "a".into(),
                added: 1,
                removed: 0,
            }),
            detail: true,
        };
        up(&mut m, Update::ToolEnd { call: 1, end: full });
        let v = serde_json::to_value(m.view(0)).unwrap();
        let v = &v["blocks"][1];
        assert_eq!(
            (&v["op"], &v["ms"], &v["code"]),
            (&"make".into(), &12.into(), &0.into())
        );
        let change = serde_json::json!({"path": "a", "added": 1, "removed": 0});
        assert_eq!((&v["change"], &v["detail"]), (&change, &true.into()));
    }

    /// 앞의 글과 한 일은 있었던 차례로 서고, 줄마다 제 호출을 안다. 끝나기 전에 멈춘 것은 멈춘 것으로 남는다.
    #[test]
    fn what_was_done_before_comes_back_in_order() {
        let tool = |call, depth, end| Said::Tool {
            call,
            depth,
            op: Op::Cmd,
            name: "exec".into(),
            shown: "ls".into(),
            whole: String::new(),
            end,
        };
        let ok = Ended {
            state: ToolState::Done,
            code: Some(0),
            ..Ended::default()
        };
        let mut m = Model::new();
        m.step(In::Open);
        let said = vec![
            question("하나"),
            tool(1, 0, Ok(ok)),
            tool(2, 1, Err(ToolState::Stopped)),
            Said::Answer("답".into(), Some(Finish::Done(Whole::Yes))),
        ];
        m.step(In::Past(said, "여기까지".into(), None));
        m.step(In::Opened(head()));
        let v = serde_json::to_value(m.view(0)).unwrap();
        let of = |k: &str| {
            (0..5)
                .map(|n| v["blocks"][n][k].to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            of("kind")[..4],
            ["\"question\"", "\"tool\"", "\"tool\"", "\"answer\""]
        );
        assert_eq!(of("state")[1..3], ["\"done\"", "\"stopped\""]);
        assert_eq!(of("depth")[1..3], ["0", "1"]);
        assert_eq!(
            (1..=5).map(|id| m.call(id)).collect::<Vec<_>>(),
            [None, Some(1), Some(2), None, None]
        );
        // 이어 하는 질문의 도구.
        m.step(In::Send("둘".into()));
        up(&mut m, start(3));
        let last = blocks(&m).len() as u64;
        assert_eq!(m.call(last), Some(3));
    }

    #[test]
    fn todos_are_the_last_list_and_are_given_once() {
        let list = |texts: &[&str]| {
            let one = |t: &&str| Todo {
                state: TodoState::Doing,
                text: (*t).to_owned(),
            };
            texts.iter().map(one).collect::<Vec<_>>()
        };
        let todo = |texts: &[&str]| In::Update(Update::Todo(list(texts)));
        let mut m = Model::new();
        assert_eq!(m.view(0).todos, Some(vec![]));
        m.step(In::Open);
        m.step(In::Opened(head()));
        // 이어 연 대화의 것.
        m.step(todo(&["앞"]));
        let v = m.view(0);
        assert_eq!(v.todos, Some(list(&["앞"])));
        assert_eq!(m.view(v.seq).todos, None);

        m.step(In::Send("해 줘".into()));
        assert_eq!(m.view(v.seq).todos, None);
        m.step(todo(&["가", "나"]));
        let next = m.view(v.seq);
        assert_eq!(next.todos, Some(list(&["가", "나"])));
        // 목록은 조각이 아니다.
        assert_eq!(next.blocks.len(), 1);
        m.step(In::Update(Update::Task {
            name: "하위".into(),
            inner: Box::new(Update::Todo(list(&["남의 것"]))),
        }));
        assert_eq!(m.view(0).todos, Some(list(&["가", "나"])));
        // 멈춘 뒤에 와도 세션에는 적힌 것이다.
        m.step(In::Stop);
        m.step(todo(&["다"]));
        assert_eq!(m.view(next.seq).todos, Some(list(&["다"])));
        m.step(In::Done {
            end: Finished::Done,
            ran_command: false,
            whole: Whole::Yes,
            said: 0,
        });
        assert_eq!(m.view(0).todos, Some(list(&["다"])));

        let seen = m.view(0).seq;
        m.step(In::Open);
        assert_eq!(m.view(seen).todos, Some(vec![]));
        m.step(todo(&["늦은 것"]));
        assert_eq!(m.view(0).todos, Some(vec![]));
    }

    #[test]
    fn an_undo_runs_alone_and_leaves_what_it_did() {
        let mut m = asked();
        assert_eq!(m.step(In::Undo(false)), [Out::Rejected]);
        m.step(In::Update(changed("a", ChangeKind::Delete)));
        m.step(done(true));
        let before = m.view(0);
        assert_eq!(m.step(In::Undo(false)), [Out::EngineUndo(false)]);
        assert_eq!(m.step(In::Send("다음".into())), [Out::Rejected]);
        m.step(In::Ask(9));
        assert_eq!(m.state(), State::Asking);
        m.step(In::Answered(9));
        // 허락한 뒤에 멈춰도 되돌린 것은 사실이다.
        m.step(In::Stop);
        m.step(In::Update(Update::Undone {
            redo: false,
            files: vec![],
            text: None,
        }));
        m.step(done(true));
        let v = m.view(before.seq);
        assert_eq!(v.state, State::Idle);
        // 앞 질문에서 바뀐 파일을 다시 보이지 않는다.
        assert!(
            matches!(v.blocks[..], [Block::Undone { .. }]),
            "{:?}",
            v.blocks
        );
    }

    /// 차례가 끝나면 그 답이 다른 화면에만 다시 간다. 책상이 받는 것은 그대로다.
    #[test]
    fn a_finished_turn_is_told_again_only_to_other_screens() {
        let mut m = Model::new();
        m.step(In::Open);
        let said = vec![
            Said::Question {
                text: "옛".into(),
                filled: None,
                skill: None,
            },
            Said::Answer("옛 답".into(), Some(Finish::Done(Whole::Unknown))),
        ];
        m.step(In::Past(said, String::new(), None));
        m.step(In::Opened(head()));
        // 파일에 답이 온전하다는 말이 없었다.
        assert_eq!(m.told(0), [vec![], vec![]]);
        assert_eq!(m.over(2), Some(Over::Unknown));
        m.step(In::Send("질문".into()));
        let question = m.next_id - 1;
        m.step(In::Update(text("가")));
        m.step(In::Update(Update::Note("알림".into())));
        m.step(In::Update(text("나")));
        m.step(In::Update(Update::TurnEnd));
        let seen = m.view(0).seq;
        assert_eq!(m.told(question), [vec![], vec![]]);
        m.step(In::Done {
            end: Finished::Done,
            ran_command: false,
            whole: Whole::Yes,
            said: "가나".len(),
        });
        let (desk, away) = (m.view(seen), m.away_view(seen));
        assert_eq!((desk.from, desk.blocks), (question + 4, vec![]));
        assert_eq!((away.from, away.blocks.len()), (question + 1, 3));
        // 가운데부터 보아도 그 차례의 답을 모두 준다.
        let want = [vec![], vec![(question + 1, "가"), (question + 3, "나")]];
        assert_eq!(m.told(question + 3), want);
        assert_eq!(m.away_view(away.seq).blocks, []);

        // 엔진이 끝나 버린 차례의 답은 내지 않는다.
        m.step(In::Send("다시".into()));
        let question = m.next_id - 1;
        m.step(In::Update(text("다")));
        assert_eq!(m.over(question + 1), None);
        m.step(In::Closed);
        assert_eq!(m.over(question + 1), Some(Over::Failed));
        assert_eq!(m.told(question), [vec![], vec![]]);
    }

    /// 조각이 버린 글이 있으면 모델의 답이 온전해도 그 차례는 온전하지 않다. 버리는 자리마다 본다.
    #[test]
    fn a_turn_that_lost_any_text_is_not_whole() {
        let lose = |m: &mut Model, at: State| {
            m.step(In::Update(text("잃은 글")));
            assert_eq!(m.state(), at);
        };
        let turn = |m: &mut Model, end, stop: bool, said: usize| {
            m.step(In::Send("질문".into()));
            m.step(In::Update(text("앞")));
            let id = m.next_id - 1;
            if stop {
                m.step(In::Stop);
                lose(m, State::Stopping);
            }
            m.step(In::Done {
                end,
                ran_command: false,
                whole: Whole::Yes,
                said,
            });
            m.over(id).unwrap()
        };
        let (one, lost) = ("앞".len(), "잃은 글".len());
        let mut m = Model::new();
        lose(&mut m, State::None);
        m.step(In::Open);
        lose(&mut m, State::Opening);
        m.step(In::Opened(head()));
        // 여는 중에 버린 것은 엔진이 센 수에 남아 있다.
        assert_eq!(
            turn(&mut m, Finished::Done, false, one + lost),
            Over::Unknown
        );
        assert_eq!(turn(&mut m, Finished::Done, false, one), Over::Done);
        // 쉬는 중에 온 것.
        lose(&mut m, State::Idle);
        assert_eq!(
            turn(&mut m, Finished::Done, false, one + lost),
            Over::Unknown
        );
        assert_eq!(turn(&mut m, Finished::Done, false, one), Over::Done);
        // 멈추는 중에 온 것. 어떻게 끝났든, 버린 글이 없다고 해도 멈춘 차례다.
        for end in [Finished::Done, Finished::Stopped, Finished::Failed] {
            assert_eq!(turn(&mut m, end, true, one + lost), Over::Stopped);
            assert_eq!(turn(&mut m, end, true, one), Over::Stopped);
        }
        // 보냈다는 것보다 많이 받은 것도 믿지 않는다.
        assert_eq!(turn(&mut m, Finished::Done, false, 1), Over::Unknown);
        // 앞의 것은 다음 차례에 넘어가지 않는다.
        assert_eq!(turn(&mut m, Finished::Done, false, one), Over::Done);
        // 새 대화로 넘어가며 버린 것도 그렇다.
        m.step(In::Send("질문".into()));
        m.step(In::Update(text("앞")));
        m.step(In::Closed);
        m.step(In::Open);
        m.step(In::Opened(head()));
        assert_eq!(turn(&mut m, Finished::Done, false, one), Over::Done);
    }
}
