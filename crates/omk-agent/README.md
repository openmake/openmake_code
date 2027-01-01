# omk-agent

이 PC 에서 도는 코딩 에이전트 루프(미리 보기). 모델은 openmake_llm 의 OpenAI 호환 엔드포인트로 부르고, 도구는 `BridgeCore` 를 거친다. 사용자가 설정한 MCP 서버의 도구만 `omk-mcp` 로
부른다.
쓰는 곳은 `openmake-code agent`(`crates/omk-cli/README.md`)와 앱의 대화(`crates/omk-app/README.md`)다. 둘 다 `omk-desk` 를 거친다.

| 파일 | 하는 일 |
|---|---|
| `chat.rs`·`sse.rs` | 요청·응답 꼴, 스트리밍 조각 합치기. HTTP·키는 `omk-api` 의 `OpenAiClient` |
| `spec.rs` | 도구 정의 표와 인자 검사 |
| `paths.rs` | 폴더 스코프와 자격증명 경로 거절(받은 이름과 심링크를 푼 이름 둘 다) |
| `change.rs`·`diff.rs` | `write`·`edit`·`delete` — 바뀔 것을 만들어 묻고, 물은 그대로일 때만 쓴다 |
| `tools.rs` | `BridgeCore` 호출, 결과를 글로 바꾸고 자르기 |
| `read.rs` | `read` 의 줄 범위 |
| `run.rs`·`prompt.md` | 루프와 상한, 시스템 프롬프트 |
| `agents.rs`·`plan.md`·`explore.md` | 도구 범위(`Access`), 하위 에이전트의 종류와 `task`, 시스템 프롬프트 고르기, 누가 묻는지(`Asker`) |
| `mcp.rs` | MCP 서버 띄우기·상태·끝내기, 호출마다 묻기 |
| `guide.rs` | `AGENTS.md` 읽기와 붙이기 |
| `guidance.rs` | 서버 지침(RSI)의 구획과 상한, 바꿔 끼우는 자리(`GuidanceSlot`). 받고 고르는 것은 `omk-cli` 의 `guidance.rs` |
| `conversation.rs` | 대화 기록과, 거기서 만드는 메시지 열. 토큰 수 어림 |
| `compact.rs`·`compact.md` | 컨텍스트 압축과 요약 프롬프트 |
| `record.rs` | 세션 파일의 형식(JSONL). 파일을 여닫는 것은 `omk-desk` 의 `sessions.rs` |
| `evidence.rs`·`mask.rs` | 실행의 신호를 RSI 증거 이벤트로. 쌓는 것은 `omk-cli` 의 `evidence.rs` |

## 도구

| 이름 | 코어의 kind | 확인 |
|---|---|---|
| `read`·`list`·`code_nav`·`test_detect` | `read`·`list`·`code_nav`·`test_runner` | 없음(`test_detect` 는 코어가 정한다) |
| `diagnostics` | `lsp_diagnostics` | 코어가 정한다 — 샌드박스가 꺼진 곳에서만 묻는다 |
| `write`·`edit`·`delete` | `write`·`delete` | `ChangePolicy`(묻기·허용·거절) |
| `exec` | `exec` | 코어의 3단 방어: 차단 목록 → 확인 → OS 샌드박스(macOS `sandbox-exec`, Linux `bwrap`) |
| `<서버>__<도구>` | 없음(`omk-mcp`) | `McpPolicy` — 사용자의 설정이 `allow` 한 것 말고는 매번 |
| `task` | 없음 | 없음 — 하위 에이전트가 쓰는 도구가 저마다 묻는다 |

- 브라우저와 worktree 는 내지 않는다.
- 자격증명 이름의 파일, `.openmake`, `.git`(하위 폴더의 것도)은 읽지도 바꾸지도 않는다. `exec` 는 이 규칙 밖이다 — 사용자가 명령을 보고 정한다.
  샌드박스가 켜져 있으면 비밀 자리(`SECRET_SUBPATHS`)와 `~/.openmake`(도구와 worktree 말고 전부)는 커널이 읽기를 막는다. 샌드박스가 없는 기기(Windows, `bwrap` 을 쓸 수 없는 Linux,
  `OMK_BRIDGE_SANDBOX=0`)에서는 허용한 명령이 읽을 수 있고, 확인 창이 `격리 없이 실행됩니다` 라고 알린다.
- `edit` 는 `old` 가 정확히 한 곳일 때만 바꾼다(겹치는 자리도 센다). 0곳·여러 곳이면 까닭을 모델에 돌려준다. `replace_all` 이면 모두 바꾼다.
- UTF-8 글이 아닌 파일은 덮어쓰지도 않는다. 폴더는 지우지 않는다.
- 묻는 동안 파일이 바뀌었으면 쓰지 않는다.
- `read` 는 `offset`·`limit`(줄, 1부터)과 `line_numbers` 를 받는다. 다 보내지 못하면 줄 경계에서 자르고 다음 `offset` 을 알린다.
- 필수 인자가 없거나 JSON 이 깨진 호출, `finish_reason` 이 `length` 인 턴의 호출은 실행하지 않고 그렇게 돌려준다. 서버는 길이 상한에 잘린 인자를
  `{}` 로 바꾸고 `finish_reason` 은 `tool_calls` 로 준다.

## 도구 범위와 하위 에이전트

- `Access::ReadOnly`(계획 모드, `explore`)는 `read`·`list`·`code_nav` 뿐이다. 나머지는 정의에도 없고 `Tools::call` 이 이름을 보고 거절한다.
  `diagnostics`·`test_detect` 는 읽는 것처럼 보여도 폴더의 도구를 띄우므로 뺀다.
- `task` 는 `run` 과 같은 루프를 새 `Conversation` 으로 한 번 더 돈다. 하위 에이전트의 정의에는 `task` 가 없어 깊이는 1 이다. 실패(단계 상한, 서버 오류, 빈 답)는
  부모를 멈추지 않고 실패한 도구 결과가 된다. 진행은 `Event::Task(이름, 이벤트)` 로 싸서 알린다.
- 확인을 만드는 쪽은 `Asker::subagent()` 로 누가 묻는지 안다. 셸 확인은 코어가 부르므로 물음에 실을 자리가 없어 따로 둔다.

## 지침과 MCP

- 시스템 프롬프트는 우리 글 → 하위 에이전트의 글 → 서버 지침 → 지침 순서다. 지침이 자기 끝을 흉내 내도 그 뒤에 오는 우리 글이 없다. 하나에 16KB 까지.
- 작업 폴더의 지침은 `read` 도구와 같은 경로 검사와 코어를 거친다. 권한과 확인은 지침을 보지 않는 코드가 정한다.
- 서버 지침(`AgentOptions::guidance`)도 믿지 않는 글이다. 한 줄로 펴서 구획을 흉내 내지 못하게 하고, 보이지 않는 글자를 지우고, 주 에이전트에만 넣는다. 자리는 모델 호출마다 다시 읽는다 — 도는 중에 비우면
  다음 호출부터 빠진다. 넣은 것이 바뀌면 `Event::Guided` 로 알린다.
- MCP 서버의 설명은 외부 도구라고 앞에 적어 낸다. 인자가 온전한 객체가 아니거나 스키마의 필수 인자가 없으면 묻지도 보내지도 않는다. `readOnlyHint` 는 쓰지 않는다.
- 결과와 기록에서 API 키와 MCP 설정의 비밀을 가린다. 서버가 못 뜬 까닭의 표준 오류는 사용자에게만 보인다.
- `McpServers` 는 대화보다 오래 산다. 다 쓰면 `close` 를 부른다. 그냥 버리면 자식을 바로 강제로 끝낸다.

## 루프

- 결과 하나는 64KB 까지. 명령 출력은 표준 출력·오류마다 32KB 이고 가운데를 뺀다. 뺀 것은 결과에 적는다. 결과에 섞인 API 키는 가린다.
- 한 턴의 도구 호출은 8개까지. 같은 도구를 같은 인자로 불러 같은 글로 잇달아 3번 실패하면 멈춘다(거절과 0 이 아닌 종료 코드도 실패다). 인자가 달라도 같은 글로 실패하면 3번째에 모델에게 말해 주고 5번째에 멈춘다. 같은 호출이 다른 글로 실패하거나 오류 글(stderr)만 같으면 3번째에 말해 주고 8번째에 멈춘다.
- 모델의 응답이 부른 도구가 모두 이미 본 결과만 내면 잇달아 3번째 응답에 모델에게 말해 주고 6번째에 멈춘다. 새로운 결과가 하나라도 나오면 처음부터 센다. 같은 호출의 결과가 바로 앞의 것과 다르면 전에 본 꼴이어도 새로운 것이다.
- `run` 을 도중에 버리면 모델 호출은 끊기고 실행 중인 명령은 프로세스 그룹째 끝난다(`omk-bridge-core` 의 `proc::run`).

## 화면과의 경계

이 크레이트는 화면을 모른다. 나가는 것은 `run` 의 `Event`(글은 모두 믿지 않는 입력), 묻는 것은 `ConfirmFn`·`ChangePolicy::Ask`·`McpPolicy.ask` 다. 화면이 더 쓰는 것:
`Event::Used`·`usage`(쓰는 컨텍스트의 어림), `Conversation::history`(줄이지 않은 원문), `Tools::entries`(폴더 하나의 이름 — 도구가 거절할 자리는 뺀다. 모델에는
내지 않는다).

## 대화와 압축

- `Conversation` 은 원문을 지우지 않는다. 압축은 "어디까지의 도구 결과를 줄였는가"와 "어디까지를 요약이 대신하는가"라는 표시 둘이고, 메시지 열은
  보낼 때마다 만든다. 그래서 같은 기록을 다시 읽으면 같은 메시지 열이 나온다.
- 호출과 결과의 짝은 메시지 열을 만들 때 맞춘다. 답 없는 호출에는 "중단됨"을 채우고, 부른 턴을 잃은 결과는 뺀다. 잇단 `user` 는 하나로 합친다.
- 컨텍스트의 3/4 을 넘으면 ① 최근 4턴(모델 호출) 앞의 200 bytes 넘는 도구 결과를 생략 표시로 바꾸고 ② 그래도 넘으면 그 앞을 요약 하나로 바꾸고
  ③ 그래도 넘으면 최근 턴의 결과도 오래된 것부터 줄인다(마지막 하나는 남긴다). 턴 한가운데서 요약하면 그 턴의 요청을 원문으로 붙인다.
- 크기는 글자 수로 어림하고(ASCII 넷에 1, 그 밖은 글자마다 1) 서버가 준 `usage` 로 배율을 맞춘다. 배율은 0.5 밑으로 내리지 않는다.

## 세션 파일

한 줄에 JSON 하나. 덧붙이기만 한다.

| `type` | 필드 |
|---|---|
| `session`(첫 줄) | `version`(지금 1), `id`, `folder`, `created` |
| `user` | `n`, `text` |
| `assistant` | `n`, `text`, `tool_calls[{id,name,arguments}]` |
| `tool` | `n`, `call_id`, `content` |
| `trim` | `before` — `n` 이 이보다 작은 도구 결과를 줄였다 |
| `summary` | `before`, `text` — `n` 이 이보다 작은 기록을 요약이 대신한다 |
| `task` | `turn`(맡긴 `assistant` 의 `n`), `call_id`, `agent`, `entry` — 하위 에이전트의 기록 한 줄(위의 꼴). 이어 할 때 대화에 넣지 않는다. 이 종류를 모르는 옛 판은 건너뛰고 알린다 |
| `end` | `how`(`done`·`stopped`·`failed`) — 질문 하나의 끝. `done` 이면 `answer`(`whole`·`cut`·`unknown`: 답이 온전한가)와 `n`(그때까지의 기록의 수). `n` 이 읽은 수와 다르거나 두 칸이 없으면 `unknown` 으로 본다. 두 칸을 모르는 옛 판은 쓰지 않는다고 알리고 연다 |

`n` 은 0부터 세는 기록 번호다. 줄이 깨져도 뒤 기록의 번호와 `before` 가 어긋나지 않는다. 옛 판이 잘못 읽을 변경이면 `version` 을 올린다.

## 증거

`Evidence::asked` 로 질문 하나를 시작해 `run` 의 `Event` 를 모두 `see` 에 주고 `end` 로 끝낸다. `end` 없이 버리면 중단(`turn_interrupted`)이다. 형식은 `omk_api::rsi` 다.

- 글은 싣지 않는다 — 가려도 빈칸이 든 파일 이름 같은 것이 샌다. 도구 실패는 `ToolResult::cause` 의 갈래로만 알린다. 새 실패를 만들 때 갈래가 있으면 적는다.
- 이름은 우리가 정한 것(내장 도구, 흔한 프로그램)만 그대로 싣고, 사용자가 정한 것은 `Mask` 로 해시한다. 모델 id 는 비밀처럼 보이면 가리고, 이 PC 의 전체 경로면 `local`, 상대 경로면 마지막 조각만 싣는다(`model_name` — 지침 요청도 같은 것을 쓴다).
- 이벤트마다 만들 때 UUID(`id`)를 정한다 — 다시 보내도 같아 서버가 겹침을 거른다. `detail` 은 계약이 정한 필드뿐이고, 시험이 실제로 만든 이벤트를 `contracts/openapi.v1.json` 에 대 본다.
- 넣은 서버 지침의 id 는 그 뒤의 이벤트마다 `detail.guidance_ids` 에 적는다. 도는 중에 바뀌면 앞의 것도 남는다. 상한을 넘어 넣지 못한 것의 id 는 `detail.guidance_dropped_ids` 에 8개까지, 마지막으로 넣은 지침이 온 목록의 판은 `detail.guidance_revision` 에 적는다.
- 이벤트마다 질문을 시작한 때부터의 초(`detail.seconds`)를 적는다 — 서버가 고지 전에 시작한 일을 가리는 데 쓴다. 시작한 때(`Began`)는 부르는 쪽이 사용자가 질문을 낸 때에 잡는다. 시작이 실제보다 늦어 보이게 적지 않는다.
- 하위 에이전트의 도구 실패도 남는다. 계약의 `agent_id` 는 주 에이전트의 것(`build`·`plan`)뿐이라 비워 둔다. 도구 실패는 질문 하나에 32개까지고 나머지는 끝 이벤트의 합계에만 있다.

## 서버에 맞춘 점

- `X-OpenMake-Raw: 1` 로 부른다. 기본 모드는 서버의 시스템 프롬프트를 앞에 붙이고, 도구 결과의 `tool_call_id` 를 버리고, 마지막 메시지를
  `user` 로 바꿔 보내고, 대화를 서버 세션에 쌓는다 — 루프를 여기서 도는 것과 맞지 않는다.
- 스트리밍의 `tool_calls` 는 `index` 없이 한 조각에 모두 온다. OpenAI 처럼 `index` 로 나눠 와도 합친다.
- 도구 인자 정의는 `type`·`description`·`enum` 만 모델에 닿는다(중첩은 서버가 지운다). 그래서 `diagnostics` 는 파일을 하나씩 받는다.
