//! 전체 화면의 상태 — 온 글과 키를 받아 바뀐다. 입출력은 없고 시각도 받아 쓴다(시험이 터미널 없이 돌린다).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui_core::style::{Color, Style};
use tokio::sync::oneshot;

use super::complete::{self, Item, Wanted};
use super::input::{Cut, Input, Move};
use super::talk::Talk;
use super::text::{color, dim};
use super::{Answer, Ask, Msg};

/// 확인 창이 보인 뒤 이만큼 조용해야 키를 답으로 본다. 그 전에 온 키는 버리고, 버릴 때마다 다시 기다린다 — 치던 글의 `y` 가 허용이
/// 되지 않게.
pub(crate) const QUIET: Duration = Duration::from_millis(500);

/// 화면이 부른 쪽에 시키는 일.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Act {
    None,
    Submit(String),
    /// 도는 턴을 멈춘다.
    Stop,
    Quit,
    /// 이 폴더의 이름을 읽어 [`App::listed`] 로 준다.
    List(String),
}

#[derive(Debug, Default, Clone)]
pub(crate) struct Status {
    pub(crate) model: String,
    pub(crate) folder: String,
    pub(crate) plan: bool,
    pub(crate) used: usize,
    pub(crate) limit: usize,
    pub(crate) session: Option<String>,
    /// 도는 서버 — 없으면 줄을 두지 않는다.
    pub(crate) servers: String,
}

pub(crate) struct Asking {
    pub(crate) ask: Ask,
    reply: oneshot::Sender<Answer>,
    /// 위에서 지나간 줄 수.
    pub(crate) down: usize,
    /// 이때부터 조용했다 — 아직 그리지 않았으면 `None`.
    quiet: Option<Instant>,
}

impl Asking {
    /// 이제 키를 답으로 받는가.
    pub(crate) fn listens(&self, now: Instant) -> bool {
        self.quiet.is_some_and(|q| now >= q + QUIET)
    }

    /// 버린 입력이 있었다.
    fn disturbed(&mut self, at: Instant) {
        self.quiet = self.quiet.map(|q| q.max(at));
    }
}

pub(crate) struct Popup {
    pub(crate) items: Vec<Item>,
    pub(crate) picked: usize,
    /// 바꿀 글이 시작하는 자리.
    from: usize,
}

pub(crate) struct App {
    pub(crate) talk: Talk,
    pub(crate) input: Input,
    pub(crate) popup: Option<Popup>,
    /// Esc 로 닫았다 — 글이 바뀔 때까지 다시 열지 않는다.
    dismissed: bool,
    /// 읽은 폴더와 그 이름들 — 읽는 중이면 `None`.
    listed: Option<(String, Option<Vec<String>>)>,
    asks: VecDeque<Asking>,
    pub(crate) status: Status,
    pub(crate) running: Option<Instant>,
    /// 할 일 한 줄 — 비었으면 자리가 없다.
    pub(crate) todo: String,
    /// 지금 도는 도구를 사람이 허용했다 — 바뀔 것을 창에서 이미 봤다.
    allowed: bool,
    /// 입력 창 위의 한 줄 안내 — 다음 키에 지워진다.
    pub(crate) hint: Option<&'static str>,
    /// Ctrl+C 를 한 번 눌렀다.
    leaving: bool,
    /// 마지막으로 그린 대화 창과 확인 창의 높이 — 스크롤의 단위.
    pub(crate) talk_height: usize,
    pub(crate) ask_height: usize,
    /// 사용자 명령의 이름과 설명 — 자동완성이 쓴다.
    pub(crate) custom_commands: Vec<(String, String)>,
}

impl App {
    pub(crate) fn new() -> App {
        App {
            talk: Talk::new(),
            input: Input::default(),
            popup: None,
            dismissed: false,
            todo: String::new(),
            allowed: false,
            listed: None,
            asks: VecDeque::new(),
            status: Status::default(),
            running: None,
            hint: None,
            leaving: false,
            talk_height: 0,
            ask_height: 0,
            custom_commands: Vec::new(),
        }
    }

    pub(crate) fn asking(&self) -> Option<&Asking> {
        self.asks.front()
    }

    pub(crate) fn asking_mut(&mut self) -> Option<&mut Asking> {
        self.asks.front_mut()
    }

    /// 묻는 쪽이 사라지기를 기다린다 — 묻는 것이 없으면 끝나지 않는다.
    pub(crate) async fn abandoned(&mut self) {
        match self.asks.front_mut() {
            Some(a) => a.reply.closed().await,
            None => std::future::pending().await,
        }
    }

    /// 물을 까닭이 없어진 창을 닫는다.
    pub(crate) fn drop_abandoned(&mut self) {
        self.asks.retain(|a| !a.reply.is_closed());
    }

    /// 지금 화면을 그렸다 — 확인 창은 이때부터 보인 것이다.
    pub(crate) fn drawn(&mut self, now: Instant) {
        if let Some(a) = self.asks.front_mut() {
            a.quiet.get_or_insert(now);
        }
    }

    /// 다음에 저절로 바뀌는 때.
    pub(crate) fn next_change(&self, now: Instant) -> Option<Instant> {
        let armed = self.asks.front().and_then(|a| a.quiet).map(|q| q + QUIET);
        let armed = armed.filter(|t| *t > now);
        // 지난 시간은 초마다 바뀐다.
        let second = self.running.map(|r| {
            let secs = now.saturating_duration_since(r).as_secs();
            r + Duration::from_secs(secs + 1)
        });
        armed.into_iter().chain(second).min()
    }

    /// 보낸 글을 대화에 싣고 도는 중으로 바꾼다.
    pub(crate) fn begin(&mut self, line: &str, now: Instant) {
        self.input.remember(line);
        self.talk.follow();
        self.talk.asked(line, color(Color::Cyan));
        self.running = Some(now);
    }

    pub(crate) fn finish(&mut self) {
        self.running = None;
        // 답하지 않고 버리면 거절이다.
        self.asks.clear();
        self.talk.settle();
    }

    pub(crate) fn take(&mut self, m: Msg) {
        match m {
            Msg::Said(s) => self.talk.say(&s, 0),
            Msg::Note(s, indent) => self.talk.say(&s, indent),
            Msg::Text(t) => self.talk.answer(&t),
            Msg::TurnEnd => self.talk.end_answer(),
            Msg::ToolStart(l, indent) => {
                self.allowed = false;
                self.talk.tool_start(&l, indent);
            }
            Msg::ToolEnd(l) => self.talk.tool_end(&l),
            Msg::Todo(line) => self.todo = line,
            Msg::Changed(summary, lines) => {
                if !self.allowed {
                    self.talk.fold(summary, lines);
                }
            }
            Msg::Used(n) => self.status.used = n,
            Msg::Ask(ask, reply) => self.asks.push_back(Asking {
                ask,
                reply,
                down: 0,
                quiet: None,
            }),
        }
    }

    /// 답하고 창을 닫는다. 무엇에 답했는지는 대화에 한 줄로 남긴다.
    fn answer(&mut self, answer: Answer) {
        let Some(a) = self.asks.pop_front() else {
            return;
        };
        let what = a.ask.what.split('\n').next().unwrap_or("");
        self.allowed = !matches!(answer, Answer::No);
        let said = match answer {
            Answer::Yes => a.ask.yes,
            Answer::All => a.ask.all.unwrap_or(""),
            Answer::No => "거부",
        };
        self.talk.say(&format!("{what} → {said}"), 0);
        let _ = a.reply.send(answer);
    }

    pub(crate) fn event(&mut self, e: Event, at: Instant) -> Act {
        match e {
            // 누르고 있는 키의 되풀이는 답이 아니지만 글에는 들어간다.
            Event::Key(k) if k.kind != KeyEventKind::Release => self.key(k, at),
            Event::Paste(s) => self.paste(&s, at),
            _ => Act::None,
        }
    }

    fn paste(&mut self, s: &str, at: Instant) -> Act {
        if let Some(a) = self.asks.front_mut() {
            // 붙여 넣은 글은 답도 아니고 다음 질문도 아니다.
            a.disturbed(at);
            return Act::None;
        }
        self.relax();
        self.insert(&s.replace("\r\n", "\n").replace('\r', "\n"))
    }

    /// Ctrl+C 와 밖에서 온 SIGINT.
    pub(crate) fn interrupt(&mut self) -> Act {
        if self.running.is_some() {
            return Act::Stop;
        }
        if std::mem::replace(&mut self.leaving, true) {
            return Act::Quit;
        }
        self.hint = Some("한 번 더 누르면 끝냅니다");
        Act::None
    }

    fn relax(&mut self) {
        self.leaving = false;
        self.hint = None;
    }

    fn key(&mut self, k: KeyEvent, at: Instant) -> Act {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        if ctrl && matches!(k.code, KeyCode::Char('c' | 'C')) {
            return self.interrupt();
        }
        if !self.asks.is_empty() {
            self.key_to_ask(k, at);
            return Act::None;
        }
        self.relax();
        if let Some(act) = self.key_to_popup(k) {
            return act;
        }
        let page = self.talk_height.saturating_sub(1).max(1).cast_signed();
        match k.code {
            KeyCode::PageUp => self.talk.scroll(page, self.talk_height),
            KeyCode::PageDown => self.talk.scroll(-page, self.talk_height),
            // Shift+Enter 를 구별해 주지 않는 터미널에서는 Alt+Enter 나 Ctrl+J.
            KeyCode::Enter if alt || k.modifiers.contains(KeyModifiers::SHIFT) => {
                return self.insert("\n");
            }
            KeyCode::Char('j') if ctrl => return self.insert("\n"),
            KeyCode::Char('b') if ctrl => {
                // 치던 글은 남는다. 도는 동안에는 명령을 받지 않는다.
                if self.running.is_none() {
                    return Act::Submit("/open".to_owned());
                }
            }
            KeyCode::Char('o') if ctrl => self.talk.unfold(),
            KeyCode::Enter => return self.submit(),
            KeyCode::Char('d') if ctrl => {
                if self.input.text().is_empty() && self.running.is_none() {
                    return Act::Quit;
                }
                return self.edit(Cut::Forward);
            }
            KeyCode::Char('a') if ctrl => return self.go(Move::LineStart),
            KeyCode::Char('e') if ctrl => return self.go(Move::LineEnd),
            KeyCode::Char('u') if ctrl => return self.edit(Cut::ToLineStart),
            KeyCode::Char('k') if ctrl => return self.edit(Cut::ToLineEnd),
            KeyCode::Char('w') if ctrl => return self.edit(Cut::WordBack),
            // Windows 의 AltGr 은 Ctrl+Alt 로 온다 — 글자다.
            KeyCode::Char(c) if ctrl == alt => return self.insert(c.encode_utf8(&mut [0; 4])),
            KeyCode::Backspace if ctrl || alt => return self.edit(Cut::WordBack),
            KeyCode::Backspace => return self.edit(Cut::Back),
            KeyCode::Delete => return self.edit(Cut::Forward),
            KeyCode::Left => return self.go(Move::Left),
            KeyCode::Right => return self.go(Move::Right),
            KeyCode::Up => return self.go(Move::Up),
            KeyCode::Down => return self.go(Move::Down),
            KeyCode::Home => return self.go(Move::LineStart),
            KeyCode::End => return self.go(Move::LineEnd),
            _ => {}
        }
        Act::None
    }

    fn key_to_ask(&mut self, k: KeyEvent, at: Instant) {
        let page = self.ask_height.saturating_sub(1).max(1);
        let Some(a) = self.asks.front_mut() else {
            return;
        };
        // 그릴 때 끝을 넘지 않게 맞춘다.
        match k.code {
            KeyCode::Up => a.down = a.down.saturating_sub(1),
            KeyCode::Down => a.down += 1,
            KeyCode::PageUp => a.down = a.down.saturating_sub(page),
            KeyCode::PageDown => a.down += page,
            KeyCode::Home => a.down = 0,
            KeyCode::End => a.down = usize::MAX / 2,
            _ if !a.listens(at) => a.disturbed(at),
            // 누르고 있던 키의 되풀이와 조합 키는 답이 아니다.
            _ if k.kind != KeyEventKind::Press
                || !(k.modifiers - KeyModifiers::SHIFT).is_empty() => {}
            KeyCode::Char('n' | 'N') | KeyCode::Esc => self.answer(Answer::No),
            // 화면이 낮아 내용이 한 줄도 보이지 않으면 거부만 받는다.
            _ if self.ask_height == 0 => {}
            KeyCode::Char('y' | 'Y') => self.answer(Answer::Yes),
            KeyCode::Char('a' | 'A') if a.ask.all.is_some() => self.answer(Answer::All),
            _ => {}
        }
    }

    fn key_to_popup(&mut self, k: KeyEvent) -> Option<Act> {
        let p = self.popup.as_mut()?;
        let last = p.items.len().saturating_sub(1);
        match k.code {
            KeyCode::Up => p.picked = p.picked.checked_sub(1).unwrap_or(last),
            KeyCode::Down => p.picked = if p.picked == last { 0 } else { p.picked + 1 },
            KeyCode::Esc => {
                self.popup = None;
                self.dismissed = true;
            }
            KeyCode::Tab | KeyCode::Enter if k.modifiers.is_empty() => {
                let insert = p.items.get(p.picked)?.insert.clone();
                // 다 친 명령의 Enter 는 보내기다.
                if k.code == KeyCode::Enter && self.input.before() == insert {
                    return None;
                }
                self.input.complete(p.from, &insert);
                return Some(self.look());
            }
            _ => return None,
        }
        Some(Act::None)
    }

    fn insert(&mut self, s: &str) -> Act {
        if !self.input.insert(s) {
            self.hint = Some("너무 길어 넣지 않았습니다");
        }
        self.dismissed = false;
        self.look()
    }

    fn edit(&mut self, what: Cut) -> Act {
        self.input.cut(what);
        self.dismissed = false;
        self.look()
    }

    fn go(&mut self, to: Move) -> Act {
        self.input.go(to);
        // 기록을 넘기는 중에 창이 떠서 위/아래를 가져가지 않게 — 글을 고치면 다시 연다.
        self.popup = None;
        Act::None
    }

    fn submit(&mut self) -> Act {
        if self.input.text().trim().is_empty() {
            return Act::None;
        }
        if self.running.is_some() {
            self.hint = Some("도는 중에는 보내지 않습니다 — 끝난 뒤 Enter, 멈추려면 Ctrl+C");
            return Act::None;
        }
        self.popup = None;
        self.listed = None;
        Act::Submit(self.input.take())
    }

    /// 커서 앞의 글에 맞는 자동완성을 연다.
    fn look(&mut self) -> Act {
        self.popup = None;
        if self.dismissed {
            return Act::None;
        }
        let (items, from) = match complete::wanted(self.input.before(), self.input.at_end()) {
            // 새로 찾을 때는 폴더를 다시 읽는다.
            None => {
                self.listed = None;
                return Act::None;
            }
            Some(Wanted::Command(typed)) => (complete::commands(typed, &self.custom_commands), 0),
            Some(Wanted::File { at, folder, name }) => match &self.listed {
                Some((f, names)) if f == folder => {
                    let names = names.as_deref().unwrap_or_default();
                    (complete::files(names, folder, name), at)
                }
                _ => {
                    let folder = folder.to_owned();
                    self.listed = Some((folder.clone(), None));
                    return Act::List(folder);
                }
            },
        };
        if !items.is_empty() {
            self.popup = Some(Popup {
                items,
                picked: 0,
                from,
            });
        }
        Act::None
    }

    /// 읽은 이름 — 그 사이 다른 폴더를 찾고 있으면 버린다.
    pub(crate) fn listed(&mut self, folder: &str, names: Vec<String>) {
        if let Some((f, slot)) = &mut self.listed
            && f == folder
        {
            *slot = Some(names);
            let _ = self.look();
        }
    }

    /// 이어 하는 세션의 지난 대화.
    pub(crate) fn past_question(&mut self, s: &str) {
        self.input.remember(s);
        self.talk
            .asked(s, Style::new().fg(Color::Cyan).patch(dim()));
    }

    /// 도움말에 붙일 키 목록.
    pub(crate) fn keys_help(&mut self) {
        self.talk.say(KEYS, 0);
    }
}

const KEYS: &str = "키:
  Enter                보낸다
  Shift+Enter          줄바꿈(구별하지 못하는 터미널에서는 Alt+Enter 나 Ctrl+J)
  위/아래              줄을 옮기고, 끝에서는 보낸 글의 기록
  PageUp/PageDown      대화를 넘겨 본다
  Ctrl+B               띄운 서버의 주소를 연다(/open)
  Ctrl+O               묻지 않고 바꾼 파일의 비교를 펼치고 접는다
  /                    명령 자동완성
  @                    폴더 안 파일 이름 자동완성
  Tab, Esc             자동완성을 고르고, 닫는다
확인 창: y 허용, a 모두 허용, n 이나 Esc 거부, 위/아래·PageUp/PageDown 으로 내용을 넘겨 본다.
창이 뜬 직후에 친 키와 붙여 넣은 글은 답으로 보지 않는다.";
