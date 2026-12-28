//! 로컬 에이전트의 사용자 설정 — `~/.openmake/agent.json` 하나뿐이다.
//!
//! 여기에는 띄울 명령(MCP 서버)과 권한이 있다. 그래서 받은 저장소가 정할 수 없게 작업 폴더의 파일은 보지 않고(`.openmake/`·`opencode.json` 등),
//! 홈을 작업 폴더로 열어 이 파일이 폴더 안에 들어오면 이 파일도 쓰지 않는다. 모르는 키는 거절한다 — 건 제한이 걸리지 않은 것을 모르게 된다.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use omk_agent::{Access, GUIDE_MAX_BYTES, Guide, McpGrant, Subagent};
use omk_bridge_core::realpath;
use omk_mcp::McpConfig;
use serde_json::{Map, Value, json};

use crate::json_help;
use crate::private_file::read_text;

pub const FILE: &str = "agent.json";
const SHOWN: &str = "~/.openmake/agent.json";
const GUIDE: &str = "AGENTS.md";
const FILE_MAX: u64 = 1 << 20;
const AGENT_NAME_MAX: usize = 32;
/// 시스템 프롬프트와 도구 정의만으로 2천 토큰쯤 쓴다.
pub const CONTEXT_MIN: usize = 4096;

#[derive(Debug)]
pub struct Settings {
    pub model: Option<String>,
    pub context_tokens: Option<usize>,
    pub max_steps: Option<usize>,
    /// 파일 변경을 묻지 않는다.
    pub auto_edit: bool,
    pub mcp: McpConfig,
    pub mcp_allow: BTreeMap<String, McpGrant>,
    pub subagents: Vec<Subagent>,
    pub tools: ToolSwitches,
    pub rsi: Rsi,
    /// 설정 파일에서 읽었다 — 아니면 모두 기본값이고, 꺼져 있는 것도 사용자가 끈 것이 아니다.
    pub told: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ToolSwitches {
    pub skill: Option<bool>,
    pub todo: Option<bool>,
    pub server: Option<bool>,
}

/// 자기개선(RSI)에 참여하는 정도 — 저마다 따로 켜고, 기본은 모두 꺼짐이다.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Rsi {
    /// 실행 결과의 신호를 이 PC 에 쌓는다(`evidence`).
    pub record: bool,
    /// 쌓은 신호를 서버에 올린다.
    pub upload: bool,
    /// 서버가 승격한 지침을 받아 시스템 프롬프트에 넣는다.
    pub inject: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            model: None,
            context_tokens: None,
            max_steps: None,
            auto_edit: false,
            mcp: McpConfig::default(),
            mcp_allow: BTreeMap::new(),
            subagents: Subagent::defaults(),
            tools: ToolSwitches::default(),
            rsi: Rsi::default(),
            told: false,
        }
    }
}

/// 객체 하나 — 꺼낸 키는 지운다. 남는 것이 모르는 키다.
pub struct Fields {
    pub at: String,
    pub left: Map<String, Value>,
    /// 꺼내 본 키 — 쓸 수 있는 것이다.
    known: Vec<String>,
}

impl Fields {
    pub fn new(at: &str, v: Value) -> Result<Fields, String> {
        match v {
            Value::Object(left) => Ok(Fields {
                at: at.to_owned(),
                left,
                known: Vec::new(),
            }),
            _ => Err(format!("{at}: 객체가 아닙니다")),
        }
    }

    pub fn take(&mut self, k: &str) -> Option<Value> {
        self.known.push(k.to_owned());
        self.left.remove(k)
    }

    /// 안의 객체 — 없으면 빈 것.
    pub fn inner(&mut self, k: &str) -> Result<Fields, String> {
        let v = self.take(k).unwrap_or_else(|| json!({}));
        Fields::new(&self.name(k), v)
    }

    pub fn name(&self, k: &str) -> String {
        if self.at == SHOWN {
            k.to_owned()
        } else {
            format!("{}.{k}", self.at)
        }
    }

    pub fn text(&mut self, k: &str) -> Result<Option<String>, String> {
        match self.take(k) {
            None => Ok(None),
            Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(s)),
            Some(_) => Err(format!("{}: 비지 않은 글이어야 합니다", self.name(k))),
        }
    }

    pub fn number(&mut self, k: &str, min: usize) -> Result<Option<usize>, String> {
        let Some(v) = self.take(k) else {
            return Ok(None);
        };
        let bare = unquoted(&v);
        v.as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n >= min)
            .map(Some)
            .ok_or_else(|| format!("{}: {min} 이상의 정수여야 합니다{bare}", self.name(k)))
    }

    /// 켜고 끄는 값 — 없으면 꺼짐.
    pub fn switch(&mut self, k: &str) -> Result<bool, String> {
        Ok(self.maybe_switch(k)?.unwrap_or(false))
    }

    /// 적지 않았으면 `None`.
    pub fn maybe_switch(&mut self, k: &str) -> Result<Option<bool>, String> {
        match self.take(k) {
            None => Ok(None),
            Some(Value::Bool(b)) => Ok(Some(b)),
            Some(v) => Err(format!(
                "{}: true 또는 false 여야 합니다{}",
                self.name(k),
                unquoted(&v)
            )),
        }
    }

    /// 정해진 낱말 중 하나.
    fn word<T: Copy>(&mut self, k: &str, words: [(&str, T); 2]) -> Result<Option<T>, String> {
        match self.take(k) {
            None => Ok(None),
            Some(v) => word(&self.name(k), &v, words).map(Some),
        }
    }

    /// 모르는 키 대신 적을 것.
    fn instead(&self, k: &str) -> String {
        let plain = |s: &str| -> String {
            let letters = s.chars().filter(char::is_ascii_alphanumeric);
            letters.map(|c| c.to_ascii_lowercase()).collect()
        };
        let k = plain(k);
        if self.at == SHOWN && k == "providers" {
            return "모델 서버는 ~/.openmake/providers.json 에 적습니다".to_owned();
        }
        if self.at == SHOWN && k == "mcpservers" {
            return r#"MCP 서버는 "mcp": {"servers": {"이름": {"type": "local", "command": ["명령", "인자"]}}} 로 적습니다"#.to_owned();
        }
        let near = |known: &&String| {
            let known = plain(known);
            k.len() >= 4 && (known.starts_with(&k) || k.starts_with(&known))
        };
        match self.known.iter().find(near) {
            Some(known) => format!("{known:?} 로 적으세요"),
            None => format!("쓸 수 있는 것: {}", self.known.join(", ")),
        }
    }

    pub fn done(self) -> Result<(), String> {
        match self.left.keys().next() {
            None => Ok(()),
            Some(k) => Err(format!(
                "모르는 키입니다: {:?} — {}",
                self.name(&crate::providers::shown_name(k)),
                self.instead(k)
            )),
        }
    }
}

/// 숫자나 true 를 글로 적었을 때.
fn unquoted(v: &Value) -> &'static str {
    if v.is_string() {
        "(따옴표 없이)"
    } else {
        ""
    }
}

fn word<T: Copy>(at: &str, v: &Value, words: [(&str, T); 2]) -> Result<T, String> {
    let [(a, _), (b, _)] = words;
    words
        .iter()
        .find(|(w, _)| v == w)
        .map(|(_, t)| *t)
        .ok_or_else(|| format!("{at}: \"{a}\" 또는 \"{b}\" 여야 합니다"))
}

const ASK: [(&str, bool); 2] = [("ask", false), ("allow", true)];

/// `"allow"`(서버 전체) 또는 `{"<도구>": "allow"|"ask"}`.
fn grants(f: Fields, mcp: &McpConfig) -> Result<BTreeMap<String, McpGrant>, String> {
    let mut out = BTreeMap::new();
    for (server, v) in f.left {
        let at = format!("{}.{server}", f.at);
        if !mcp.servers().iter().any(|s| s.name() == server) {
            // 틀린 서버의 이름이면 전체를 거절하지 않는다 — 그 서버는 뜨지 않으니 권한도 쓰지 않는다.
            if mcp.broken().iter().any(|b| b.name == server) {
                continue;
            }
            return Err(format!("{at:?}: mcp.servers 에 없는 서버입니다"));
        }
        if let Value::Object(tools) = v {
            let mut names = BTreeSet::new();
            for (tool, v) in tools {
                if word(&format!("{at}.{tool}"), &v, ASK)? {
                    names.insert(tool);
                }
            }
            out.insert(server, McpGrant::Tools(names));
        } else if word(&at, &v, ASK)? {
            out.insert(server, McpGrant::Server);
        }
    }
    Ok(out)
}

pub fn valid_agent_name(n: &str) -> bool {
    let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_';
    !n.is_empty() && n.len() <= AGENT_NAME_MAX && n.bytes().all(ok)
}

/// 기본 종류를 고치거나 새 종류를 더한다.
fn subagents(f: Fields) -> Result<Vec<Subagent>, String> {
    let mut all = Subagent::defaults();
    for (name, v) in f.left {
        let at = format!("{}.{name}", f.at);
        if !valid_agent_name(&name) {
            return Err(format!(
                "{at:?}: 이름은 영문 소문자·숫자·-·_ {AGENT_NAME_MAX}자 이하여야 합니다"
            ));
        }
        let mut f = Fields::new(&at, v)?;
        let description = f.text("description")?;
        let access = f.word(
            "tools",
            [("read_only", Access::ReadOnly), ("all", Access::Full)],
        )?;
        let slot = match all.iter().position(|a| a.name == name) {
            Some(i) => &mut all[i],
            None => {
                let (Some(description), Some(access)) = (description.clone(), access) else {
                    return Err(format!(
                        "{at}: 새 하위 에이전트에는 description 과 tools 가 있어야 합니다"
                    ));
                };
                // 단계 상한의 기본값은 `general` 과 같다.
                all.push(Subagent {
                    name,
                    description,
                    prompt: String::new(),
                    access,
                    ..all[1].clone()
                });
                let last = all.len() - 1;
                &mut all[last]
            }
        };
        if let Some(d) = description {
            slot.description = d;
        }
        slot.access = access.unwrap_or(slot.access);
        slot.prompt = f.text("prompt")?.unwrap_or_default();
        slot.model = f.text("model")?;
        slot.context_tokens = f.number("context_tokens", CONTEXT_MIN)?;
        slot.max_steps = f.number("max_steps", 1)?.unwrap_or(slot.max_steps);
        f.done()?;
    }
    Ok(all)
}

fn rsi(mut f: Fields) -> Result<Rsi, String> {
    let r = Rsi {
        record: f.switch("record_evidence")?,
        upload: f.switch("upload_evidence")?,
        inject: f.switch("inject_guidance")?,
    };
    f.done()?;
    if r.upload && !r.record {
        return Err(
            "rsi.upload_evidence: 올리려면 record_evidence 도 켜야 합니다(끄려면 둘 다 false)"
                .to_owned(),
        );
    }
    Ok(r)
}

fn tool_switches(mut f: Fields) -> Result<ToolSwitches, String> {
    let switches = ToolSwitches {
        skill: f.maybe_switch("skill")?,
        todo: f.maybe_switch("todo")?,
        server: f.maybe_switch("server")?,
    };
    f.done()?;
    Ok(switches)
}

fn parse(text: &str, env: &dyn Fn(&str) -> Option<String>) -> Result<Settings, String> {
    let mut f = Fields::new(SHOWN, json_help::read(text)?)?;
    let mcp = match f.take("mcp") {
        Some(m) => {
            let text = json!({"mcp": m}).to_string();
            McpConfig::parse_with(&text, env).map_err(|e| e.to_string())?
        }
        None => McpConfig::default(),
    };
    let mut permissions = f.inner("permissions")?;
    let settings = Settings {
        model: f.text("model")?,
        context_tokens: f.number("context_tokens", CONTEXT_MIN)?,
        max_steps: f.number("max_steps", 1)?,
        auto_edit: permissions.word("file_changes", ASK)?.unwrap_or(false),
        mcp_allow: grants(permissions.inner("mcp")?, &mcp)?,
        subagents: subagents(f.inner("agents")?)?,
        tools: tool_switches(f.inner("tools")?)?,
        rsi: rsi(f.inner("rsi")?)?,
        told: true,
        mcp,
    };
    permissions.done()?;
    f.done()?;
    Ok(settings)
}

/// `~/.openmake` 가 작업 폴더 안에 있는가 — 홈이나 그 위를 작업 폴더로 열었을 때다.
/// 둘 다 같은 꼴로 푼 뒤 견준다 — Windows 의 `\\?\` 접두가 한쪽에만 있으면 안의 것도 밖으로 보인다.
pub fn inside(base: &Path, folder: &str) -> bool {
    let Ok(base) = realpath::native(base) else {
        return false;
    };
    let real = realpath::native(folder);
    Path::new(&base).starts_with(real.as_deref().unwrap_or(folder))
}

/// 설정과 알릴 것. 파일이 없으면 기본값, 있는데 쓸 수 없으면 오류다 — 설정이 빠진 채 도는 것을 모르지 않게.
/// `{env:이름}` 은 `env` 로 푼다.
pub fn load(
    base: &Path,
    folder: &str,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<(Settings, Option<String>), String> {
    if inside(base, folder) {
        let there = base.join(FILE).symlink_metadata().is_ok();
        let notice = there.then(|| {
            format!("작업 폴더 안의 파일은 설정이 될 수 없어 {SHOWN} 을 쓰지 않습니다(MCP 서버와 권한 설정 없이 돕니다)")
        });
        return Ok((Settings::default(), notice));
    }
    let text = read_text(base, FILE, FILE_MAX, true);
    let settings = match text.map_err(|e| format!("설정 파일 — {e}"))? {
        Some(t) => parse(&t, env).map_err(|e| format!("설정 파일 {SHOWN} — {e}"))?,
        None => Settings::default(),
    };
    Ok((settings, None))
}

/// 사용자의 `~/.openmake/AGENTS.md`. 작업 폴더 안이면 보지 않는다(`.openmake` 는 읽지 않는 자리다).
pub fn user_guide(base: &Path, folder: &str) -> Result<Option<Guide>, String> {
    if inside(base, folder) {
        return Ok(None);
    }
    // 길면 붙일 때 자른다 — 여기서는 터무니없이 큰 것만 막는다.
    let max = GUIDE_MAX_BYTES as u64 * 16;
    let text = read_text(base, GUIDE, max, false).map_err(|e| format!("지침 파일 — {e}"))?;
    Ok(text.map(|text| Guide {
        name: format!("~/.openmake/{GUIDE}"),
        text,
    }))
}

#[cfg(test)]
#[path = "agent_config_tests.rs"]
mod tests;
