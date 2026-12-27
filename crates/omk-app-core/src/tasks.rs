//! 작업 창 — 이 계정의 최근 로컬 작업을 읽기만 한다(실행·승인·재개는 웹). 서버 값을 화면 값으로 옮길 뿐 판정하지 않고, 모르는 값은 원문을
//! 보인다. 주기적으로 묻지 않는다: 창을 열 때, 새로고침, 행 선택, 작업 끝·승인 대기 알림, 키·주소가 바뀔 때만 읽는다.

use std::time::Duration;

use omk_api::types::{Isolation, Task, TaskStep};
use omk_api::{ApiClient, ApiError, ApiKey, RequestLimits};
use serde::Serialize;

use crate::host::WORKER_THREAD;
use crate::key;
use crate::keys::Secret;
use crate::l10n::{Strings, Text};

/// 요청 전체 시간 상한.
const TIMEOUT: Duration = Duration::from_secs(20);
/// 응답 본문 상한 — 넘으면 웹에서 열라고 한다.
const BODY_MAX: usize = 16 * 1024 * 1024;
/// 스텝 내용의 표시 상한(글자) — 웹과 같다.
const DIFF_MAX: usize = 20_000;
const CONTENT_MAX: usize = 4_000;

/// 읽기 실패의 종류 — 서버의 글은 담지 않는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Auth,
    Offline,
    RateLimited,
    TooLarge,
    Decode,
    Server(u16),
    Input,
    /// 암호화 없이 이 PC 밖으로 가는 서버 — 키를 보내지 않으려고 묻지 않았다.
    Insecure,
    Internal,
}

impl From<ApiError> for Failure {
    fn from(e: ApiError) -> Failure {
        match e {
            ApiError::Authentication(_) | ApiError::Forbidden(_) => Failure::Auth,
            ApiError::Network | ApiError::Cut | ApiError::Timeout | ApiError::ConnectTimeout => {
                Failure::Offline
            }
            ApiError::RateLimited(_) => Failure::RateLimited,
            ApiError::ResponseTooLarge => Failure::TooLarge,
            ApiError::Decode => Failure::Decode,
            ApiError::Conflict(s)
            | ApiError::Http(s)
            | ApiError::ApiFailure(s)
            | ApiError::Server(s) => Failure::Server(s.status()),
            ApiError::InvalidInput(_) => Failure::Input,
        }
    }
}

impl Failure {
    fn text(self) -> Text {
        match self {
            Failure::Auth => Text::key(key!("tasks.err.auth")),
            Failure::Offline => Text::key(key!("tasks.err.offline")),
            Failure::RateLimited => Text::key(key!("tasks.err.rateLimited")),
            Failure::TooLarge => Text::key(key!("tasks.err.tooLarge")),
            Failure::Decode => Text::key(key!("tasks.err.decode")),
            Failure::Server(s) => Text::with(key!("tasks.err.server"), s.to_string()),
            Failure::Input => Text::key(key!("tasks.err.input")),
            Failure::Insecure => Text::key(key!("tasks.err.insecure")),
            Failure::Internal => Text::key(key!("tasks.err.internal")),
        }
    }
}

/// 서버에 물을 것. 번호는 물은 때의 세대 — 답이 왔을 때 세대가 다르면 버린다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Load {
    List {
        session: u64,
    },
    Detail {
        session: u64,
        selection: u64,
        id: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Loaded {
    List(Result<Vec<Task>, Failure>),
    Detail(Result<Box<(Task, Vec<TaskStep>)>, Failure>),
}

#[derive(Debug, Clone, PartialEq)]
enum List {
    NoKey,
    Loading,
    Rows(Vec<Task>),
    Failed(Failure),
}

#[derive(Debug, Clone, PartialEq)]
enum Detail {
    None,
    Loading,
    Task(Box<(Task, Vec<TaskStep>)>),
    Failed(Failure),
}

/// 작업 창의 상태.
#[derive(Debug)]
pub struct Tasks {
    list: List,
    selected: Option<String>,
    detail: Detail,
    /// 목록을 마지막으로 받은 때(유닉스 ms).
    refreshed: Option<u64>,
    visible: bool,
    has_key: bool,
    /// 키·주소가 바뀔 때마다, 선택이 바뀔 때마다 +1.
    session: u64,
    selection: u64,
}

impl Tasks {
    pub fn new(has_key: bool) -> Tasks {
        Tasks {
            list: List::Loading,
            selected: None,
            detail: Detail::None,
            refreshed: None,
            visible: false,
            has_key,
            session: 0,
            selection: 0,
        }
    }

    pub fn shown(&mut self) -> Vec<Load> {
        self.visible = true;
        self.refresh()
    }

    pub fn hidden(&mut self) {
        self.visible = false;
    }

    /// 목록과 고른 작업을 다시 읽는다. 보이던 것은 답이 올 때까지 그대로 둔다.
    pub fn refresh(&mut self) -> Vec<Load> {
        let mut out = self.load_list();
        if self.has_key {
            out.extend(self.load_detail());
        }
        out
    }

    /// 목록에 있는 작업만 고를 수 있다.
    pub fn select(&mut self, id: Option<&str>) -> Vec<Load> {
        let known = |id: &str| matches!(&self.list, List::Rows(r) if r.iter().any(|t| t.id == id));
        let id = id.filter(|i| known(i)).map(str::to_owned);
        if id == self.selected {
            return Vec::new();
        }
        self.selection += 1;
        self.detail = if id.is_some() {
            Detail::Loading
        } else {
            Detail::None
        };
        self.selected = id;
        self.load_detail().into_iter().collect()
    }

    /// 작업 끝·승인 대기 — 보이는 중일 때만.
    pub fn signaled(&mut self) -> Vec<Load> {
        if self.visible {
            self.refresh()
        } else {
            Vec::new()
        }
    }

    /// 키·주소가 바뀌었다 — 옛 서버의 값을 바로 지운다.
    pub fn session_changed(&mut self, has_key: bool) -> Vec<Load> {
        self.has_key = has_key;
        self.session += 1;
        self.selection += 1;
        self.selected = None;
        self.detail = Detail::None;
        self.refreshed = None;
        self.list = if has_key { List::Loading } else { List::NoKey };
        if self.visible {
            self.load_list()
        } else {
            Vec::new()
        }
    }

    fn load_list(&mut self) -> Vec<Load> {
        if !self.has_key {
            self.list = List::NoKey;
            return Vec::new();
        }
        if self.list == List::NoKey {
            self.list = List::Loading;
        }
        vec![Load::List {
            session: self.session,
        }]
    }

    fn load_detail(&self) -> Option<Load> {
        self.selected.clone().map(|id| Load::Detail {
            session: self.session,
            selection: self.selection,
            id,
        })
    }

    /// 아직 그 답을 기다리는가 — 낡은 요청은 보내지도 않는다.
    pub fn wants(&self, l: &Load) -> bool {
        match l {
            Load::List { session } => *session == self.session,
            Load::Detail {
                session, selection, ..
            } => *session == self.session && *selection == self.selection,
        }
    }

    /// 답을 반영한다. 낡은 답이면 버리고 거짓.
    pub fn loaded(&mut self, l: &Load, r: Loaded, now_ms: u64) -> bool {
        if !self.wants(l) {
            return false;
        }
        match r {
            Loaded::List(Ok(rows)) => {
                self.list = List::Rows(rows);
                self.refreshed = Some(now_ms);
            }
            Loaded::List(Err(e)) => self.list = List::Failed(e),
            Loaded::Detail(Ok(d)) => self.detail = Detail::Task(d),
            Loaded::Detail(Err(e)) => self.detail = Detail::Failed(e),
        }
        true
    }

    /// 화면이 여는 웹 작업 — 지금 고른 것뿐이다.
    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn view(&self, s: &Strings) -> View {
        let note = |t: Text| s.text(&t);
        let (rows, message, no_key) = match &self.list {
            List::NoKey => (vec![], Some(note(Text::key(key!("tasks.noKey")))), true),
            List::Loading => (vec![], Some(note(Text::key(key!("tasks.loading")))), false),
            List::Failed(e) => (vec![], Some(note(e.text())), false),
            List::Rows(r) if r.is_empty() => {
                (vec![], Some(note(Text::key(key!("tasks.empty")))), false)
            }
            List::Rows(r) => (r.iter().map(|t| row(t, s)).collect(), None, false),
        };
        let (detail, detail_message, open_web) = match &self.detail {
            Detail::None => (None, Some(Text::key(key!("tasks.selectPrompt"))), false),
            Detail::Loading => (None, Some(Text::key(key!("tasks.loading"))), false),
            Detail::Failed(e) => (None, Some(e.text()), *e == Failure::TooLarge),
            Detail::Task(d) => (Some(detail(&d.0, &d.1, s)), None, true),
        };
        View {
            rows,
            message,
            no_key,
            refreshed: self.refreshed,
            selected: self.selected.clone(),
            detail,
            detail_message: detail_message.map(note),
            open_web,
        }
    }
}

// ── 화면 값 ──

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub rows: Vec<Row>,
    /// 목록 자리에 보일 안내(목록이 있으면 없음).
    pub message: Option<String>,
    pub no_key: bool,
    pub refreshed: Option<u64>,
    pub selected: Option<String>,
    pub detail: Option<DetailView>,
    pub detail_message: Option<String>,
    /// "웹에서 열기" 를 보인다.
    pub open_web: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub id: String,
    pub status: String,
    pub tone: &'static str,
    pub goal: String,
    pub folder: String,
    pub branch: Option<String>,
    /// ISO 8601 원문 — 화면이 그 언어의 날짜로 바꾼다(읽지 못하면 원문).
    pub updated: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetailView {
    pub row: Row,
    pub folder: String,
    pub isolation: Option<String>,
    pub created: Option<String>,
    pub error: Option<String>,
    pub steps_title: String,
    pub steps: Vec<StepView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepView {
    pub number: i64,
    /// 이름을 붙인 것이 아니면 서버의 종류 글 그대로(웹도 번역하지 않는다).
    pub kind: String,
    pub tool: Option<String>,
    pub content: Option<String>,
    pub clipped: bool,
    pub at: Option<String>,
}

fn row(t: &Task, s: &Strings) -> Row {
    Row {
        id: t.id.clone(),
        status: s.text(&status_text(&t.status)),
        tone: tone(&t.status),
        goal: non_empty(t.goal.as_deref())
            .unwrap_or_else(|| s.get(key!("tasks.goal.empty")))
            .to_owned(),
        folder: s.text(&folder_text(t.folder_rel.as_deref())),
        branch: t.isolation.as_ref().and_then(|i| {
            isolation_text(i)?;
            non_empty(i.branch.as_deref()).map(str::to_owned)
        }),
        updated: t.updated_at.clone(),
    }
}

fn detail(t: &Task, steps: &[TaskStep], s: &Strings) -> DetailView {
    let count = steps.len().to_string();
    DetailView {
        row: row(t, s),
        folder: s.text(&Text::Key(
            key!("tasks.folder"),
            vec![folder_text(t.folder_rel.as_deref())],
        )),
        isolation: t
            .isolation
            .as_ref()
            .and_then(isolation_text)
            .map(|x| s.text(&x)),
        created: t.created_at.clone(),
        error: non_empty(t.error.as_deref()).map(|e| clip(e, CONTENT_MAX).0.to_owned()),
        steps_title: s.text(&Text::with(key!("tasks.steps.title"), count)),
        steps: steps.iter().map(|st| step(st, s)).collect(),
    }
}

/// 한도에 가까워져 일의 방향이 바뀐 단계의 이름 — 종류 글만으로는 왜 갑자기 끝내는지 알 수 없다.
fn step_name(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "deliver_first" => key!("tasks.step.deliverFirst"),
        "final_turn" => key!("tasks.step.finalTurn"),
        _ => return None,
    })
}

fn step(st: &TaskStep, s: &Strings) -> StepView {
    let max = if st.step_type == "diff" {
        DIFF_MAX
    } else {
        CONTENT_MAX
    };
    let content = non_empty(st.content.as_deref()).map(|c| clip(c, max));
    StepView {
        number: st.step_number,
        kind: step_name(&st.step_type)
            .map_or_else(|| st.step_type.clone(), |k| s.text(&Text::key(k))),
        tool: st.tool_name.clone(),
        clipped: content.is_some_and(|c| c.1),
        content: content.map(|c| c.0.to_owned()),
        at: st.created_at.clone(),
    }
}

fn non_empty(s: Option<&str>) -> Option<&str> {
    s.filter(|s| !s.is_empty())
}

/// 앞 `max` 글자와 잘렸는지.
fn clip(s: &str, max: usize) -> (&str, bool) {
    match s.char_indices().nth(max) {
        Some((i, _)) => (&s[..i], true),
        None => (s, false),
    }
}

fn status_text(s: &str) -> Text {
    Text::key(match s {
        "pending" => key!("task.status.pending"),
        "queued" => key!("task.status.queued"),
        "running" => key!("task.status.running"),
        "paused" => key!("task.status.paused"),
        "completed" => key!("task.status.completed"),
        "failed" => key!("task.status.failed"),
        "cancelled" => key!("task.status.cancelled"),
        _ => return Text::Raw(s.to_owned()),
    })
}

fn tone(s: &str) -> &'static str {
    match s {
        "running" | "queued" | "pending" | "paused" => "accent",
        "completed" => "green",
        "failed" => "red",
        _ => "gray",
    }
}

/// 비어 있으면 연결한 폴더 자체다.
fn folder_text(f: Option<&str>) -> Text {
    non_empty(f).map_or_else(
        || Text::key(key!("tasks.folder.root")),
        |f| Text::Raw(f.to_owned()),
    )
}

/// 격리 상태 — 웹과 같은 분기. 모르는 값은 보이지 않는다.
fn isolation_text(i: &Isolation) -> Option<Text> {
    let raw = |s: Option<&String>| Text::Raw(s.cloned().unwrap_or_default());
    Some(match (i.state.as_str(), i.outcome.as_deref()) {
        ("worktree", None) => Text::Key(
            key!("task.isolation.worktree"),
            vec![raw(i.branch.as_ref())],
        ),
        ("worktree", Some("kept")) => {
            let path = raw(i.root_rel.as_ref().or(i.worktree_rel.as_ref()));
            let k = if i.ignored_only == Some(true) {
                key!("task.isolation.worktreeKeptIgnored")
            } else {
                key!("task.isolation.worktreeKept")
            };
            Text::Key(k, vec![raw(i.branch.as_ref()), path])
        }
        ("worktree", Some("removed")) => Text::key(key!("task.isolation.worktreeRemoved")),
        ("direct", _) => Text::key(match i.reason.as_deref()? {
            "not_repo" => key!("task.isolation.notRepo"),
            "disabled" => key!("task.isolation.disabled"),
            "unavailable" => key!("task.isolation.unavailable"),
            _ => return None,
        }),
        _ => return None,
    })
}

// ── 읽기 ──

/// 묻지 않고 돌려주는 거절 — 요청 헤더에 API key 가 실린다.
pub fn refused(l: &Load) -> Loaded {
    match l {
        Load::List { .. } => Loaded::List(Err(Failure::Insecure)),
        Load::Detail { .. } => Loaded::Detail(Err(Failure::Insecure)),
    }
}

/// 요청 하나(막는 호출) — 이름이 [`WORKER_THREAD`] 로 시작하는 스레드에서 부른다.
pub fn fetch(server: &str, key: &Secret, l: &Load) -> Loaded {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .thread_name(WORKER_THREAD)
        .build();
    let client = ApiKey::new(key.expose()).and_then(|k| {
        let limits = RequestLimits {
            timeout: TIMEOUT,
            body_max_bytes: BODY_MAX,
        };
        ApiClient::new(server, k, limits)
    });
    let ready = match (rt, client) {
        (Ok(rt), Ok(c)) => Ok((rt, c)),
        (Err(_), _) => Err(Failure::Internal),
        (_, Err(e)) => Err(e.into()),
    };
    match l {
        Load::List { .. } => Loaded::List(ready.and_then(|(rt, c)| {
            let r = rt.block_on(c.list_tasks(None, None));
            // 이름 풀이가 남아 있어도 기다리지 않는다.
            rt.shutdown_background();
            Ok(r?.tasks)
        })),
        Load::Detail { id, .. } => Loaded::Detail(ready.and_then(|(rt, c)| {
            let r = rt.block_on(c.get_task(id));
            rt.shutdown_background();
            let d = r?;
            Ok(Box::new((d.task, d.steps)))
        })),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use omk_api::types::{Task, TaskStep};
    use serde_json::json;

    use super::{Failure, Load, Loaded, Tasks};
    use crate::l10n::{Lang, Strings};

    fn task(v: serde_json::Value) -> Task {
        serde_json::from_value(v).unwrap()
    }

    fn rows() -> Loaded {
        Loaded::List(Ok(vec![
            task(
                json!({"id": "a", "status": "running", "goal": "<b>고치기</b>", "updated_at": "2026-12-22T01:02:03.004Z"}),
            ),
            task(json!({"id": "b", "status": "archived"})),
        ]))
    }

    fn open() -> Tasks {
        let mut t = Tasks::new(true);
        let l = t.shown();
        assert_eq!(l, [Load::List { session: 0 }]);
        assert!(t.loaded(&l[0], rows(), 5));
        t
    }

    fn ko() -> Strings {
        Strings::new(Lang::Ko)
    }

    #[test]
    fn rows_show_known_values_in_words_and_unknown_ones_raw() {
        let v = open().view(&ko());
        assert_eq!(v.refreshed, Some(5));
        assert_eq!(
            (v.rows[0].status.as_str(), v.rows[0].tone),
            ("진행중", "accent")
        );
        assert_eq!(v.rows[0].goal, "<b>고치기</b>");
        assert_eq!(v.rows[0].folder, "연결 폴더");
        assert_eq!(
            (v.rows[1].status.as_str(), v.rows[1].tone),
            ("archived", "gray")
        );
        assert_eq!(v.rows[1].goal, "목표 없음");
        assert_eq!(v.detail_message.unwrap(), "작업을 고르세요");
        assert!(!v.open_web);
    }

    #[test]
    fn late_answers_of_another_choice_or_server_are_dropped() {
        let mut t = open();
        let a = t.select(Some("a"));
        let b = t.select(Some("b"));
        assert!(!t.wants(&a[0]) && t.wants(&b[0]));
        assert!(!t.loaded(&a[0], Loaded::Detail(Err(Failure::Offline)), 0));
        assert!(t.select(Some("b")).is_empty());
        assert!(t.select(Some("없는 작업")).is_empty());
        assert_eq!(t.selected(), None);
        t.select(Some("a"));
        let list = t.session_changed(true);
        assert_eq!(list, [Load::List { session: 1 }]);
        assert!(!t.loaded(&Load::List { session: 0 }, rows(), 9));
        let v = t.view(&ko());
        assert!(v.rows.is_empty() && v.selected.is_none() && v.refreshed.is_none());
        assert_eq!(v.message.unwrap(), "불러오는 중…");
    }

    #[test]
    fn it_reads_only_while_shown_and_only_with_a_key() {
        let mut t = open();
        assert_eq!(t.signaled().len(), 1);
        t.select(Some("a"));
        assert_eq!(t.signaled().len(), 2);
        t.hidden();
        assert!(t.signaled().is_empty() && t.session_changed(true).is_empty());
        t.session_changed(false);
        assert!(t.shown().is_empty());
        let v = t.view(&ko());
        assert!(v.no_key);
        assert_eq!(v.message.unwrap(), "API 키가 없습니다 — 설정에서 넣으세요");
    }

    #[test]
    fn a_detail_shows_isolation_and_clips_long_steps() {
        let mut t = open();
        let l = t.select(Some("a"));
        let steps: Vec<TaskStep> = [("diff", 20_001), ("tool_result", 4_000), ("think", 4_001)]
            .iter()
            .map(|(k, n)| {
                serde_json::from_value(
                    json!({"step_number": 1, "step_type": k, "content": "가".repeat(*n)}),
                )
                .unwrap()
            })
            .collect();
        let task = task(
            json!({"id": "a", "status": "failed", "error": "e", "folder_rel": "web",
            "isolation": {"state": "worktree", "branch": "omk/x", "outcome": "kept", "worktreeRel": "w", "rootRel": "r"}}),
        );
        assert!(t.loaded(&l[0], Loaded::Detail(Ok(Box::new((task, steps)))), 0));
        let v = t.view(&ko());
        assert!(v.open_web);
        let d = v.detail.unwrap();
        assert_eq!(d.folder, "폴더: web");
        assert_eq!(
            d.isolation.unwrap(),
            "격리 실행 · 변경이 작업 폴더 r 에 남아 있음 (브랜치 omk/x)"
        );
        assert_eq!(d.row.branch.as_deref(), Some("omk/x"));
        assert_eq!(d.steps_title, "실행 스텝 (3)");
        assert_eq!(
            d.steps.iter().map(|s| s.clipped).collect::<Vec<_>>(),
            [true, false, true]
        );
    }

    /// 한도에 가까워져 바뀐 단계는 화면 언어의 이름으로, 모르는 단계는 서버의 글 그대로.
    #[test]
    fn the_steps_near_the_limit_have_names() {
        let kinds = [
            "deliver_first",
            "final_turn",
            "brand_new_step",
            "tool_result",
        ];
        let shown = |lang: Lang| -> Vec<String> {
            let step = |k: &&str| {
                let st = serde_json::from_value(json!({"step_number": 1, "step_type": k}));
                super::step(&st.unwrap(), &Strings::new(lang)).kind
            };
            kinds.iter().map(step).collect()
        };
        assert_eq!(
            shown(Lang::Ko),
            [
                "산출물부터 만들기",
                "마무리",
                "brand_new_step",
                "tool_result"
            ]
        );
        assert_eq!(
            shown(Lang::En)[..3],
            ["Output files first", "Wrapping up", "brand_new_step"]
        );
    }

    #[test]
    fn failures_say_what_to_do() {
        let mut t = open();
        let l = t.select(Some("a"));
        t.loaded(&l[0], Loaded::Detail(Err(Failure::TooLarge)), 0);
        let v = t.view(&ko());
        assert!(v.open_web);
        assert_eq!(
            v.detail_message.unwrap(),
            "너무 커서 표시하지 못합니다 — 웹에서 여세요"
        );
        let l = t.refresh();
        t.loaded(&l[0], Loaded::List(Err(Failure::Server(502))), 0);
        assert_eq!(t.view(&ko()).message.unwrap(), "서버 오류 (HTTP 502)");
    }
}
