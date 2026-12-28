# omk-desk

로컬 에이전트(`omk-agent`)를 붙이는 코드 가운데 터미널도 화면도 모르는 부분이다. CLI(`omk-cli`)와 상주 앱이 함께 쓴다. 터미널·화면 크레이트에 기대지 않는다.

| 모듈 | 하는 일 |
|---|---|
| `private_file` | `~/.openmake` 아래의 내 파일 — 심볼릭 링크와 남의 것은 읽지도 쓰지도 않는다. 여러 창 사이의 잠금 |
| `config` | `~/.openmake/config.json` 과 PC id — Node 판과 같은 자리·형식 |
| `agent_config` | `~/.openmake/agent.json` 과 사용자의 `AGENTS.md` |
| `providers` · `link` | 모델 연결(`providers.json`)을 읽고 고치고, 이번에 쓸 연결을 고른다 |
| `api` | 한도와 REST 오류의 글 |
| `json_help` | 사람이 고치는 JSON 을 읽고, 틀린 곳을 알린다 |
| `text` | 길이·자르기·공백·시각 — Node 판과 같은 셈 |

시험: `cargo test -p omk-desk`.
