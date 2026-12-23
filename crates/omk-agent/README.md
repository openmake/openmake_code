# omk-agent

이 PC 에서 도는 에이전트 루프(실험, 1단계). 모델은 openmake_llm 의 OpenAI 호환 엔드포인트로 부르고, 도구는 읽기 전용 `read`·`code_nav` 둘뿐이다.
쓰는 곳은 `openmake-code agent` 하나다(`crates/omk-cli/README.md`).

| 파일 | 하는 일 |
|---|---|
| `chat.rs`·`sse.rs` | 요청·응답 꼴, 스트리밍 조각 합치기. HTTP·키는 `omk-api` 의 `OpenAiClient` |
| `tools.rs` | 도구 정의, 인자 거르기, 자격증명 경로 거절, `BridgeCore` 호출 |
| `run.rs` | 루프와 상한 |

서버에 맞춘 점:

- `X-OpenMake-Raw: 1` 로 부른다. 기본 모드는 서버의 시스템 프롬프트를 앞에 붙이고, 도구 결과의 `tool_call_id` 를 버리고, 마지막 메시지를
  `user` 로 바꿔 보내고, 대화를 서버 세션에 쌓는다 — 루프를 여기서 도는 것과 맞지 않는다.
- 스트리밍의 `tool_calls` 는 `index` 없이 한 조각에 모두 온다. OpenAI 처럼 `index` 로 나눠 와도 합친다.
- 도구 인자 정의는 `type`·`description`·`enum` 만 모델에 닿는다(중첩은 서버가 지운다).
