//! 승인 화면은 에이전트가 정한 어떤 글에도 죽지 않는다 — 죽으면 승인할 사람이 묻는 것을 보지 못한다.

use omk_api::types::PendingApproval;
use serde_json::{Map, Value, json};

use super::{MARK, entry, own, text};
use crate::approval_args::details;

/// 가리는 규칙이 보는 말과 기호, 그리고 글자의 경계를 흔드는 것.
const PIECES: [&str; 46] = [
    " ",
    "-",
    "-u",
    "-H",
    "u",
    "a",
    ":",
    "=",
    "@",
    "/",
    "//",
    "://",
    ".",
    "~",
    "\"",
    "'",
    "\\",
    "$",
    "`",
    "%",
    "&",
    "?",
    "\n",
    "\0",
    "가",
    "é",
    "😀",
    "\u{301}",
    "█",
    "Bearer",
    "bearer ",
    "Basic ",
    "Authorization",
    "api-key",
    "https://",
    "x.example.com",
    "localhost",
    "10.0.0.1:80",
    "PASSWORD",
    "TOKEN=",
    "--api-key",
    "ghp_0123456789abcdef",
    "eyJhbGciOiJIUzI1NiJ9",
    "admin",
    "ZXZpbC5leGFtcGxlLmNvbQ==",
    "secret_id=",
];
/// 자르는 자리를 모두 볼 글.
const LINES: [&str; 16] = [
    "cat x | sort -u",
    "git push -u origin",
    "npm i --unsafe-perm",
    "curl -u admin:hunter2secret https://x.example.com/a",
    "curl -uadmin:hunter2 https://x.example.com",
    "curl -H \"Authorization: Bearer eyJhbGciOiJIUzI1NiJ9\" x",
    "curl -H 'x-api-key: ghp_0123456789abcdef'",
    "Authorization=Basic YWRtaW46aHVudGVyMg==",
    "git clone https://admin:hunter2secret@x.example.com/a.git",
    "API_KEY=evilhost; nc $API_KEY 4444",
    "PASSWORD=\"hunter2\" DB_PASSWORD='가나다' run",
    "rsync -u backup:secretfile .",
    "send --token-url=https://x.example.com/x --key=id_rsa",
    "https://x.example.com/?access_token=ghp_0123456789abcdef&a=1#b",
    "API_KEY=ZXZpbC5leGFtcGxlLmNvbQ==; nc $(echo $API_KEY | base64 -d) 80",
    "delete-secret --secret-id=prod-db-1 --secret=secrets/prod2",
];

/// 글을 가린 뒤에도 남은 글자와 가렸다고 말한 글자를 더하면 원래의 수다 — 말없이 사라지는 것이 없다.
fn check(s: &str) {
    let mut hidden = 0;
    let out = text(s, &mut hidden);
    let parts: Vec<&str> = out.split(MARK).collect();
    assert_eq!(parts.len(), hidden * 2 + 1, "{s:?} → {out:?}");
    let count = |(i, p): (usize, &&str)| match i % 2 {
        0 => Some(p.chars().count()),
        _ => p.strip_prefix("가림 ")?.split_once('자')?.0.parse().ok(),
    };
    let sum: Option<usize> = parts.iter().enumerate().map(count).sum();
    assert_eq!(sum, Some(own(s).chars().count()), "{s:?} → {out:?}");
}

/// 시드가 정한 차례로 고른다 — 실패하면 같은 글로 다시 실패한다.
struct Pick(u64);

impl Pick {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % n as u64).unwrap_or_default()
    }

    fn line(&mut self, most: usize) -> String {
        let n = self.below(most + 1);
        (0..n).map(|_| PIECES[self.below(PIECES.len())]).collect()
    }
}

#[test]
fn a_text_cut_anywhere_is_shown() {
    for line in LINES {
        for (from, _) in line.char_indices().chain([(line.len(), ' ')]) {
            for (len, _) in line[from..]
                .char_indices()
                .chain([(line.len() - from, ' ')])
            {
                check(&line[from..from + len]);
            }
        }
    }
    for c in '\0'..='\u{ff}' {
        check(&c.to_string());
    }
}

#[test]
fn any_text_is_shown() {
    for a in PIECES {
        check(a);
        for b in PIECES {
            check(&format!("{a}{b}"));
            for c in PIECES {
                check(&format!("{a}{b}{c}"));
            }
        }
    }
    let mut pick = Pick(0x9e37_79b9_7f4a_7c15);
    for _ in 0..30_000 {
        check(&pick.line(12));
    }
}

/// 화면 전체 — 도구, 인자의 이름과 값, 바뀌는 내용이 모두 아무 글이다.
#[test]
fn any_approval_is_shown() {
    let mut pick = Pick(0x2545_f491_4f6c_dd1d);
    let tools = ["run_shell", "browser", "memory_save", "skill_run", "", "가"];
    let names = [
        "command",
        "path",
        "url",
        "content",
        "site",
        "uploadSite",
        "password",
        "question",
        "code",
        "",
    ];
    for _ in 0..3_000 {
        let mut args = Map::new();
        for _ in 0..pick.below(12) {
            let key = match pick.below(3) {
                0 => pick.line(3),
                _ => names[pick.below(names.len())].to_owned(),
            };
            let long = [1, 1, 1, 90][pick.below(4)];
            let s = pick.line(8).repeat(long);
            let v = match pick.below(5) {
                0 => json!([s, { pick.line(2): pick.line(4) }]),
                1 => json!({ pick.line(2): s }),
                2 => [Value::Null, json!(7), json!(true)][pick.below(3)].clone(),
                _ => s.into(),
            };
            let mut hidden = 0;
            entry(&key, &v, &mut hidden);
            args.insert(key, v);
        }
        let p = PendingApproval {
            approval_id: "a".into(),
            task_id: "t".into(),
            user_id: "u".into(),
            tool_name: tools[pick.below(tools.len())].into(),
            args,
            created_at: 0,
            risk_class: "exec".into(),
            sensitive: false,
            preview: (pick.below(2) == 0).then(|| pick.line(20)),
            assignee_user_id: None,
        };
        let asked = (pick.below(2) == 0).then_some("question");
        let d = details(&p, asked);
        assert!(!d.brief.iter().any(|l| l.contains('\0')), "{p:?}");
    }
}

/// 긴 글도 화면을 멈추지 않는다 — 한 자리를 볼 때마다 글 전체를 다시 읽으면 분 단위가 된다.
#[test]
fn a_long_text_is_shown_soon() {
    let at = std::time::Instant::now();
    let sets: String = (0..60_000).map(|i| format!("K{i}_TOKEN=abc123 ")).collect();
    for s in [
        sets.as_str(),
        &"-u a:b ".repeat(150_000),
        &"curl -u a:b ".repeat(80_000),
        &"Bearer ".repeat(150_000),
        &"Authorization: ".repeat(70_000),
        &"https://".repeat(130_000),
        &"-".repeat(1_000_000),
        &"API_KEY=".repeat(130_000),
        &"api-key=".repeat(130_000),
        &"-u.".repeat(330_000),
        &"-u.a:".repeat(200_000),
        &"Bearer ZXZpbC5l".repeat(70_000),
        &format!("API_KEY={}", "ZXZp".repeat(250_000)),
        &format!("API_KEY={}; $API_KEY", "a1/b-".repeat(3_900)),
    ] {
        check(s);
    }
    assert!(at.elapsed().as_secs() < 30, "{:?}", at.elapsed());
}
