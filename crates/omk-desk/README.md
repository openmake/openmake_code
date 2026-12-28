# omk-desk

로컬 에이전트(`omk-agent`)를 붙이는 코드 가운데 터미널도 화면도 모르는 부분이다. CLI(`omk-cli`)와 상주 앱이 함께 쓴다. 터미널·화면 크레이트에 기대지 않는다.

| 모듈 | 하는 일 |
|---|---|
| `private_file` | `~/.openmake` 아래의 내 파일 — 심볼릭 링크와 남의 것은 읽지도 쓰지도 않는다. 여러 창 사이의 잠금 |
| `config` | `~/.openmake/config.json` 과 PC id — Node 판과 같은 자리·형식 |
| `agent_config` | `~/.openmake/agent.json` 과 사용자의 `AGENTS.md` |
| `providers` · `link` | 모델 연결(`providers.json`)을 읽고 고치고, 이번에 쓸 연결을 고른다 |
| `probe` | 이 PC 의 모델 서버를 찾고(키를 싣지 않는다), 적은 주소에 붙어 본다 |
| `sessions` | 세션 파일 — 저장하고, 고르고, 잇는다 |
| `undo_store` | 되돌리기 저장소 — 세션마다 내용 조각과 목록 |
| `undo` · `changes` | 마지막 질문을 되돌리고 다시 하기 — 지금 내용이 우리가 쓴 것과 다르면 건드리지 않는다. 처음 바꾸기 전과 지금의 비교 |
| `trust` | 허락의 기록 — 폴더·꾸러미마다 무엇을 허락했는지 |
| `commands` | 사용자 명령 — 폴더의 `*.md` 가 `/이름` 명령이 된다 |
| `api` | 한도와 REST 오류의 글 |
| `front` | 화면에서 받는 것(묻는 자리·키·환경 변수)과 화면에 넘기는 것(알림)의 모양 |
| `early` | 준비하는 동안 묻는 것을 값으로 나른다. 터미널의 글도 여기서 만들고, 앱은 값으로 제 언어의 글을 만든다 |
| `context` | 홈·설정 폴더·PC id 와 끝내는 까닭 |
| `window` | 받은 것의 허락 창 — 우리 말과 받은 글을 줄마다 가른다 |
| `desk` | 연결·도구·MCP 서버·세션을 붙여 에이전트를 돌린다 |
| `extensions` · `received` · `received_mcp` | 사용자의 확장을 모으고, 폴더·꾸러미에서 받은 것을 허락에 따라 고른다 |
| `kits` | 받은 꾸러미를 두는 자리 |
| `open_url` · `server_log` | 띄운 서버의 주소를 열고, 서버의 기록을 남긴다 |
| `ask` · `shown` | 허락을 물을 때 무엇을 보이고 내놓는가, 도구 호출과 결과 한 줄 — 두 화면이 같은 판정을 쓴다 |
| `insecure_http` · `unconfined` | 암호화 없는 원격 주소의 거절, 가두지 못하는 PC 의 알림 |
| `json_help` | 사람이 고치는 JSON 을 읽고, 틀린 곳을 알린다 |
| `text` | 길이·자르기·공백·시각 — Node 판과 같은 셈 |

시험: `cargo test -p omk-desk`.
