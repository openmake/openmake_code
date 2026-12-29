//! 작업 폴더를 화면의 값으로 — 나무 한 층, 파일의 글, 파일 이름 모두. 어디까지 보이는지는 엔진(`omk-agent` 의 `browse`)이 정하고, 여기서는 비밀을
//! 가리고 글자를 드러내고 색을 입힌다.

use omk_agent::{Body, Unread};
use omk_bridge_host::visible;
use serde::Serialize;

use crate::code::{self, Line, View};
use crate::key;
use crate::l10n::Strings;
use crate::look::Look;

/// 폴더 하나에서 보일 이름.
const NAMES: usize = 2_000;
/// 한 번에 주는 글.
const LINES: usize = 2_000;
const BYTES: usize = 256 * 1024;
/// 한 줄에서 보일 글자.
const WIDTH: usize = 2_000;

/// 폴더 하나.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Tree {
    pub accepted: bool,
    /// 받지 않은 까닭. 화면의 언어로 되어 있다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub folder: String,
    pub entries: Vec<Entry>,
    pub more: bool,
    /// 가려서 뺀 수.
    pub hidden: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
}

/// 파일의 글 — 한 번에 앞부분만 주고, 이어서 읽는다.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Page {
    pub accepted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub path: String,
    pub state: State,
    /// 파일 전체의 줄 수.
    pub total: usize,
    /// 첫 줄의 번호. 1부터.
    pub from: usize,
    pub lines: Vec<Line>,
    pub more: bool,
    /// 색 없이 주었다.
    pub plain: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Text,
    /// 글이 아니다.
    Binary,
    /// 읽는 상한을 넘는다.
    Big,
    #[default]
    None,
}

/// 파일 이름 모두.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Paths {
    pub accepted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub files: Vec<String>,
    pub more: bool,
    /// 가려서 뺀 수.
    pub hidden: usize,
}

fn why(u: &Unread, s: &Strings) -> String {
    let key = match u {
        Unread::Private => key!("files.private"),
        Unread::Outside => key!("files.outside"),
        Unread::Gone => key!("files.gone"),
        Unread::NotFolder => key!("files.notFolder"),
        Unread::NotFile => key!("files.notFile"),
        // 엔진의 글은 한국어뿐이라 옮기지 않는다.
        Unread::Failed(_) => key!("files.failed"),
    };
    s.get(key).to_owned()
}

/// 이름을 그대로 보여도 되는가. 보이지 않는 글자가 든 이름은 다른 이름으로 속일 수 있고, 바꿔 보이면 그 이름으로 다시 열 수 없다.
fn plain_name(name: &str) -> bool {
    visible::drawn(name) == name && visible::code(name) == name
}

impl Tree {
    pub fn refused(text: String) -> Tree {
        Tree {
            text: Some(text),
            ..Tree::default()
        }
    }

    pub async fn read(look: Look, folder: String) -> Tree {
        let got = match look.desk.tools.listed(&folder, NAMES).await {
            Ok(got) => got,
            Err(e) => {
                return Tree {
                    folder,
                    ..Tree::refused(why(&e, &look.strings))
                };
            }
        };
        let (shown, odd): (Vec<_>, Vec<_>) =
            got.entries.into_iter().partition(|e| plain_name(&e.name));
        Tree {
            accepted: true,
            text: None,
            folder,
            entries: shown
                .into_iter()
                .map(|e| Entry {
                    name: e.name,
                    dir: e.dir,
                })
                .collect(),
            more: got.more,
            hidden: got.hidden + odd.len(),
        }
    }
}

impl Page {
    pub fn refused(text: String) -> Page {
        Page {
            text: Some(text),
            ..Page::default()
        }
    }

    /// `from` 줄(1부터)부터.
    pub async fn read(look: Look, path: String, from: usize) -> Page {
        let from = from.max(1);
        let empty = |state| Page {
            accepted: true,
            path: path.clone(),
            state,
            from,
            ..Page::default()
        };
        let text = match look.desk.tools.body(&path).await {
            Ok(Body::Text(text)) => text,
            Ok(Body::Binary) => return empty(State::Binary),
            Ok(Body::Big) => return empty(State::Big),
            Ok(Body::None) => return empty(State::None),
            Err(e) => {
                return Page {
                    path,
                    from,
                    ..Page::refused(why(&e, &look.strings))
                };
            }
        };
        if text.is_empty() {
            return empty(State::Text);
        }
        // 큰 파일은 오래 걸린다 — 엔진의 일꾼을 잡지 않는다.
        let tools = look.desk.tools.clone();
        let lang = code::of_path(&path);
        let painted = tokio::task::spawn_blocking(move || {
            let text = shown(&text, |t| tools.clean(t));
            let view = View {
                from: from - 1,
                lines: LINES,
                bytes: BYTES,
                width: WIDTH,
            };
            code::paint(lang, &text, view)
        })
        .await;
        let Ok(got) = painted else {
            return Page {
                path,
                from,
                ..Page::refused(look.strings.get(key!("files.failed")).to_owned())
            };
        };
        Page {
            more: from - 1 + got.lines.len() < got.total && !got.lines.is_empty(),
            total: got.total,
            lines: got.lines,
            plain: got.plain,
            ..empty(State::Text)
        }
    }
}

/// 화면에 갈 글. 비밀은 자르기 전에 글 전체에서 가린다 — 자른 뒤에 가리면 경계에 걸친 것이 샌다.
fn shown(text: &str, clean: impl FnOnce(&str) -> String) -> String {
    let text = text.replace("\r\n", "\n");
    // 끝의 줄바꿈 뒤를 빈 줄로 세지 않는다.
    let text = clean(text.strip_suffix('\n').unwrap_or(&text));
    let lines: Vec<String> = text.split('\n').map(visible::code).collect();
    lines.join("\n")
}

impl Paths {
    pub fn refused(text: String) -> Paths {
        Paths {
            text: Some(text),
            ..Paths::default()
        }
    }

    pub async fn read(look: Look) -> Paths {
        match look.desk.tools.found().await {
            Ok(got) => {
                let (files, odd): (Vec<_>, Vec<_>) =
                    got.files.into_iter().partition(|f| plain_name(f));
                Paths {
                    accepted: true,
                    text: None,
                    files,
                    more: got.more,
                    hidden: got.hidden + odd.len(),
                }
            }
            Err(e) => Paths::refused(why(&e, &look.strings)),
        }
    }
}
