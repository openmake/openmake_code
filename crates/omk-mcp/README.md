# omk-mcp — MCP 클라이언트

[Model Context Protocol](https://modelcontextprotocol.io) 서버에 붙어 **도구 목록을 읽고 도구를 부른다**. 에이전트(`omk-agent`)에 붙이는 일, 설정 파일의 위치·병합,
권한 확인은 이 크레이트에 없다.

```rust,ignore
let config = McpConfig::parse(&사용자_설정_파일_내용)?;
let launch = LaunchContext::from_process(작업_폴더)?          // 절대 경로
    .with_isolation(Isolation::On(샌드박스));                   // 정하지 않으면 가두지 않는다
for server in config.servers().iter().filter(|s| s.enabled()) {
    let client = connect(server, &launch, Limits::default()).await?;
    let list = client.list_tools().await?;                      // list.tools, list.rejected(뺀 도구와 까닭)
    // 모델에는 tool.qualified_name() · description() · input_schema() 를 낸다.
    let result = client.call_tool(&list.tools[0], &arguments).await?; // 권한 확인은 부르는 쪽이 먼저 한다
    client.close().await;
}
```

취소는 future 를 버리면 된다. `Client` 는 동시에 여러 요청을 받는다. tokio 런타임(시간 + I/O) 안에서 부른다.

## 설정

```json
{"mcp": {"servers": {
  "files": {"type": "local", "command": ["npx", "-y", "some-mcp-server"], "environment": {"TOKEN": "…"}, "enabled": true},
  "web": {"type": "remote", "url": "https://example.com/mcp", "headers": {"Authorization": "Bearer …"}}
}}}
```

- `mcp` 가 없으면 빈 설정이다. `mcp` 밖의 키는 보지 않고, 안의 **모르는 키는 거절한다**. 서버 하나가 틀리면 그 서버만 쓰지 않고(`broken()` 에 까닭이 든다) 나머지는 읽는다. `mcp`·`servers`·`timeout`(공통값)의 꼴이나 서버 이름이 틀리면 전체를 거절한다. 오류에는 값을 적지 않는다.
- 서버 이름: 영문·숫자로 시작하는 `[A-Za-z0-9_-]` 32자 이하, `__` 와 끝의 `_` 는 안 된다.
- `command` 의 실행 파일: 이름만(PATH 에서 찾는다) 또는 절대 경로. Windows 의 `npx` 는 `npx.cmd` 로 적는다.
- `environment` 에 `OMK_`·`OPENMAKE_` 로 시작하는 이름은 쓸 수 없다. `environment`·`headers` 의 값 안에서 `{env:이름}` 을 푼다 — 없는 변수와 `OMK_`·`OPENMAKE_` 로 시작하는 이름이면 그 서버가 틀린 것이다. 다른 자리(`command`·`url`·`cwd`·`allow_paths`)에서는 풀지 않고 알린다. `{file:…}` 은 지원하지 않는다.
- `sandbox`(로컬만, 기본 `true`): `false` 면 이 서버를 가두지 않는다. `allow_paths`(로컬만): 가둔 채로 읽기·쓰기를 더 여는 절대 경로의 배열(`~` 는 풀지 않는다).
- `cwd`(로컬만): 서버의 현재 폴더(절대 경로). 적지 않으면 홈이다. 가두면 그 폴더도 `allow_paths` 에 적어야 읽는다.
- `timeout`: `{"startup": …, "catalog": …, "execution": …}`(ms) — 붙기, 도구 목록, 도구 호출의 시간. `mcp.timeout` 은 모든 서버의 기본값이다. `startup`·`catalog` 는 5분, `execution` 은 1시간까지다.
- `disabled` 는 `enabled` 의 반대다(함께 쓰면 틀린 것). `oauth` 는 `false` 만 받는다. `codemode`·`pool`·`protocol` 은 읽고 쓰지 않는다(`notes()` 로 알린다).
- `headers` 로 `Host`·`Content-*`·`Accept`·`Mcp-*` 처럼 전송이 정하는 헤더는 바꿀 수 없다.

## 프로토콜 판

| 판 | 방식 |
|---|---|
| `2026-07-28` (현재 판) | 핸드셰이크 없음. 요청마다 `_meta` 에 판·클라이언트 정보, HTTP 는 `MCP-Protocol-Version`·`Mcp-Method`·`Mcp-Name`·`Mcp-Param-*` 헤더 |
| `2025-11-25` · `2025-06-18` · `2025-03-26` · `2024-11-05` | `initialize` → `notifications/initialized`, `ping`, HTTP 는 `Mcp-Session-Id` |

근거(2026-12-24 확인): 규격의 [versioning](https://modelcontextprotocol.io/specification/versioning) 이 현재 판을 `2026-07-28` 로 적는다. 이 판은 `initialize`·`ping`·
`Mcp-Session-Id` 를 **없앴다**([changelog](https://modelcontextprotocol.io/specification/2026-07-28/changelog)). 그 전 판의 서버도 쓰려고 둘 다 지원한다.

고르는 순서는 규격의 호환 절차다: `server/discover` 를 먼저 보낸다 → 현재 판을 지원한다고 답하면 그대로 쓴다 → 현재 판의 오류가 아닌 답이거나 `probe_timeout` 안에 답이 없으면
`initialize`(`2025-11-25`)로 넘어가 서버가 답한 판에 맞춘다. 위 표 밖의 판이면 붙지 않는다. 늦게 뜬 현재 판 서버의 답도 받는다.

- 현재 판에는 `ping` 이 없어 `Client::ping` 은 `server/discover` 로 본다.
- 취소: stdio 와 옛 판의 HTTP 는 `notifications/cancelled`, 현재 판의 HTTP 는 연결을 끊는 것이 취소다.
- 옛 판의 HTTP 세션이 끝나면(404) 한 번 다시 열고 그 요청을 다시 보낸다.

## 보안 경계

- **명령·주소는 설정에서만 온다.** `ServerConfig` 는 `McpConfig::parse` 만 만들고 필드는 비공개다. `parse` 에는 사용자의 설정 파일 내용만 넘긴다. 모델이 정하는 것은 도구의 인자뿐이다.
- **자식 환경**은 저장소의 허용 목록(`omk_bridge_core::exec_env`)과 설정의 `environment` 뿐이다. PATH 의 빈 항목·상대 경로는 뺀다(작업 폴더의 파일이 `npx` 행세를 하지 못하게).
  이 프로세스가 연 fd 는 넘기지 않는다(표시를 건 뒤 자식이 뜨기까지의 짧은 틈에 다른 스레드가 연 fd 는 막지 못한다 — `omk-app-core` 와 같은 한계).
- **가둠(macOS, bwrap 이 도는 Linux)**: `Isolation::On` 이면 로컬 서버를 `sandbox-exec`(Linux 는 `bwrap`)로 감싼다(`omk_bridge_core::server_sandbox` — 규칙은 exec 샌드박스와 같다). 쓰기는 작업 폴더·`/tmp`·서버 전용
  폴더(`~/.openmake/mcp/<이름>`)·`allow_paths` 만, 개인 폴더와 자격 파일은 읽지 못한다. 네트워크는 막지 않는다. 홈의 공용 캐시(`~/.npm` 등)는 사용자의 다음 실행이 읽으므로 열지 않고,
  캐시·임시 폴더를 환경변수로 전용 폴더에 보낸다. 가두지 못하면 띄우지 않는다(`McpError::Sandbox`). `"sandbox": false` 인 서버와 Windows, bwrap 을 쓸 수 없는 Linux 는 가두지 않는다 — `LaunchContext::isolates` 로 알 수 있다.
  Linux 는 pid 네임스페이스를 나눠 서버가 띄운 것이 모두 함께 끝나고, `/tmp` 는 서버마다 빈 것이며, `/run` 의 소켓은 보이지 않는다. 막힌 쓰기는 `EPERM` 이 아니라 `EROFS` 다.
  2026-12-24 실측(macOS): `npx`·`uvx`·`bunx` 로 띄운 공식 서버(everything·filesystem·memory·time·fetch)는 그대로 돈다. 깨지는 것 — `allow_paths` 에 없는 폴더(`EPERM`), 스스로 샌드박스를 거는 프로그램
  (`sandbox_apply: Operation not permitted` — Chrome 을 띄우는 서버 등), `~/.docker` 를 읽는 `docker run`.
  남는 위험: 허용한 자리의 것은 서버가 마음대로 바꾼다. 홈의 나머지는 읽을 수 있고 네트워크로 보낼 수 있다. 컨테이너 데몬처럼 밖에서 도는 프로그램에 시키는 일은 막지 못한다.
- **끝내기**: stdin 을 닫고 기다린다 → SIGTERM → 그룹째 SIGKILL. 그냥 버려도 그룹째 끝낸다. `setsid` 로 그룹을 벗어난 손자(Linux 에서 가둔 서버는 예외)와, Windows 에서 부모를 잃은 손자는 잡지 못한다.
- **HTTP**: https 만(평문은 `localhost`·`127.0.0.1`·`::1`), 인증서는 OS 가 판단한다. 리디렉션은 따르지 않는다. 헤더 값·환경 값·주소의 경로와 쿼리는 Debug 와 오류에 나오지 않는다.
- **stderr**: 읽어서 버린다. 서버가 못 떴을 때만 끝 1KiB 를 `ConnectError::stderr` 로 준다 — 설정의 비밀(환경 값·헤더 값·주소의 쿼리 값·`--token` 같은 이름의 인자)은 가린다. 6바이트 미만과, 이름이 비밀 같지 않은 경로·낱말은 가리지 않는다.
  설정에 없는 비밀은 가리지 못하므로 사용자에게만 보이고 모델에는 주지 않는다. 같은 가림을 `ServerConfig::redact` 로 내준다(도구 결과에 쓴다).
- **설정 파일을 찍은 글**: `McpConfig::redact` 는 틀린 서버의 값과, 멀쩡한 서버의 `{env:…}` 섞인 값·주소의 비밀번호가 든 인자를 파일에 **적힌 자리째**(`"이름": 값`) 가린다. 값만 떼어 가리는 것은 키의 꼴이거나 글자와 숫자가 뒤섞인 값뿐이다 — 흔한 낱말을 어디서나 가리면 모델이 고쳐 쓴 파일이 망가진다.
  틀린 서버의 짧거나 낱말뿐인 비밀을 값만 떼어 찍으면(`grep -o`) 가리지 못한다.
- **상한**: `Limits`(시간, 메시지·스트림·결과 크기)와 고정값(설명 4KiB, 스키마 64KiB·깊이 32, 도구 512개, 페이지 64개).
- **서버가 준 것은 신뢰하지 않는다.** 도구 이름은 `[A-Za-z0-9_-]` 이고 `<서버>__<도구>` 가 64자 이하여야 한다. 맞지 않으면 그 도구를 뺀다 — 규격이 허용하는 `.` 도 모델 API 의 함수 이름에
  쓸 수 없어 뺀다. 설명·결과·오류 글은 문자열로 주므로 화면에 낼 때 `omk_bridge_host::visible` 을 거친다.
- **도구 주석(`readOnlyHint` 등)은 서버의 주장**이다. `UntrustedAnnotations` 로만 내주며 권한 판정에 쓰지 않는다.

## 하지 않는 것

resources · prompts · sampling · elicitation · roots · OAuth, 옛 HTTP+SSE 전송, `subscriptions/listen` 과 HTTP GET 스트림(도구 목록이 바뀐 알림), 끊긴 SSE 이어 받기,
`outputSchema` 검증, 서버 안내문(`instructions`), 죽은 서버의 자동 재시작. 서버가 사용자 입력을 되물으면 `McpError::InputRequired` 다.

## 시험

`CI=true cargo test -p omk-mcp` — 메모리 안 가짜 서버, 루프백 HTTP 서버, `/bin/sh` 로 띄운 실제 자식(unix 만).
