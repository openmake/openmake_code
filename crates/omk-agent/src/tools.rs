//! 도구 — 모두 [`BridgeCore`] 에 넘긴다. 폴더 스코프·`.git` 보호·시간 제한·셸 실행의 3단 방어(차단·확인·샌드박스)는 코어의 것이다.
//!
//! 요청은 허용한 인자만 옮겨 새로 만든다. 모델이 준 JSON 을 그대로 넘기지 않는다. 브라우저와 worktree 는 내지 않는다.

use std::sync::Arc;
use std::time::Duration;

use omk_bridge_core::closed::Closed;
use omk_bridge_core::core::BridgeCore;
use omk_bridge_core::diagnostics::Unchecked;
use omk_bridge_core::exec::REJECTED;
use omk_bridge_core::git_trust;
use omk_bridge_core::msg::{BridgeMsg, BridgeResult, CodeNavResult, ToolOutput};
use omk_bridge_core::turn::{TurnGuard, TurnSeat};
use serde_json::{Map, Value, json};

use crate::agents::{Access, Asker};
use crate::change::{CHANGE_REJECTED, ChangePolicy, Changes};
use crate::chat::ToolCall;
use crate::extras::{ExtraTools, Extras};
use crate::mcp::{CALL_REJECTED, McpPolicy, McpServers, McpTools};
use crate::paths::{locate, locate_file, private_root};
use crate::read::window;
use crate::received::Received;
use crate::redact::Redactor;
use crate::spec::{
    self, CODE_NAV, DELETE, DIAGNOSTICS, EDIT, EXEC, LIST, READ, TEST_DETECT, WRITE, text,
};
use crate::todo::TodoItem;

/// 모델에 돌려주는 결과 하나의 상한(bytes). 명령 출력은 표준 출력·오류가 반씩 쓴다.
pub(crate) const RESULT_MAX_BYTES: usize = 64 * 1024;
/// 코어가 일괄 승인을 묶는 작업 번호 — 이 프로세스의 세션 하나뿐이다.
const SESSION: &str = "local-agent";

/// 실패의 갈래 — 글에는 경로와 명령 출력이 섞이므로, 글을 실을 수 없는 곳(증거)은 이것만 본다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// 허용받지 못했다. 물을 수 없어 거절한 것도 같다.
    Denied,
    /// 사용자가 확인에서 거부했다.
    Rejected,
    TimedOut,
    /// 없는 도구, 틀린 인자, 잘린 호출 — 실행하지 않았다.
    BadCall,
    /// 명령이 0 이 아닌 코드로 끝났다.
    Exit(i32),
    NoFile,
    /// `edit` 의 `old` 가 파일에 없다.
    EditNoMatch,
    /// `edit` 의 `old` 가 여러 곳에 있다.
    EditAmbiguous,
    Other,
}

/// 어떻게 끝났는지 적지 않은 옛 세션 파일의 결과가, 사용자가 확인에서 거부한 것인가.
pub fn was_rejected(text: &str) -> bool {
    [REJECTED, CHANGE_REJECTED, CALL_REJECTED].contains(&text)
}

/// 도구 안에서 오가는 실패 — 갈래를 적지 않은 글은 [`Cause::Other`] 다.
#[derive(Debug)]
pub(crate) struct Failed {
    pub(crate) cause: Cause,
    pub(crate) text: String,
}

impl Failed {
    pub(crate) fn new(cause: Cause, text: impl Into<String>) -> Failed {
        Failed {
            cause,
            text: text.into(),
        }
    }

    /// 코어가 돌려준 실패 — 갈래는 코어의 문구로만 알 수 있다.
    fn from_core(text: String) -> Failed {
        let cause = if text == REJECTED {
            Cause::Denied
        } else if text.starts_with("ENOENT") {
            Cause::NoFile
        } else {
            Cause::Other
        };
        Failed { cause, text }
    }
}

impl From<String> for Failed {
    fn from(text: String) -> Failed {
        Failed::new(Cause::Other, text)
    }
}

impl From<&str> for Failed {
    fn from(text: &str) -> Failed {
        Failed::new(Cause::Other, text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolResult {
    pub ok: bool,
    /// 모델에 돌려줄 글(실패면 까닭).
    pub text: String,
    /// 실패의 갈래 — 성공이면 `None`.
    pub cause: Option<Cause>,
}

impl ToolResult {
    pub(crate) fn done(text: String) -> ToolResult {
        ToolResult {
            ok: true,
            text: cut(text),
            cause: None,
        }
    }

    pub(crate) fn failed(cause: Cause, text: impl Into<String>) -> ToolResult {
        ToolResult {
            ok: false,
            text: text.into(),
            cause: Some(cause),
        }
    }
}

pub struct Tools {
    core: BridgeCore,
    pub(crate) check_timeout: Duration,
    pub(crate) changes: Changes,
    pub(crate) asker: Asker,
    mcp: Option<McpTools>,
    extras: Extras,
    secrets: Redactor,
}

/// 앞부분만 보냈다는 말의 앞과 끝.
const CUT: (&str, &str) = (
    "…(결과가 길어 ",
    " bytes 중 앞부분만 보냄 — 범위를 좁혀 다시 부를 것)",
);

/// 앞부분만 남은 결과인가.
pub(crate) fn is_cut(told: &str) -> bool {
    let last = told.rsplit('\n').next().unwrap_or_default();
    last.starts_with(CUT.0) && last.ends_with(CUT.1)
}

/// 앞부분만 남긴다.
fn cut(mut text: String) -> String {
    if text.len() > RESULT_MAX_BYTES {
        let total = text.len();
        text.truncate(text.floor_char_boundary(RESULT_MAX_BYTES));
        text.push_str(&format!("\n{}{total}{}", CUT.0, CUT.1));
    }
    text
}

/// 가운데를 뺀다 — 명령 출력은 끝에 요약과 오류가 있다.
pub(crate) fn cut_middle(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let head = text.floor_char_boundary(max / 2);
    let tail = text.ceil_char_boundary(text.len() - max / 2);
    format!(
        "{}\n…(출력이 길어 가운데 {} bytes 를 뺌)…\n{}",
        &text[..head],
        tail - head,
        &text[tail..]
    )
}

/// 결과가 하나도 없다는 말과, 일부만 나왔다는 말.
/// 찾은 것이 없다는 말의 앞.
pub(crate) const NOT_FOUND: &str = "(결과 없음)";
pub(crate) const EMPTY_FOLDER: &str = "(빈 폴더)";
/// 없다고만 하면 같은 것을 다시 묻는 모델이 있다 — 다음에 할 것까지 말한다.
const NOT_FOUND_NEXT: &str =
    "같은 것을 다시 찾아도 같습니다. 다르게 찾거나, 새로 만들 것이면 바로 만드세요.";
const EMPTY_FOLDER_NEXT: &str =
    "이 폴더에는 아직 아무것도 없습니다. 다시 볼 것 없이, 만들 것이 있으면 바로 파일을 만드세요.";
pub(crate) const PARTLY: &str = "(상한에 걸려 일부만 나옴)";

const SKIPPED: (&str, &str) = ("(자격증명 항목 ", "개 건너뜀)");

fn skipped_text(n: usize) -> String {
    format!("{}{n}{}", SKIPPED.0, SKIPPED.1)
}

pub(crate) fn is_skipped(line: &str) -> bool {
    let n = line
        .strip_prefix(SKIPPED.0)
        .and_then(|l| l.strip_suffix(SKIPPED.1));
    n.is_some_and(|n| n.parse::<usize>().is_ok())
}

fn nav_text(r: &CodeNavResult) -> String {
    let (mut lines, truncated, skipped) = match r {
        CodeNavResult::Grep {
            matches,
            truncated,
            skipped,
        } => (matches.clone(), *truncated, *skipped),
        CodeNavResult::Files {
            files,
            truncated,
            skipped,
        } => {
            let lines = files.iter().map(|(p, n)| format!("{p} ({n}줄)")).collect();
            (lines, *truncated, *skipped)
        }
    };
    if lines.is_empty() {
        lines.push(format!("{NOT_FOUND} {NOT_FOUND_NEXT}"));
    }
    // 알림은 앞에 둔다 — 뒤에 두면 크기 상한에 잘린다.
    if skipped > 0 {
        lines.insert(0, skipped_text(skipped));
    }
    if truncated {
        lines.insert(0, PARTLY.to_owned());
    }
    lines.join("\n")
}

/// 확인하지 못한 것 — 많으면 앞의 열 개와 나머지의 수.
fn unchecked_lines(unchecked: &[Unchecked]) -> Vec<String> {
    const SHOWN: usize = 10;
    let line = |u: &Unchecked| format!("확인 못 함 — {} ({}): {}", u.path, u.tool, u.why);
    let mut lines: Vec<String> = unchecked.iter().take(SHOWN).map(line).collect();
    if unchecked.len() > SHOWN {
        lines.push(format!("확인 못 함 — 외 {}곳", unchecked.len() - SHOWN));
    }
    lines
}

fn tool_text(t: &ToolOutput, truncated: bool) -> String {
    match t {
        ToolOutput::CodeNav(n) => nav_text(n),
        ToolOutput::Diagnostics {
            server_kind: "none",
            unchecked,
            ..
        } => {
            let first = "진단하지 못했습니다(오류가 없다는 뜻이 아닙니다) — tsconfig 와 node_modules 의 typescript 가 있는 TS·JS, 또는 .py 파일만 됩니다. 도구가 끝나지 못했거나 tsconfig 가 잘못됐을 때도 이렇게 나옵니다";
            let mut lines = vec![first.to_owned()];
            lines.extend(unchecked_lines(unchecked));
            lines.join("\n")
        }
        ToolOutput::Diagnostics {
            diagnostics,
            unchecked,
            server_kind,
        } => {
            let mut lines: Vec<String> = diagnostics
                .iter()
                .map(|d| {
                    let code = d.code.as_deref().map_or(String::new(), |c| format!(" {c}"));
                    format!(
                        "{}:{}:{} {}{code}: {}",
                        d.path, d.line, d.col, d.severity, d.message
                    )
                })
                .collect();
            if truncated {
                lines.insert(0, "(일부만 나옴 — 더 있을 수 있습니다)".to_owned());
            }
            let partly = match unchecked.is_empty() {
                true => "",
                false => " — 일부는 확인하지 못했습니다(아래, 오류가 없다는 뜻이 아닙니다)",
            };
            lines.insert(0, format!("{server_kind}: {}건{partly}", diagnostics.len()));
            lines.extend(unchecked_lines(unchecked));
            lines.join("\n")
        }
        ToolOutput::TestRunner("none") => "테스트 러너를 찾지 못했습니다".to_owned(),
        ToolOutput::TestRunner(name) => format!("테스트 러너: {name}"),
        ToolOutput::Skipped(n) => skipped_text(*n),
    }
}

/// 상한에서 잘린 글의 반쪽 줄을 뺀다 — 키의 앞부분만 남으면 가리지 못한다. 줄이 아주 길면 4KiB 만 뺀다.
fn without_half_line(text: &str) -> &str {
    let from = text.floor_char_boundary(text.len().saturating_sub(4 * 1024));
    let end = text[from..].rfind('\n').map_or(from, |at| from + at + 1);
    &text[..end]
}

const EXIT: &str = "종료 코드: ";

/// `exec` 의 결과 글에 적힌 종료 코드. 돌지 않은 명령(거절)의 글에는 없다.
pub fn exit_code(text: &str) -> Option<i32> {
    text.lines().next()?.strip_prefix(EXIT)?.trim().parse().ok()
}

/// `exec` 의 결과 글에 적힌 오류 글.
pub(crate) fn stderr_of(text: &str) -> Option<&str> {
    Some(text.rsplit_once("\n--- stderr ---\n")?.1)
}

/// 명령 결과 — 종료 코드가 0 이 아니면 실패다.
fn exec_result(r: &BridgeResult, clean: &dyn Fn(&str) -> String) -> ToolResult {
    let code = r.exit_code.unwrap_or(1);
    let mut text = format!("{EXIT}{code}");
    for (name, out) in [("stdout", &r.stdout), ("stderr", &r.stderr)] {
        if let Some(out) = out.as_deref().filter(|o| !o.is_empty()) {
            let out = match r.truncated == Some(true) && name == "stdout" {
                true => without_half_line(out),
                false => out,
            };
            text.push_str(&format!(
                "\n--- {name} ---\n{}",
                cut_middle(&clean(out), RESULT_MAX_BYTES / 2)
            ));
        }
    }
    let cause = if r.timed_out == Some(true) {
        Cause::TimedOut
    } else {
        Cause::Exit(code)
    };
    ToolResult {
        ok: code == 0,
        text,
        cause: (code != 0).then_some(cause),
    }
}

/// 셸 명령을 다루는 길.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Commands {
    /// 가둔 채 돌린다.
    Confined,
    /// 가두지 못한다 — 명령마다 묻는다.
    Loose,
    /// 돌리지 않는다.
    Refused,
}

impl Tools {
    /// `core` 의 폴더 밖은 다루지 못한다. 셸 실행과 진단은 `core` 에 실행 호스트가 있어야 돈다(없으면 코어가 거절한다). `check_timeout_ms` 는
    /// 코어에 넘기기 전 경로 검사의 시간 제한이다. 샌드박스 프로파일을 여기서 준비한다.
    pub async fn new(
        core: BridgeCore,
        check_timeout_ms: u64,
        changes: ChangePolicy,
    ) -> Result<Tools, String> {
        let refused = || "자격증명이 있을 수 있는 폴더에서는 실행하지 않습니다".to_owned();
        if private_root(core.folder_root()) {
            return Err(refused());
        }
        core.prepare().await;
        // 이름으로는 드러나지 않는 자리(자격증명 폴더가 링크로 가리키는 곳)는 준비한 뒤에 안다. 명령을 거절하는 글이 있으면 할 일이 적혀 있다.
        if core.closed().await?.covers_root(core.folder_root()) {
            return Err(core.blocked().unwrap_or_else(refused));
        }
        Ok(Tools {
            changes: Changes::new(changes, core.turn().clone()),
            core,
            check_timeout: Duration::from_millis(check_timeout_ms),
            asker: Asker::default(),
            mcp: None,
            extras: Extras::default(),
            secrets: Redactor::default(),
        })
    }

    /// 차례를 시작한다 — 돌려준 것을 버릴 때까지 `seat` 의 차례다. 부르지 않으면 책상의 차례다. 다른 화면이 시킨 차례가 하나라도 도는 동안
    /// 명령과 파일 변경의 "모두 허용"을 듣지 않는다. 하위 에이전트도 같은 도구를 쓰므로 같다.
    #[must_use = "버리는 순간 차례가 끝난다"]
    pub fn begin_turn(&self, seat: TurnSeat) -> TurnGuard {
        self.core.turn().begin(seat)
    }

    /// Linux 에서 셸 명령을 bwrap 으로 가두는가 — 도구를 만들 때 띄워 보고 안다.
    pub fn uses_bwrap(&self) -> bool {
        self.core.uses_bwrap()
    }

    /// 셸 명령을 거절하는 까닭이나 다 지키지 못하는 것.
    pub fn notice(&self) -> Option<String> {
        self.core.notice()
    }

    /// 이 폴더에서 셸 명령을 어떻게 다루는가.
    pub fn commands(&self) -> Commands {
        match self.core.confines_commands() {
            _ if self.refuses_commands() => Commands::Refused,
            None => Commands::Refused,
            Some(true) => Commands::Confined,
            Some(false) => Commands::Loose,
        }
    }

    /// 지금 가지의 이름 — 연결할 때 믿기로 한 git 폴더에서만 읽는다. 받은 글이다.
    pub async fn branch(&self) -> Option<String> {
        let dir = self.core.git_dir()?;
        let read = self.on_disk(move |_, _| Ok(git_trust::branch(&dir)));
        read.await.ok()?
    }

    /// 이 폴더에서 샌드박스가 뜨지 않아 셸 명령을 거절하고 있는가(Linux).
    pub fn refuses_commands(&self) -> bool {
        self.core.blocked().is_some()
    }

    /// 확인 창이 누가 묻는지 알 수 있게 — 확인을 만드는 쪽과 같은 것을 준다.
    pub fn asked_by(mut self, asker: Asker) -> Tools {
        self.asker = asker;
        self
    }

    /// 붙여 둔 MCP 서버의 도구도 낸다.
    pub fn with_mcp(mut self, servers: Arc<McpServers>, policy: McpPolicy) -> Tools {
        self.mcp = Some(McpTools::new(servers, policy));
        self
    }

    /// 붙여 둔 MCP 서버.
    pub fn mcp(&self) -> Option<&McpServers> {
        self.mcp.as_ref().map(|m| &*m.servers)
    }

    /// 켜 둔 곁 도구. 스킬은 스킬이 하나라도 있으면 참이다.
    pub fn extras(&self) -> ExtraTools {
        self.extras.shown()
    }

    /// 켜서 쓰는 도구(todo 등)를 낸다.
    pub fn with_extras(mut self, on: ExtraTools) -> Tools {
        // 먼저 건 `on_server` 를 잃지 않는다.
        let mut extras = Extras::new(on);
        extras.servers = self.extras.servers;
        self.extras = extras;
        self
    }

    /// 켜 둔 도구의 이름인가 — 끈 도구는 모르는 도구와 똑같이 거절된다.
    pub(crate) fn has_extra(&self, name: &str) -> bool {
        self.extras.has(name)
    }

    pub(crate) fn extra_prompt(&self, access: Access, main: bool) -> String {
        self.extras.prompt(access, main)
    }

    /// 방금 끝난 호출이 목록을 바꿨으면 그 목록 — 한 번 꺼내면 비운다.
    pub(crate) fn take_todos(&self) -> Option<Vec<TodoItem>> {
        self.extras.take_todos()
    }

    /// 서버를 띄우고 끝낼 때마다 불린다 — 우리가 강제로 죽었을 때 남은 것을 알리려고 부르는 쪽이 적어 둔다.
    pub fn on_server(self, hook: crate::server::ServerHook) -> Tools {
        let _ = self.extras.servers.hook.set(hook);
        self
    }

    /// `server` 도구로 띄운 것들의 지금 상태.
    pub async fn servers(&self) -> Vec<crate::server::ServerStatus> {
        self.extras.servers.status().await
    }

    /// 지금 떠 있는 서버의 이름.
    pub async fn servers_up(&self) -> Vec<String> {
        self.extras.servers.up().await
    }

    /// 떠 있는 서버가 `seen` 과 달라질 때까지 기다린다 — 스스로 끝난 것도 안다. 한 번에 한 곳에서만 부른다.
    pub async fn servers_changed(&self, seen: &[String]) -> Vec<String> {
        self.extras.servers.changed(seen).await
    }

    pub async fn stop_server(&self, name: &str) -> Result<(), String> {
        self.extras.servers.stop(name).await
    }

    /// 끝낼 때 — 모두 끝낸다.
    pub async fn close_servers(&self) {
        self.extras.servers.close().await;
    }

    pub fn with_skills(mut self, skills: Vec<crate::skill::Skill>) -> Tools {
        self.extras.with_skills(skills);
        self
    }

    pub fn skills(&self) -> &[crate::skill::Skill] {
        self.extras.skills()
    }

    pub(crate) fn skill_open(&self, s: &crate::skill::Skill) -> bool {
        self.extras.open(s)
    }

    /// 사람이 직접 부른 스킬의 본문 — 읽으면 모델에도 열린다.
    pub async fn call_skill(&self, id: &str) -> Result<String, crate::skill::SkillWhy> {
        let text = self.extras.call_skill(&self.core, id).await?;
        Ok(cut(self.clean(&text)))
    }

    /// 이 호출이 받은 스킬을 읽는 것이면 그 온 곳.
    pub(crate) fn received(&self, call: &ToolCall) -> Option<Received> {
        let place = self.extras.skill_place(&call.name, &call.arguments)?;
        Some(Received { place, typed: None })
    }

    /// 모델에 알리는 도구 정의(`task` 제외) — 스킬 목록의 길이는 컨텍스트 크기를 따른다.
    pub fn definitions(&self, access: Access, context_tokens: usize) -> Vec<Value> {
        let mut all = spec::definitions(access);
        if let (Access::Full, Some(m)) = (access, &self.mcp) {
            all.extend(m.servers.definitions());
        }
        all.extend(self.extras.definitions(access, context_tokens));
        all
    }

    /// MCP 설정의 비밀을 가린다.
    /// 자르기 전에 지울 것을 단다 — 자른 뒤에 지우면 자른 자리에 걸친 키의 일부가 남는다. 부르는 쪽은 결과를 한 번 더 지운다.
    pub fn hiding(mut self, secrets: Redactor) -> Tools {
        self.secrets = secrets;
        self
    }

    /// 이 대화가 아는 비밀을 모두 가린다.
    pub fn clean(&self, text: &str) -> String {
        self.hide(self.secrets.hide(text))
    }

    pub(crate) fn hide(&self, text: String) -> String {
        match &self.mcp {
            Some(m) => m.servers.hide(&text),
            None => text,
        }
    }

    /// 도구 호출 하나. 실패도 모델에 돌려줄 글이다. 범위 밖의 도구는 이름을 알고 불러도 거절한다.
    pub async fn call(&self, access: Access, name: &str, arguments: &str) -> ToolResult {
        let mcp = self.mcp.as_ref();
        let r = match mcp.filter(|m| access == Access::Full && m.has(name)) {
            Some(m) => m.call(name, arguments).await,
            None if self.extras.has(name) => {
                let clean = |t: &str| self.clean(t);
                self.extras
                    .call(&self.core, access, name, arguments, &clean)
                    .await
            }
            None => match spec::parse(access, name, arguments) {
                Ok((name, args)) => self.dispatch(name, &args).await,
                Err(e) => Err(Failed::new(Cause::BadCall, e)),
            },
        };
        let r = r.unwrap_or_else(|e| ToolResult::failed(e.cause, e.text));
        ToolResult {
            text: cut(self.clean(&r.text)),
            ..r
        }
    }

    async fn dispatch(&self, name: &str, args: &Map<String, Value>) -> Result<ToolResult, Failed> {
        let done = |text| ToolResult {
            ok: true,
            text,
            cause: None,
        };
        if [WRITE, EDIT, DELETE].contains(&name) {
            return self.change(name, args).await.map(done);
        }
        let path = args.get("path").and_then(Value::as_str).map(str::to_owned);
        let req = match name {
            EXEC => json!({"kind": "exec", "command": text(args, "command"), "taskId": SESSION}),
            READ | DIAGNOSTICS => {
                let p = path.unwrap_or_default();
                let spot = self
                    .on_disk(move |root, closed| locate_file(root, &p, closed))
                    .await?;
                if name == READ {
                    json!({"kind": "read", "path": spot.rel})
                } else if spot.len.is_none() {
                    let text = format!("파일이 없습니다: {}", spot.rel);
                    return Err(Failed::new(Cause::NoFile, text));
                } else {
                    json!({"kind": "lsp_diagnostics", "paths": [spot.rel], "taskId": SESSION})
                }
            }
            LIST | TEST_DETECT | CODE_NAV => {
                let mut req = args.clone();
                self.on_disk(move |root, closed| locate(root, path.as_deref(), closed))
                    .await?;
                let kind = if name == TEST_DETECT {
                    req.insert("taskId".to_owned(), SESSION.into());
                    "test_runner"
                } else {
                    name
                };
                req.insert("kind".to_owned(), kind.into());
                Value::Object(req)
            }
            _ => return Err("쓸 수 없는 도구입니다".into()),
        };
        let r = self.send(&req).await.map_err(Failed::from_core)?;
        if name == EXEC {
            return Ok(exec_result(&r, &|t| self.clean(t)));
        }
        let text = if let Some(mut lines) = r.entries {
            if let Some(ToolOutput::Skipped(n)) = r.tool.as_deref() {
                lines.insert(0, skipped_text(*n));
            }
            if lines.is_empty() {
                format!("{EMPTY_FOLDER} {EMPTY_FOLDER_NEXT}")
            } else {
                lines.join("\n")
            }
        } else if let Some(t) = r.tool.as_deref() {
            tool_text(t, r.truncated == Some(true))
        } else {
            window(&r.content.unwrap_or_default(), args)?
        };
        Ok(done(text))
    }

    /// 작업 폴더 안에 있는 보통 파일의 실제 경로 — 다른 도구와 같은 경로 검사를 지난다. 사용자가 여는 데 쓴다.
    pub async fn real_file(&self, path: &str) -> Result<String, String> {
        let at = path.to_owned();
        self.on_disk(move |root, closed| {
            let spot = locate(root, Some(&at), closed)?;
            let real = std::path::Path::new(root).join(spot.real.unwrap_or(spot.rel));
            match std::fs::metadata(&real) {
                Ok(m) if m.is_file() => Ok(real.to_string_lossy().into_owned()),
                _ => Err(format!("파일이 없습니다: {at}")),
            }
        })
        .await
    }

    /// 폴더 하나의 이름(하위 폴더는 `/` 로 끝난다) — 모델이 아니라 사용자의 입력 자동완성에 쓴다. `list` 와 같은 길로 읽고, 도구가 거절할
    /// 자리(자격증명·`.git`·폴더 밖을 가리키는 링크)는 뺀다. `folder` 가 비면 작업 폴더다.
    pub async fn entries(&self, folder: &str) -> Result<Vec<String>, String> {
        let at = folder.to_owned();
        self.on_disk(move |root, closed| {
            let at = Some(&*at).filter(|p| !p.is_empty());
            locate(root, at, closed)
        })
        .await?;
        let mut req = json!({"kind": LIST});
        if !folder.is_empty() {
            req["path"] = folder.into();
        }
        let names = self.send(&req).await?.entries.unwrap_or_default();
        let at = folder.to_owned();
        self.on_disk(move |root, closed| {
            let open = |n: &String| {
                let path = if at.is_empty() {
                    n.clone()
                } else {
                    format!("{at}/{n}")
                };
                locate(root, Some(&path), closed).is_ok()
            };
            Ok(names.into_iter().filter(open).collect())
        })
        .await
    }

    /// 코어에 요청 하나 — 실패는 코어의 문구.
    pub(crate) async fn send(&self, req: &Value) -> Result<BridgeResult, String> {
        let r = self.core.handle_exec(&BridgeMsg::from_json(req)).await;
        if r.ok {
            Ok(r)
        } else {
            Err(r.error.unwrap_or_else(|| "실패했습니다".to_owned()))
        }
    }

    /// 경로 검사를 시간 제한 안에서 돌린다 — 끊긴 볼륨에서 멈추지 않게.
    pub(crate) async fn on_disk<T: Send + 'static>(
        &self,
        f: impl FnOnce(&str, &Closed) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let root = self.core.folder_root().to_owned();
        let closed = self.core.closed().await?;
        let job = tokio::task::spawn_blocking(move || f(&root, &closed));
        match tokio::time::timeout(self.check_timeout, job).await {
            Ok(Ok(r)) => r,
            _ => Err("경로를 확인하지 못했습니다(시간 초과)".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use omk_bridge_core::diagnostics::Unchecked;
    use omk_bridge_core::msg::ToolOutput;

    use super::{cut_middle, tool_text};

    /// 0건이어도 확인하지 못한 것이 있으면 첫 줄에서 알 수 있다.
    #[test]
    fn a_partial_check_does_not_read_as_clean() {
        let said = |server_kind, missed: usize, truncated| {
            let one = |i| Unchecked {
                tool: "tsc",
                path: format!("p{i}/tsconfig.json"),
                why: "시간 안에 끝나지 않음".to_owned(),
                ran: false,
            };
            let t = ToolOutput::Diagnostics {
                diagnostics: Vec::new(),
                unchecked: (0..missed).map(one).collect(),
                server_kind,
            };
            tool_text(&t, truncated)
        };
        assert_eq!(said("tsc", 0, false), "tsc: 0건");
        let partly = said("py_compile", 1, false);
        let lines: Vec<&str> = partly.lines().collect();
        assert_eq!(
            lines,
            [
                "py_compile: 0건 — 일부는 확인하지 못했습니다(아래, 오류가 없다는 뜻이 아닙니다)",
                "확인 못 함 — p0/tsconfig.json (tsc): 시간 안에 끝나지 않음",
            ]
        );
        assert!(said("tsc", 0, true).contains("더 있을 수 있습니다"));
        let none = said("none", 12, false);
        assert!(none.starts_with("진단하지 못했습니다"), "{none}");
        assert!(none.contains("p9/") && !none.contains("p10/"), "{none}");
        assert!(none.ends_with("외 2곳"), "{none}");
    }

    #[test]
    fn long_output_keeps_both_ends() {
        assert_eq!(cut_middle("짧다", 6), "짧다");
        // 상한에서 잘린 글은 반쪽 줄을 뺀다. 줄이 없으면 끝을 조금 뺀다.
        assert_eq!(super::without_half_line("a\n가\nomk_te"), "a\n가\n");
        assert_eq!(super::without_half_line(&"가".repeat(2000)).len(), 1902);
        let s = cut_middle(&format!("처음{}끝", "가".repeat(100)), 20);
        assert!(s.starts_with("처음") && s.ends_with("끝"), "{s}");
        assert!(s.contains("가운데"), "{s}");
    }
}
