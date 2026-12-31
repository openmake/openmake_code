//! 모델 부르기 — 너무 잦다는 거절이면 서버가 말한 만큼 기다렸다가 다시 부른다. 하던 일이 1분이면 풀릴 거절 하나로 멈추지 않게 한다.

use std::time::Duration;

use omk_api::ApiError;
use serde_json::Value;

use crate::chat::{ChatClient, Completion, Message, Tally};
use crate::run::{AgentOptions, Event};

/// 기다려 줄 가장 긴 시간(초) — 서버의 API 키 한도는 1분마다 풀린다. 더 오래 걸리면 기다리지 않고 알린다.
const WAIT_MAX: u64 = 90;
/// 한 번 부르는 데 기다리는 횟수.
const WAITS: usize = 2;

/// `say` 면 답의 글을 알린다. 거절은 답이 시작되기 전에 오므로 다시 불러도 글이 겹치지 않는다.
pub(crate) async fn call(
    client: &ChatClient,
    opts: &AgentOptions,
    messages: &[Message],
    tools: &[Value],
    say: bool,
    tally: &Tally,
    on_event: &mut (dyn FnMut(Event<'_>) + Send),
) -> Result<Completion, ApiError> {
    let mut waits = 0;
    loop {
        let done = client
            .complete(
                &opts.model,
                messages,
                tools,
                opts.stream,
                &mut |t| {
                    if say {
                        on_event(Event::Text(t));
                    }
                },
                tally,
            )
            .await;
        let wait = match &done {
            Err(e) if waits < WAITS => e.retry_in().filter(|s| *s <= WAIT_MAX),
            _ => None,
        };
        let Some(secs) = wait else {
            return done;
        };
        waits += 1;
        on_event(Event::Waiting(secs));
        tokio::time::sleep(Duration::from_secs(secs)).await;
    }
}
