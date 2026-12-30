//! 숨긴 스킬은 사람이 부른 뒤에만 모델에 열린다.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use omk_agent::{
    Access, AgentOptions, ChangePolicy, Conversation, ExtraTools, Origin, Tools, compact, run,
    scan_skills,
};
use omk_bridge_core::exec::ConfirmAnswer;
use serde_json::json;
use support::{Asked, Tmp, block, chat, exec_core, folder, says, serve};

fn put_skill(home: &Tmp, id: &str, hidden: bool, body: &str) {
    let dir = home.0.join(id);
    std::fs::create_dir_all(&dir).unwrap();
    let mark = if hidden {
        "disable-model-invocation: true\n"
    } else {
        ""
    };
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {id}\ndescription: {id} 설명\n{mark}---\n{body}\n"),
    )
    .unwrap();
}

fn setup() -> (Tmp, Tmp, Asked<ConfirmAnswer>) {
    let (t, home) = (folder(), folder());
    put_skill(&home, "deep", true, "DEEP-BODY");
    put_skill(&home, "other", true, "OTHER-BODY");
    put_skill(&home, "plain", false, "PLAIN-BODY");
    std::fs::write(home.0.join("deep/more.md"), "MORE-TEXT\n").unwrap();
    std::fs::write(home.0.join("deep/.env"), "SECRET\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc/hosts", home.0.join("deep/out")).unwrap();
    (t, home, Asked::new([ConfirmAnswer::Yes]))
}

async fn made(t: &Tmp, home: &Tmp, a: &Asked<ConfirmAnswer>) -> Tools {
    let (skills, _) = scan_skills(&[(home.0.clone(), Origin::User)]);
    Tools::new(exec_core(t, a), 5000, ChangePolicy::Allow)
        .await
        .unwrap()
        .with_extras(ExtraTools {
            skill: true,
            ..ExtraTools::default()
        })
        .with_skills(skills)
}

/// 모델이 부른다 — 됐는지와 글.
async fn call(tools: &Tools, id: &str, file: Option<&str>) -> (bool, String) {
    let args = json!({"id": id, "file": file});
    let r = tools.call(Access::Full, "skill", &args.to_string()).await;
    (r.ok, r.text)
}

#[test]
fn a_hidden_skill_is_read_only_after_the_user_calls_it() {
    let (t, home, a) = setup();
    block(async {
        let tools = made(&t, &home, &a).await;
        let (ok, before) = call(&tools, "deep", None).await;
        let (_, missing) = call(&tools, "nope", None).await;
        assert!(!ok);
        assert_eq!(before.replace("deep", "nope"), missing);
        assert_eq!(missing, "no skill named nope; available: plain");
        // 파일을 짚어도 같다.
        assert!(!call(&tools, "deep", Some("more.md")).await.0);

        let text = tools.call_skill("deep").await.unwrap();
        assert!(text.contains("DEEP-BODY"), "{text}");
        assert_eq!(call(&tools, "deep", None).await, (true, text));
        let (ok, more) = call(&tools, "deep", Some("more.md")).await;
        assert!(ok && more.contains("MORE-TEXT"), "{more}");
        assert!(!call(&tools, "other", None).await.0);
        // 읽지 못한 것은 부른 것이 아니다.
        assert!(tools.call_skill("nope").await.is_err());
        std::fs::remove_file(home.0.join("other/SKILL.md")).unwrap();
        std::fs::write(home.0.join("other/more.md"), "OTHER\n").unwrap();
        assert!(tools.call_skill("other").await.is_err());
        assert!(!call(&tools, "other", Some("more.md")).await.0);
        // 새 세션의 도구는 부른 것을 모른다.
        let fresh = made(&t, &home, &a).await;
        assert!(!call(&fresh, "deep", None).await.0);
    });
}

#[test]
fn a_called_skill_still_keeps_to_its_folder() {
    let (t, home, a) = setup();
    block(async {
        let tools = made(&t, &home, &a).await;
        tools.call_skill("deep").await.unwrap();
        assert!(call(&tools, "deep", Some("more.md")).await.0);
        for file in ["../plain/SKILL.md", "/etc/hosts", ".env", "out"] {
            let (ok, text) = call(&tools, "deep", Some(file)).await;
            assert!(!ok, "{file}: {text}");
        }
    });
}

#[test]
fn the_skill_tool_is_given_even_if_all_are_hidden() {
    let (t, home, a) = (folder(), folder(), Asked::new([ConfirmAnswer::Yes]));
    put_skill(&home, "deep", true, "DEEP-BODY");
    block(async {
        let tools = made(&t, &home, &a).await;
        let defs = format!("{:?}", tools.definitions(Access::Full, 1 << 20));
        assert!(defs.contains("Only the user can start"), "{defs}");
        assert!(!defs.contains("deep"), "{defs}");
        let (skills, _) = scan_skills(&[(folder().0.clone(), Origin::User)]);
        let bare = Tools::new(exec_core(&t, &a), 5000, ChangePolicy::Allow)
            .await
            .unwrap()
            .with_extras(ExtraTools {
                skill: true,
                ..ExtraTools::default()
            })
            .with_skills(skills);
        let defs = format!("{:?}", bare.definitions(Access::Full, 1 << 20));
        assert!(!defs.contains("\"skill\""), "{defs}");
    });
}

#[test]
fn a_summary_keeps_the_name_of_a_called_skill() {
    let (t, home, a) = setup();
    block(async {
        let tools = made(&t, &home, &a).await;
        let text = tools.call_skill("deep").await.unwrap();
        let long = "설명 ".repeat(1500);
        let answers = || (0..5).map(|_| says(&long)).chain([says("요약함")]);
        let replies: Vec<_> = answers().chain(answers()).collect();
        let (url, _) = serve(replies).await;
        let c = chat(&url, 1 << 20);
        let o = AgentOptions {
            model: "m".into(),
            max_steps: 20,
            stream: false,
            context_tokens: 1 << 20,
            ..AgentOptions::default()
        };
        let mut talk = Conversation::default();
        // 두 번째 요약은 앞의 요약까지 다시 줄인다.
        for first in [format!("/deep 대문\n\n{text}"), "여섯".to_owned()] {
            for q in [&*first, "둘", "셋", "넷", "다섯"] {
                run(&c, &tools, &o, &mut talk, q, &mut |_| {})
                    .await
                    .unwrap();
            }
            let done = compact(&c, &tools, &o, &mut talk, &mut |_| {}).await;
            assert!(done.unwrap().unwrap().summarized);
            let all = format!("{:?}", talk.messages());
            assert_eq!(all.matches("still needed): deep").count(), 1, "{all}");
            assert!(!all.contains("DEEP-BODY"), "{all}");
        }
    });
}
