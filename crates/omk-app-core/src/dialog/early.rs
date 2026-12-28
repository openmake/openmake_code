//! 준비하는 동안 묻는 것과 지난 대화를 지울지를 이 언어의 말로. 받은 글(주소, 이름, 명령)은 말 속에 끼우지 않고 제 칸에 둔다 — 번역문의 앞뒤 말처럼 읽히지 않는다.

use omk_agent::Access;
use omk_bridge_host::visible;
use omk_desk::early::{self, Early, Extensions, From, Move, Runs, Server};
use omk_desk::received_mcp::{PROJECT_FILE, Source};
use serde::Serialize;

use crate::key;
use crate::l10n::{Strings, Text};
use crate::sessions::Doomed;

/// 우리가 하는 말 하나와, 그 말이 가리키는 받은 글(보이는 꼴, 하나가 한 줄).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FactView {
    pub text: String,
    /// 놓치면 안 되는 말.
    pub warn: bool,
    pub given: Vec<String>,
}

struct Facts<'a> {
    s: &'a Strings,
    out: Vec<FactView>,
}

impl Facts<'_> {
    fn push(&mut self, text: &Text, given: &[String]) -> &mut FactView {
        let given = given.iter().map(|g| visible::name_plain(g)).collect();
        let at = self.out.len();
        self.out.push(FactView {
            text: self.s.text(text),
            warn: false,
            given,
        });
        &mut self.out[at]
    }

    fn say(&mut self, key: &'static str) {
        self.push(&Text::key(key), &[]);
    }

    fn warn(&mut self, key: &'static str, given: &[String]) {
        self.push(&Text::key(key), given).warn = true;
    }

    /// 받은 글이 없으면 말도 하지 않는다.
    fn given(&mut self, key: &'static str, given: &[String]) {
        if !given.is_empty() {
            self.push(&Text::key(key), given);
        }
    }

    /// 이름이 여럿이면 한 줄에 잇는다.
    fn names(&mut self, key: &'static str, names: &[&str]) {
        if !names.is_empty() {
            self.given(key, &[names.join(", ")]);
        }
    }
}

pub fn facts(what: &Early, s: &Strings) -> Vec<FactView> {
    let mut f = Facts { s, out: Vec::new() };
    match what {
        Early::Move(m) => return moving(m, s),
        Early::Project(p) => extensions(p, &mut f),
        Early::Mcp(m) => server(m, &mut f),
    }
    f.out
}

/// 대화를 다른 곳으로 이을 때.
pub fn moving(m: &Move, s: &Strings) -> Vec<FactView> {
    let mut f = Facts { s, out: Vec::new() };
    match &m.from {
        From::Unknown => f.say(key!("early.fromUnknown")),
        From::OpenMake => f.say(key!("early.fromOpenMake")),
        From::At(old) => f.given(key!("early.from"), std::slice::from_ref(old)),
    }
    f.warn(key!("early.to"), std::slice::from_ref(&m.to));
    f.out
}

/// 지난 대화를 지울 때.
pub fn deleting(d: &Doomed, s: &Strings) -> Vec<FactView> {
    let mut f = Facts { s, out: Vec::new() };
    if let Some(one) = &d.one {
        if one.title.is_empty() {
            f.say(key!("chat.past.untitled"));
        } else {
            f.given(
                key!("chat.delete.question"),
                std::slice::from_ref(&one.title),
            );
        }
        if !one.when.is_empty() {
            f.given(key!("chat.delete.when"), std::slice::from_ref(&one.when));
        }
    }
    f.given(key!("said.from.folder"), d.folder.as_slice());
    if d.one.is_none() {
        f.say(key!("chat.delete.keeps"));
    }
    f.warn(key!("chat.delete.undo"), &[]);
    f.say(key!("chat.delete.stays"));
    f.out
}

fn extensions(p: &Extensions, f: &mut Facts) {
    if p.again {
        f.say(key!("early.again"));
    }
    f.given(key!("early.folder"), std::slice::from_ref(&p.folder));
    f.say(key!("early.instructs"));
    if p.edits_ask {
        f.say(key!("early.asksAll"));
    } else {
        f.warn(key!("early.asksCommands"), &[]);
    }
    let skills: Vec<&str> = p.listed.skills.iter().map(String::as_str).collect();
    f.names(key!("early.skills"), &skills);
    for (key, plan) in [
        (key!("early.commands"), false),
        (key!("early.commandsPlan"), true),
    ] {
        let of = p.listed.commands.iter().filter(|(_, p)| *p == plan);
        let names: Vec<String> = of.map(|(name, _)| format!("/{name}")).collect();
        f.names(key, &names.iter().map(String::as_str).collect::<Vec<_>>());
    }
    for a in &p.listed.agents {
        let key = match a.access {
            Access::ReadOnly => key!("early.agentRead"),
            Access::Full => key!("early.agentFull"),
        };
        let text = Text::with(key, a.steps.to_string());
        f.push(&text, std::slice::from_ref(&a.name));
        f.given(key!("early.agentModel"), a.model.as_slice());
    }
}

/// 띄울 것과 붙을 곳을 먼저 둔다 — 내려 보는 창이라 끝에 두면 처음 화면에서 보이지 않는다.
fn server(m: &Server, f: &mut Facts) {
    let name = std::slice::from_ref(&m.name);
    match &m.source {
        Source::Project => {
            f.push(&Text::with(key!("early.serverFolder"), PROJECT_FILE), name);
        }
        Source::Bundle(bundle) => {
            f.given(key!("early.bundle"), std::slice::from_ref(bundle));
            f.given(key!("early.serverBundle"), name);
        }
    }
    let vars: Vec<&str> = m.vars.iter().map(String::as_str).collect();
    match &m.runs {
        Runs::Local { command, folder } => {
            f.given(key!("early.command"), &[early::line(command)]);
            f.given(key!("early.cwd"), folder.as_slice());
            f.warn(key!("early.confined"), &[]);
            f.say(key!("early.asksChanged"));
            f.given(key!("early.env"), &m.assigned());
            f.names(key!("early.envFilled"), &vars);
        }
        Runs::Remote { address } => {
            f.given(key!("early.address"), std::slice::from_ref(address));
            f.say(key!("early.remote"));
            f.given(key!("early.headers"), &m.assigned());
            f.names(key!("early.headersFilled"), &vars);
        }
    }
}
