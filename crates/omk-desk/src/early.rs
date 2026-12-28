//! 준비하는 동안 묻는 것 — 화면마다 제 말로 적을 수 있게 값으로 나른다. 터미널의 글은 [`Early::told`] 가 만든다.
//! 값은 받은 그대로다. 보이는 쪽이 숨은 글자를 보이는 꼴로 바꾸고, 우리가 하는 말과 섞이지 않게 제 줄에 둔다.

use omk_agent::Access;
use omk_bridge_host::visible;
use omk_mcp::{ServerKind, UntrustedServer};

use crate::received::Project;
use crate::received_mcp::Source;
use crate::window::Window;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Early {
    /// 세션을 다른 곳으로 잇는다 — 지금까지의 대화가 그리로 나간다.
    Move(Move),
    /// 이 폴더의 글 확장을 쓴다.
    Project(Extensions),
    /// 받은 MCP 서버 하나를 쓴다.
    Mcp(Server),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Move {
    pub from: From,
    pub to: String,
}

/// 세션이 마지막으로 붙은 곳.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum From {
    /// 기록이 깨져 모른다.
    Unknown,
    /// 다른 서버와 나눴다는 기록이 없다.
    OpenMake,
    At(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Extensions {
    pub folder: String,
    /// 전에 답한 뒤로 구성이 바뀌었다.
    pub again: bool,
    /// 파일 변경도 묻는가.
    pub edits_ask: bool,
    pub listed: Listed,
}

/// 모델에 지시로 전해질 글의 이름들.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listed {
    pub skills: Vec<String>,
    /// 이름(`/` 없이)과, 계획 모드로 도는가.
    pub commands: Vec<(String, bool)>,
    pub agents: Vec<Agent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    pub name: String,
    pub access: Access,
    pub steps: usize,
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub source: Source,
    pub name: String,
    pub runs: Runs,
    /// 자식의 환경이나 머리말의 (이름, 값) — 적힌 그대로.
    pub written: Vec<(String, String)>,
    /// 위에서 값을 채울 이 PC 의 환경 변수.
    pub vars: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Runs {
    /// 가둬서 띄울 명령. `folder` 는 정해진 현재 폴더.
    Local {
        command: Vec<String>,
        folder: Option<String>,
    },
    Remote {
        address: String,
    },
}

impl Early {
    /// 터미널의 글. 한 화면(칸, 줄)에 다 보일 수 없으면 `None` — 다 보지 못한 것을 허락하지 않게 묻지 않는다.
    pub fn told(&self, size: (usize, usize)) -> Option<String> {
        match self {
            Early::Move(m) => Some(m.told()),
            Early::Project(p) => p.told(Window::sized(size)),
            Early::Mcp(s) => s.told(Window::sized(size)),
        }
    }
}

impl Move {
    pub fn told(&self) -> String {
        let was = match &self.from {
            From::Unknown => {
                "이 세션은 마지막에 어느 서버와 나눈 대화인지 알 수 없습니다(기록이 깨졌습니다)."
                    .to_owned()
            }
            From::OpenMake => {
                "이 세션은 OpenMake 서버와 나눈 대화입니다(다른 서버와 나눴다는 기록이 없습니다)."
                    .to_owned()
            }
            From::At(old) => format!("이 세션은 {} 로 나눈 대화입니다.", visible::line(old)),
        };
        format!(
            "{was} 이어 가면 지금까지의 대화(읽은 파일 내용 포함)가 {} 로 나갑니다.",
            visible::line(&self.to)
        )
    }
}

impl Extensions {
    fn told(&self, mut w: Window) -> Option<String> {
        if self.again {
            w.say("지난번에 답한 뒤로 구성이 바뀌어 다시 묻습니다");
        }
        w.say("이 폴더에 확장이 있습니다");
        w.given(&self.folder);
        self.listed.told(&mut w, self.edits_ask);
        w.text()
    }
}

impl Listed {
    pub fn of(p: &Project) -> Listed {
        let plan = |m: Option<Access>| m == Some(Access::ReadOnly);
        let agents = p.agents.iter().map(|a| Agent {
            name: a.name.clone(),
            access: a.access,
            steps: a.max_steps,
            model: a.model.clone(),
        });
        Listed {
            skills: p.skills.iter().map(|s| s.id.clone()).collect(),
            commands: p
                .commands
                .iter()
                .map(|c| (c.name.clone(), plan(c.mode)))
                .collect(),
            agents: agents.collect(),
        }
    }

    /// 허락 창에 무엇이 들었는지 적는다. `edits_ask` 는 파일 변경도 묻는가.
    pub fn told(&self, w: &mut Window, edits_ask: bool) {
        let asks = if edits_ask {
            "명령 실행은 그대로 묻습니다. 파일 변경도 --auto-edit 이 아니면 묻습니다."
        } else {
            "명령 실행은 그대로 묻습니다. 파일 변경은 묻지 않고 합니다."
        };
        w.say(&format!(
            "허락하면 아래의 글들이 모델에 지시로 전해질 수 있습니다. 권한은 주지 못합니다 — {asks}"
        ));
        let commands = self.commands.iter().map(|(name, plan)| {
            let plan = if *plan { "(계획 모드)" } else { "" };
            format!("/{name}{plan}")
        });
        let agents = self.agents.iter().map(|a| {
            let access = match a.access {
                Access::ReadOnly => "읽기만, ",
                Access::Full => "모든 도구, ",
            };
            let model = a.model.as_ref().map(|m| format!(", 모델 {m}"));
            let model = model.unwrap_or_default();
            format!("{}({access}단계 {}{model})", a.name, a.steps)
        });
        let rows: [(&str, Vec<String>); 3] = [
            ("스킬", self.skills.clone()),
            ("명령", commands.collect()),
            ("하위 에이전트", agents.collect()),
        ];
        for (kind, names) in rows.iter().filter(|(_, names)| !names.is_empty()) {
            w.say(kind);
            w.given(&names.join(", "));
        }
    }
}

impl Server {
    /// 띄우거나 붙는 법을 모르는 종류면 `None`.
    pub(crate) fn of(source: &Source, s: &UntrustedServer, folder: &str) -> Option<Server> {
        let mut vars: Vec<String> = s.uses().iter().map(|(var, _)| var.clone()).collect();
        vars.sort_unstable();
        vars.dedup();
        let runs = match s.kind() {
            ServerKind::Local(l) => Runs::Local {
                command: l.command().to_vec(),
                folder: (*source == Source::Project).then(|| folder.to_owned()),
            },
            ServerKind::Remote(r) => Runs::Remote {
                address: r.address().to_owned(),
            },
            _ => return None,
        };
        Some(Server {
            source: source.clone(),
            name: s.name().to_owned(),
            runs,
            written: s.written().to_vec(),
            vars,
        })
    }

    /// `이름=값` 의 줄들.
    pub fn assigned(&self) -> Vec<String> {
        let line = |(key, value): &(String, String)| format!("{key}={}", word(value));
        self.written.iter().map(line).collect()
    }

    /// 허락 창의 글 — 무엇을 띄우고 어떤 값이 어디로 가는지. 띄울 것은 물음 바로 위에 둔다.
    fn told(&self, mut w: Window) -> Option<String> {
        w.say(&format!(
            "{} 에 MCP 서버가 있습니다: {}",
            self.source.told(),
            self.name
        ));
        let written = |w: &mut Window, what: &str| {
            let lines = self.assigned();
            if !lines.is_empty() {
                w.say(what);
            }
            lines.iter().for_each(|l| w.given(l));
        };
        let filled = |w: &mut Window, what: &str| {
            if !self.vars.is_empty() {
                w.say(what);
                w.given(&self.vars.join(", "));
            }
        };
        match &self.runs {
            Runs::Local { command, folder } => {
                w.say(
                    "가둬서 띄웁니다 — 작업 폴더에는 쓸 수 있습니다. 네트워크는 막지 않아 읽을 수 있는 파일을 밖으로 보낼 수도 있습니다.",
                );
                w.say(
                    "이 항목이 바뀌면 다시 묻습니다. 명령이 부르는 파일이 바뀐 것은 알지 못합니다.",
                );
                written(&mut w, "이 프로그램에 넘길 환경 변수(적힌 그대로)");
                filled(&mut w, "위에서 값을 채워 넘길 이 PC 의 환경 변수");
                if let Some(folder) = folder {
                    w.say("현재 폴더");
                    w.given(folder);
                }
                w.say("띄울 명령");
                w.given(&line(command));
            }
            Runs::Remote { address } => {
                w.say("도구를 부르면 그 인자가 이 주소로 갑니다. 부를 때마다 묻습니다. 이 항목이 바뀌면 다시 묻습니다.");
                written(&mut w, "보낼 머리말(적힌 그대로)");
                filled(&mut w, "위에서 값을 채워 보낼 이 PC 의 환경 변수");
                w.say("붙을 주소");
                w.given(address);
            }
        }
        w.text()
    }
}

/// 명령 한 줄.
pub fn line(command: &[String]) -> String {
    let words: Vec<String> = command.iter().map(|w| word(w)).collect();
    words.join(" ")
}

/// 명령의 낱말 — 빈 칸이나 따옴표가 있으면 어디까지가 한 낱말인지 보이게 감싼다.
fn word(w: &str) -> String {
    let plain = |c: char| !c.is_whitespace() && !"\"'\\`$;|&<>()*?#".contains(c);
    if !w.is_empty() && w.chars().all(plain) {
        w.to_owned()
    } else {
        format!("{w:?}")
    }
}
