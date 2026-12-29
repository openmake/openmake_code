//! 트레이 메뉴의 모양 — 상태에서 만든다(0.7.2 `MenuContent` 와 같은 항목·차례·조건). 껍데기는 이 모양을 그리고 누른 단추의 [`Pick`] 을 돌려준다.

use std::path::Path;

use omk_bridge_host::visible;

use serde::{Deserialize, Serialize};

use crate::key;
use crate::l10n::{Strings, Text};

/// 메뉴에서 고른 일. 껍데기는 이것을 그대로 메뉴 항목의 식별자로 쓴다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pick {
    OpenFolder(String),
    Disconnect(String),
    DisconnectAll,
    Retry,
    ChooseFolder,
    ClearAutoApprove,
    BrowserControl(bool),
    BrowserStop,
    /// 이 PC 의 대화 창.
    Chat,
    /// 도는 대화를 창을 열지 않고 멈춘다.
    ChatStop,
    Tasks,
    Web,
    CheckUpdates,
    Settings,
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// 누를 수 없는 글.
    Label(String),
    Separator,
    Button(String, Pick),
    Submenu(String, Vec<Item>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Menu {
    pub items: Vec<Item>,
    pub tooltip: String,
    /// 폴더가 하나라도 연결돼 있다(아이콘을 정한다).
    pub connected: bool,
}

/// 업데이트 항목이 말하는 것. 항목은 언제나 하나이고 누르면 언제나 [`Pick::CheckUpdates`] 다.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Update {
    #[default]
    Check,
    /// 확인해 둔 새 판 — 물음에 "나중에" 라고 답한 뒤에도 남는다.
    Available(String),
    /// 서명을 확인하지 못해 받지 않은 새 판 — 자동 확인은 창을 띄우지 않으므로 여기서만 드러난다.
    Refused(String),
    Fetching(String),
}

/// 메뉴를 정하는 상태.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State<'a> {
    pub status: &'a Text,
    /// 연결된 폴더와 그 상태.
    pub folders: Vec<(&'a str, Option<&'a Text>)>,
    pub blocked: bool,
    pub auto_approve: usize,
    pub browser_enabled: bool,
    pub user_control: bool,
    /// 사용자가 허용한 서버라 암호화 없이 붙는다.
    pub insecure: bool,
    /// 이 PC 의 대화가 여는 중이거나 도는 중이다.
    pub chatting: bool,
    pub update: &'a Update,
}

/// 메뉴에 보이는 폴더 이름 — 마지막 구간. 전체 경로는 하위 메뉴에만 있다.
fn folder_name(folder: &str) -> String {
    let name = Path::new(folder)
        .file_name()
        .map_or_else(|| folder.into(), |n| n.to_string_lossy());
    visible::line(&name)
}

pub fn build(m: &State<'_>, s: &Strings) -> Menu {
    let button = |k: &'static str, p: Pick| Item::Button(s.get(k).to_owned(), p);
    let status = |t: &Text| s.text(&Text::Key(key!("menu.status"), vec![t.clone()]));
    let mut items = Vec::new();
    let connected = !m.folders.is_empty();
    if !connected {
        items.push(Item::Label(status(m.status)));
    }
    for (f, st) in &m.folders {
        let mut sub = vec![Item::Label(visible::line(f))];
        sub.extend(st.map(|t| Item::Label(status(t))));
        sub.push(button(
            key!("menu.openInFinder"),
            Pick::OpenFolder((*f).to_owned()),
        ));
        sub.push(button(
            key!("menu.disconnect"),
            Pick::Disconnect((*f).to_owned()),
        ));
        let title = s.text(&Text::with(key!("menu.folder"), folder_name(f)));
        items.push(Item::Submenu(title, sub));
    }
    if m.insecure {
        items.push(Item::Label(s.get(key!("menu.insecure")).to_owned()));
    }
    if m.blocked {
        items.push(button(key!("menu.retry"), Pick::Retry));
    }
    items.push(Item::Separator);
    items.push(button(
        if connected {
            key!("menu.addFolder")
        } else {
            key!("menu.connectFolder")
        },
        Pick::ChooseFolder,
    ));
    if m.folders.len() > 1 {
        items.push(button(key!("menu.disconnectAll"), Pick::DisconnectAll));
    }
    if m.auto_approve > 0 {
        let label = Text::with(key!("menu.clearAutoApprove"), m.auto_approve.to_string());
        items.push(Item::Button(s.text(&label), Pick::ClearAutoApprove));
    }
    if m.browser_enabled && connected {
        items.push(if m.user_control {
            button(key!("menu.browser.release"), Pick::BrowserControl(false))
        } else {
            button(key!("menu.browser.takeover"), Pick::BrowserControl(true))
        });
        items.push(button(key!("menu.browser.stop"), Pick::BrowserStop));
    }
    items.push(Item::Separator);
    items.push(if m.chatting {
        let sub = vec![
            button(key!("menu.chatOpen"), Pick::Chat),
            button(key!("menu.chatStop"), Pick::ChatStop),
        ];
        Item::Submenu(s.get(key!("menu.chatRunning")).to_owned(), sub)
    } else {
        button(key!("menu.chat"), Pick::Chat)
    });
    items.push(button(key!("menu.openTasks"), Pick::Tasks));
    items.push(button(key!("menu.openWeb"), Pick::Web));
    let update = match m.update {
        Update::Check => Text::key(key!("menu.checkUpdates")),
        Update::Available(v) => Text::with(key!("menu.installUpdate"), v.clone()),
        Update::Refused(v) => Text::with(key!("menu.refusedUpdate"), v.clone()),
        Update::Fetching(v) => Text::with(key!("menu.fetchingUpdate"), v.clone()),
    };
    items.push(Item::Button(s.text(&update), Pick::CheckUpdates));
    items.push(button(key!("menu.settings"), Pick::Settings));
    items.push(Item::Separator);
    items.push(button(key!("menu.quit"), Pick::Quit));
    let tip = match m.folders.as_slice() {
        [] => s.text(m.status),
        f => f
            .iter()
            .map(|(p, _)| folder_name(p))
            .collect::<Vec<_>>()
            .join(", "),
    };
    Menu {
        items,
        tooltip: format!("{} — {tip}", crate::identity::APP_NAME),
        connected,
    }
}

#[cfg(test)]
mod tests {
    use super::{Item, Menu, Pick, State, Update, build};
    use crate::l10n::{Lang, Strings, Text};

    fn state(status: &Text) -> State<'_> {
        State {
            status,
            folders: vec![],
            blocked: false,
            auto_approve: 0,
            browser_enabled: true,
            user_control: false,
            insecure: false,
            chatting: false,
            update: &Update::Check,
        }
    }

    fn labels(m: &Menu) -> Vec<String> {
        m.items
            .iter()
            .map(|i| match i {
                Item::Label(s) | Item::Button(s, _) | Item::Submenu(s, _) => s.clone(),
                Item::Separator => "-".into(),
            })
            .collect()
    }

    #[test]
    fn nothing_connected() {
        let st = Text::key("status.idle");
        let m = build(&state(&st), &Strings::new(Lang::Ko));
        assert_eq!(
            labels(&m),
            [
                "상태: 미연결",
                "-",
                "작업 폴더 연결…",
                "-",
                "OpenMake Code 열기 (미리 보기)…",
                "작업 보기…",
                "웹에서 열기",
                "업데이트 확인…",
                "설정…",
                "-",
                "종료"
            ]
        );
        assert!(!m.connected);
        assert_eq!(m.tooltip, "OpenMake Code — 미연결");
    }

    #[test]
    fn the_update_item_says_what_it_will_do() {
        let st = Text::key("status.idle");
        for (u, label) in [
            (Update::Check, "업데이트 확인…"),
            (Update::Available("1.2.3".into()), "새 버전 v1.2.3 설치…"),
            (
                Update::Refused("1.2.3".into()),
                "새 버전 v1.2.3 의 서명을 확인하지 못함…",
            ),
            (Update::Fetching("1.2.3".into()), "새 버전 v1.2.3 받는 중…"),
        ] {
            let mut s = state(&st);
            s.update = &u;
            let m = build(&s, &Strings::new(Lang::Ko));
            let of_update: Vec<_> = m
                .items
                .iter()
                .filter(|i| matches!(i, Item::Button(_, Pick::CheckUpdates)))
                .collect();
            assert_eq!(
                of_update,
                [&Item::Button(label.to_owned(), Pick::CheckUpdates)]
            );
        }
    }

    #[test]
    fn everything_the_state_allows_is_offered() {
        let st = Text::key("status.idle");
        let up = Text::with("status.connected", "a");
        let mut s = state(&st);
        s.folders = vec![("/w/a", Some(&up)), ("/w/b\u{202e}", None)];
        s.blocked = true;
        s.auto_approve = 2;
        s.user_control = true;
        let m = build(&s, &Strings::new(Lang::En));
        let en = Strings::new(Lang::En);
        assert_eq!(
            labels(&m)[..9],
            [
                en.text(&Text::with("menu.folder", "a")),
                en.text(&Text::with("menu.folder", "b\\u{202e}")),
                en.get("menu.retry").into(),
                "-".into(),
                en.get("menu.addFolder").into(),
                en.get("menu.disconnectAll").into(),
                en.text(&Text::with("menu.clearAutoApprove", "2")),
                en.get("menu.browser.release").into(),
                en.get("menu.browser.stop").into(),
            ]
        );
        let Item::Submenu(_, sub) = &m.items[0] else {
            panic!("{:?}", m.items[0]);
        };
        assert_eq!(sub.len(), 4);
        assert_eq!(sub[0], Item::Label("/w/a".into()));
        assert!(matches!(&sub[3], Item::Button(_, Pick::Disconnect(f)) if f == "/w/a"));
    }

    #[test]
    fn plain_http_is_said_while_it_is_in_use() {
        let st = Text::key("status.idle");
        let mut s = state(&st);
        s.insecure = true;
        let m = build(&s, &Strings::new(Lang::Ko));
        assert_eq!(labels(&m)[1], "⚠️ 암호화되지 않은 연결(http)");
        assert!(matches!(m.items[1], Item::Label(_)));
    }

    #[test]
    fn the_browser_items_need_the_setting() {
        let st = Text::key("status.idle");
        let mut s = state(&st);
        s.folders = vec![("/w/a", None)];
        s.browser_enabled = false;
        let m = build(&s, &Strings::new(Lang::Ko));
        assert!(!m.items.iter().any(|i| matches!(
            i,
            Item::Button(
                _,
                Pick::BrowserControl(_) | Pick::BrowserStop | Pick::DisconnectAll
            )
        )));
    }
}
