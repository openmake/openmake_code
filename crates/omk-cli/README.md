# omk-cli

터미널에서 쓰는 OpenMake Code — 실행 파일 이름은 `openmake-code` 다. 기준은 Node 판(openmake_llm 의 `apps/cli`)이고 명령·옵션·문구·종료 코드·설정
파일이 같다. 작업은 서버가 몰고, 이 실행 파일은 브리지 기기(도구 실행)와 터미널 표시만 맡는다. REST 는 `omk-api`, 브리지는 `omk-bridge-host`·`omk-bridge-conn` 을 쓴다.

## 설치

[릴리스](https://github.com/openmake/openmake_code/releases)의 실행 파일 하나다. 내려받아 PATH 에 둔다. 설정(`~/.openmake`)은 Node 판과 같은 것을 쓰므로 다시 로그인하지 않는다.

**Node 판을 먼저 지운다.** 명령 이름이 같아 둘 다 있으면 PATH 에서 앞선 쪽이 돈다.

```bash
npm rm -g @openmake/cli      # npm link 로 깐 경우. alias 로 쓰고 있었으면 셸 설정에서 그 줄을 지운다
```

macOS(Apple Silicon):

```bash
V=0.8.3
curl -fLO "https://github.com/openmake/openmake_code/releases/download/v$V/openmake-code-$V-macos-arm64"
curl -fsSL "https://github.com/openmake/openmake_code/releases/download/v$V/SHA256SUMS" | grep "openmake-code-$V-macos-arm64" | shasum -a 256 -c
mkdir -p ~/.local/bin && install -m 755 "openmake-code-$V-macos-arm64" ~/.local/bin/openmake-code
hash -r; which -a openmake-code      # ~/.local/bin/openmake-code 하나만 나와야 한다
```

서명·공증이 없어 브라우저로 받으면 macOS 가 막는다. 위처럼 `curl` 로 받거나 `xattr -d com.apple.quarantine <파일>` 을 한 번 돌린다.

Windows(x64, PowerShell):

```powershell
$V = '0.8.3'; $url = "https://github.com/openmake/openmake_code/releases/download/v$V"
$dir = "$env:LOCALAPPDATA\Programs\openmake-code"; New-Item -ItemType Directory -Force $dir | Out-Null
curl.exe -fL -o "$dir\openmake-code.exe" "$url/openmake-code-$V-windows-x64.exe"
(Get-FileHash "$dir\openmake-code.exe").Hash; curl.exe -fsSL "$url/SHA256SUMS" | Select-String "openmake-code-$V-windows-x64"   # 두 값이 같아야 한다
[Environment]::SetEnvironmentVariable('Path', "$dir;" + [Environment]::GetEnvironmentVariable('Path', 'User'), 'User')
```

새 터미널에서 `where.exe openmake-code` 로 하나만 나오는지 본다. 판을 올릴 때는 같은 자리에 덮어쓴다.

실행 파일에 든 외부 소프트웨어의 라이선스 글은 같은 릴리스의 `THIRD_PARTY_LICENSES-macos-arm64.txt`·`THIRD_PARTY_LICENSES-windows-x64.txt` 에 있다.

## 명령

| 명령 | 하는 일 | 종료 코드 |
|---|---|---|
| `login` | 서버 주소·API key 를 저장한다 | 0, 키 형식이 다르면 1 |
| `status` | 서버의 로컬 실행 기능, PC·폴더 id, 접속 기기 | 0, 조회 실패 1 |
| `connect [dir]` | 폴더를 상주 연결한다 | Ctrl+C 로 끝내면 0 |
| `"목표" [--dir .] [--yes] [--resume]` | 작업을 만들어 끝까지 따라간다 | 완료 0, 그 밖 1 |
| `tasks [--all] [--dir .]` | 이 폴더에서 만든 작업 목록 | 0 |
| `show <taskId> [--steps] [--diff]` | 작업 기록을 다시 본다 | 0 |
| `resume <taskId> [--dir .] [--yes]` | 이어하기(진행 중이면 따라가기) | 완료 0, 그 밖 1 |
| `share <taskId> [--link] [--preview] [--off] [--open] [--republish] [--no-steps] [--no-diff] [--no-artifacts] [--yes]` | 읽기 전용 링크 | 0, 비대화형에서 `--yes` 없으면 1 |
| `help`·`--help`·`-h`·인자 없음 | 도움말 | 0 |

오류는 표준 오류에 내고 1 로 끝난다. 모르는 옵션은 목표 글의 일부다.

서버 주소가 `http://` 이고 이 PC(`localhost`·`127.0.0.1`·`[::1]`)가 아니면 로그인·조회·연결을 모두 거절한다(API key 가 그대로 드러난다). 믿을 수 있는
망이면 명령마다 `--insecure-http` 를 붙이거나 `OMK_INSECURE_HTTP=1` 을 켠다.

### 실험: `agent ["할 일"] [--continue | --resume <세션 id>] [--dir .] [--model <id>] [--plan] [--auto-edit | --ask-edit] [--max-steps <n>] [--context-tokens <n>] [--no-tui]`

에이전트 루프가 서버가 아니라 이 PC 에서 돈다(`crates/omk-agent`). 서버는 모델 호출(`/api/v1/chat/completions`)만 맡고 작업 기록을 만들지 않는다.
폴더 안의 파일을 읽고 고치고 셸 명령을 돌린다. 자격증명 이름의 파일과 `.openmake`·`.git` 은 지목해도 읽거나 고치지 않는다.

- 파일 변경은 바뀔 내용을 보이고 묻는다 — `y` 이번만, `a` 이 세션 동안 파일 변경 모두, `n` 거부. 길면 앞부분만 보이고 `v` 로 전체를 본다.
  `--auto-edit` 를 주면 묻지 않는다. 설정으로 묻지 않게 해 두었으면 `--ask-edit` 로 다시 묻게 한다.
- 셸 명령은 `--auto-edit` 와 상관없이 묻는다. `a`(이 세션 동안 모두)는 샌드박스가 켜진 macOS 에서만 나온다. `OMK_BRIDGE_AUTO_APPROVE=1` 은 셸 명령에만 듣는다.
- 표준 입력이 터미널이 아니면 물을 수 없어 거절한다(위의 두 설정과 MCP 의 `allow` 는 그때도 듣는다). 거절은 모델에 알리고 계속한다.
- `--max-steps` 는 모델을 부르는 횟수의 상한이다(기본 50). 같은 호출이 잇달아 3번 실패해도 멈춘다.
- Ctrl+C 는 모델 호출과 실행 중인 명령(그 자식까지)을 끝내고 130 으로 끝난다.
- `--model` 이 없으면 서버의 자체 운영 모델(`/api/v1/models` 의 `owned_by` 가 `openmake`)을 쓴다. 없으면 외부 모델을 대신 고르지 않고 오류로 끝난다.
- 외부 provider 의 모델은 `--model` 이나 설정으로 지정했을 때만 쓴다. 읽은 파일 내용이 그 provider 로 나가며, 시작할 때 표준 오류로 알린다.
- 답은 표준 출력, 모델 이름과 도구 진행은 표준 오류.
- API 키에 `chat` 스코프가 있어야 한다(서버가 모는 다른 명령은 `bridge` 스코프). 암호화 없는 원격 서버의 거절과
  `--insecure-http` 는 다른 명령과 같다.
- 한 번 묻는 꼴은 답하면 0, 그 밖(`--max-steps` 번 불러도 끝나지 않음 포함)은 1. 바뀔 수 있는 명령이라 `help` 에는 나오지 않는다.

#### 대화형

할 일을 주지 않으면 대화형이다(표준 입력이 터미널일 때만 — 아니면 사용법을 내고 1). 표준 출력도 터미널이면 전체 화면이고, `--no-tui`·`NO_TUI=1`·
`TERM=dumb`(Windows 밖에서는 `TERM` 이 없을 때도)이면 줄 단위다. 명령은 같다.

| 입력 | 하는 일 |
|---|---|
| `/help` | 명령 목록 |
| `/model [id]` | 모델 목록을 보거나 바꾼다. 외부 모델로 바꾸면 지금까지의 대화도 그 provider 로 나간다 |
| `/plan`, `/build` | 계획 모드를 켜고 끈다(아래) |
| `/mcp` | MCP 서버의 상태와 도구 수 |
| `/clear` | 새 세션. "모두 허용"도 풀리고 지침 파일을 다시 읽는다. MCP 서버는 그대로 쓴다 |
| `/compact` | 앞부분을 요약해 컨텍스트를 비운다 |
| `/sessions` | 이 폴더의 세션 |
| `/exit`, Ctrl+D | 끝낸다 |
| Ctrl+C | 턴이 도는 중이면 그 턴만 멈춘다(실행 중인 명령은 자식까지). 입력을 기다릴 때는 잇달아 두 번이면 끝낸다 |

- `/usr/bin 을 봐줘` 처럼 둘째 `/` 가 있는 첫 낱말은 명령이 아니라 질문이다.
- 줄 단위에서는 턴이 도는 동안 친 글을 버린다(확인 창과 같은 규칙). 여러 줄을 붙여 넣으면 첫 줄만 질문이 된다.
- 끝내면 0 이다. 턴의 오류는 알리고 프롬프트로 돌아온다.

#### 전체 화면

위에서부터 대화, 여러 줄 입력, 상태 줄(모델 · 폴더 · `plan`/`build` · 컨텍스트 사용량 · 세션 id 앞자리)이다. 도구 호출은 한 줄이고 끝나면 그 줄이
`✓`·`✗` 로 바뀐다. 하위 에이전트의 것은 들여 쓴다. 대화는 2만 줄까지 들고 있고, 끝내면 화면이 사라진다(원문은 세션 파일에 있다).

| 키 | 하는 일 |
|---|---|
| Enter | 보낸다. 턴이 도는 동안에는 보내지 않고 글을 남겨 둔다 |
| Shift+Enter, Alt+Enter, Ctrl+J | 줄바꿈. Shift+Enter 는 kitty 키보드 규약을 아는 터미널에서만 구별된다 |
| 위/아래 | 줄을 옮긴다. 첫 줄·마지막 줄에서는 보낸 글의 기록(이어 한 세션의 질문 포함) |
| PageUp/PageDown | 대화를 넘겨 본다. 넘겨 보는 동안 새 글이 와도 보던 자리를 지킨다 |
| `/`, `@` | 명령, 폴더 안 파일 이름의 자동완성 — 위/아래로 고르고 Tab 이나 Enter 로 넣고 Esc 로 닫는다 |
| Ctrl+C | 도는 턴을 멈춘다. 쉬는 중이면 잇달아 두 번에 끝낸다 |
| Ctrl+D | 입력이 비었으면 끝낸다 |

- `@` 는 폴더를 하나씩 읽는다(`list` 도구와 같은 길). 폴더 밖, 자격증명 파일, `.git`·`.openmake`, 그런 자리를 가리키는 링크는 나오지 않는다. `.` 으로 시작하는
  이름은 `.` 을 쳐야 나온다. 고르면 `@` 없이 경로만 들어간다 — 파일 내용을 싣지는 않고 모델이 읽는다.
- 확인 창은 내용 전문을 보이고 위/아래·PageUp/PageDown 으로 넘긴다. 덜 보인 줄 수를 알리고, 폭을 넘어 접힌 줄에는 `↳` 를 붙인다. `y`·`a`·`n`(Esc 도 거부)만 듣는다.
  터미널이 낮아 내용이 한 줄도 보이지 않으면 거부만 받는다.
- **확인 창은 뜬 뒤 0.5초 동안 키가 없어야 답을 받는다.** 그 전에 친 키는 버리고, 버릴 때마다 다시 0.5초를 기다린다 — 치던 글의 `y` 가 허용이 되지 않게. 붙여 넣은
  글은 언제나 버린다. 붙여넣기를 알려 주지 않는(bracketed paste 가 없는) 터미널에서는 늦게 붙여 넣은 글을 키와 구별하지 못한다.
- 모델·도구·MCP·파일에서 온 글의 제어 문자는 아래 "확인 창"의 규칙대로 보이는 꼴로 놓는다. 답과 입력의 탭만 네 칸으로 바꾼다.
- 정상 끝, 오류, 패닉, SIGINT·SIGTERM·SIGHUP 에서 터미널 모드를 되돌린다. SIGKILL 뒤에는 `reset` 을 친다.
- 준비(로그인 확인, MCP 서버 띄우기)가 끝난 뒤에 화면이 뜬다. 준비하다 실패한 까닭은 보통 화면에 남는다.

#### 세션 저장

대화형의 대화는 `~/.openmake/sessions/<폴더 해시>/<세션 id>.jsonl` 에 턴마다 덧붙인다(Windows `%USERPROFILE%\.openmake\sessions`).
**읽은 파일의 내용과 명령의 출력이 그대로 들어간다.** API 키와 MCP 설정의 비밀만 `[REDACTED]` 로 가린다 — 다른 비밀은 가리지 않는다. 저절로 지워지지 않는다.

```bash
openmake-code agent --continue               # 이 폴더에서 마지막으로 쓴 세션을 잇는다. 할 일을 함께 주면 한 번만 묻는다
openmake-code agent --resume <세션 id>
openmake-code agent sessions                 # id, 시작 시각, 턴 수, 첫 질문
openmake-code agent sessions --delete <세션 id>
openmake-code agent sessions --delete-all    # 이 폴더의 것 모두. 모든 폴더의 것은 ~/.openmake/sessions 를 지운다
```

- 한 번 묻는 꼴은 `--continue`·`--resume` 을 주었을 때만 저장한다.
- 폴더는 0700, 파일은 0600 이다. 길목에 심볼릭 링크나 남의 것이 있으면 쓰지 않고 알린 뒤 저장 없이 계속한다. Windows 는 권한과 소유자를 보지 않는다.
- 이어 한 세션은 "모두 허용"을 물려받지 않는다. 다른 폴더의 세션과 다른 창에서 쓰는 중인 세션은 열지 않는다(목록에는 보인다).
- 깨진 줄이나 모르는 내용은 건너뛰고 알린다. 더 새로운 판이 쓴 파일은 열지 않는다.
- 하위 에이전트의 대화도 같은 파일에 별도 줄(`task`)로 남는다. 이어 할 때 모델에 보내지는 않는다.
- 모델과 계획 모드는 저장하지 않는다. 이어 할 때도 `--model`·설정이 없으면 자체 운영 모델이다.

#### 컨텍스트

모델 컨텍스트의 3/4 이 차면 줄인다: 먼저 최근 네 번의 모델 호출보다 오래된 도구 결과를 짧은 표시로 바꾸고, 그래도 넘으면 앞부분을 모델에게 요약시킨다.
세션 파일에는 원문이 남는다. 크기는 서버가 `/api/v1/models` 로 주면 그 값, 아니면 32768 이다(openmake_llm 은 아직 주지 않는다). 모델이 더 크면
`--context-tokens` 나 설정으로 알려 준다(4096 이상).

#### 사용자 설정

`~/.openmake/agent.json` — 없으면 기본값이다. 명령줄 옵션이 설정을 이긴다.

```json
{
  "model": "모델 id",
  "context_tokens": 131072,
  "max_steps": 80,
  "permissions": {
    "file_changes": "ask",
    "mcp": { "files": "allow", "web": { "search": "allow" } }
  },
  "mcp": {
    "servers": {
      "files": { "type": "local", "command": ["my-mcp-server", "--stdio"], "environment": { "MY_TOKEN": "…" } },
      "web": { "type": "remote", "url": "https://mcp.example.com/", "headers": { "Authorization": "Bearer …" } }
    }
  },
  "agents": {
    "explore": { "model": "작은 모델 id" },
    "review": { "description": "Reviews a change for bugs", "tools": "read_only", "prompt": "Be strict.", "max_steps": 20 }
  },
  "rsi": { "record_evidence": false }
}
```

- 권한은 0600 이어야 한다(토큰이 들어간다). 심볼릭 링크와 남의 것은 거절한다. 모르는 키나 틀린 값이 있으면 어느 키인지 알리고 끝난다.
- **작업 폴더 안의 파일은 설정이 될 수 없다.** 폴더의 `.openmake/`·`opencode.json` 은 읽지 않고, 홈을 작업 폴더로 열면 이 파일도 쓰지 않는다(알린다).
- `permissions` 의 값은 `"ask"`(기본)와 `"allow"`(묻지 않음)다. 셸 명령을 묻지 않게 하는 설정은 없다.
- `agents` 는 기본 종류(`explore`·`general`)를 고치거나 새 종류를 더한다. 새 종류에는 `description` 과 `tools`(`"read_only"` 또는 `"all"`)가 있어야 한다.
  `model` 이 없으면 부모의 모델을 쓴다.
- `rsi` 는 모두 꺼짐이 기본이다(아래 "증거 기록과 서버 지침(RSI)").

#### 증거 기록과 서버 지침(RSI)

서버의 자기개선(RSI)은 에이전트가 자주 실패하는 자리를 모아 짧은 지침을 만들고, 평가를 통과한 것만 다시 나눠 준다. 여기서는 그 재료(증거)를 주는 것과 지침을 받는 것을 저마다
따로 켠다. **기본은 모두 꺼짐이다** — 켜지 않으면 아무것도 쓰지 않고, 보내지 않고, 묻지 않는다.

| 키 | 켜면 하는 일 |
|---|---|
| `record_evidence` | 질문마다 끝난 상태, 도구 실패, 허용 거절, 중단을 `~/.openmake/evidence/<날짜>.jsonl`(날짜는 UTC)에 한 줄씩 쌓는다. 이 PC 에만 남는다 |
| `upload_evidence` | 쌓는 것을 로그인한 서버에도 올린다(`/api/rsi/evidence`). `record_evidence` 도 켜야 한다. 켜기 전에 쌓은 것은 올리지 않는다 |
| `inject_guidance` | 서버가 승격한 지침을 받아(`/api/rsi/guidance`) 시스템 프롬프트에 참고로 넣는다. 다른 둘과 상관없이 켤 수 있다 |

**켜기** — `~/.openmake/agent.json` 에 켤 것만 `true` 로 적는다. 다음 실행부터 듣고, 켜져 있으면 시작할 때마다 알린다.

```json
{ "rsi": { "record_evidence": true, "upload_evidence": true, "inject_guidance": true } }
```

```bash
openmake-code agent rsi [--dir .]            # 무엇이 켜졌는지, 쌓은 수, 마지막으로 올리고 받은 때, 주입 중인 지침
```

**끄기** — `false` 로 바꾸거나 `rsi` 를 통째로 지운다. 올리기만 멈추려면 `upload_evidence` 를, 이 PC 의 기록까지 멈추려면 `upload_evidence` 와 `record_evidence` 를 둘 다 끈다
(기록만 끄면 설정이 틀렸다고 알리고 시작하지 않는다). 이미 쌓은 것은 `~/.openmake/evidence` 를, 받아 둔 지침은 `~/.openmake/guidance.json` 을 지우면 없어진다.
이미 서버에 올라간 것은 여기서 지울 수 없다.

**서버로 가는 것** — `upload_evidence` 를 켰을 때 이벤트 하나에 드는 것은 이것이 전부다. 로그인한 API 키로 보내므로 서버는 누구의 것인지 안다.

| 무엇 | 꼴 |
|---|---|
| 무슨 일인가 | 정해진 낱말 — 끝남·도구 실패·허용 거절·중단, 성공·실패·시간 초과…, 실패의 갈래(`no_file`, `exit_code` 등), 중단된 때 하던 일(도구 이름이나 `model`), 허용을 물을 수 있는 실행이었는가 |
| 언제, 몇째인가 | 시각(UTC, 초까지), 그 질문을 시작한 때(`agent "질문"` 이면 프로그램을 띄운 때)부터 걸린 초, 세션 안의 몇째 질문이고 그 안의 몇째 이벤트인가 |
| 도구와 명령 | 내장 도구의 이름. 명령은 `git`·`cargo` 같은 흔한 프로그램이면 그 이름만, 아니면 `other`. 종료 코드 |
| 폴더·파일·세션·MCP 도구 | 해시뿐이다. 해시의 열쇠(`evidence/key`)는 이 PC 에만 있다 |
| 모델과 에이전트 | 모델 id(이 PC 의 경로면 `local`, 비밀처럼 보이면 가린다), `build`·`plan`, 모델 API 의 오류 상태 코드 |
| 수 | 모델 호출·도구 호출·실패·거절의 수 |
| 넣은 지침 | `inject_guidance` 도 켰으면 그 질문에 넣은 지침의 id 와 판, 상한을 넘어 넣지 못한 것의 id |
| 보낸 프로그램 | `omk-code` 와 버전, `code_agent`, 이벤트마다 만든 난수 `id` |

`inject_guidance` 를 켜면 지침을 물을 때 프로그램 이름, `build`·`plan`, 위와 같이 가린 모델 id 를 보낸다.

**가지 않는 것** — 질문, 답, 코드, 파일 내용, 명령줄, 출력, 오류 글, 파일·폴더·MCP 도구의 이름, 지침의 글. 가려서 보내는 것이 아니라 처음부터 싣지 않는다. `~/.openmake/evidence` 의
파일이 보내는 것과 같은 꼴이므로, `record_evidence` 만 켜고 무엇이 쌓이는지 먼저 볼 수 있다.

쌓기와 올리기:

- 하루 1MiB, 모두 8MiB, 30일까지다. 넘으면 그날은 더 쌓지 않고, 오래된 날부터 지운다. 폴더 0700, 파일 0600. Windows 는 권한을 따로 좁히지 않고
  사용자 폴더(`%USERPROFILE%`)의 접근 권한을 물려받는다 — 보통 본인과 관리자만 읽는다. 해시의 열쇠와 `guidance.json` 도 그렇다. 그 폴더를 남과 나눠 쓰면 켜지 않는다.
- 올리기는 다음 질문을 시작할 때 뒤에서 한다 — 100개씩, 한 번에 10묶음까지. 답을 기다리게 하지 않고, 실패해도 알리지 않는다. 서버가 잠깐 안 되면 1분, 기능이 없거나(404·501)
  거절하면 1시간부터 두 배씩, 하루까지 물러난다. 못 올린 것은 `evidence/upload-<서버 해시>/` 에 512KiB, 7일까지 두고 오래된 것부터 버린다. 프로그램이 올리는 도중에 끝나면 같은 것을
  다시 보낼 수 있다 — 이벤트의 `id` 로 서버가 거른다.
- 올리기 직전에 서버의 시각을 묻는다(`GET /api/health` — 키도 증거도 싣지 않는다). 서버는 질문을 시작한 때를 자기 시계로 견주므로, 이 PC 의 시계가 앞섰으면 그만큼 시각을 당겨 보낸다. 서버의 시각이
  초까지라 맞는 시계여도 1~2초 이르게 적힌다. 이 PC 의 기록은 고치지 않는다. 시각을 알 수 없으면 보내지 않고 물러난다.
- 서버가 지금 모으는지 모르면 — 받아들인 적이 없거나 하루 쉰 뒤면 — 이벤트 하나만 보내 답을 보고, 모은다고 할 때 나머지를 보낸다.
- **서버의 웹에서 수집 고지를 확인해야 모인다**(고지를 두는 서버). 확인하지 않았거나 웹에서 수집을 껐으면 서버가 답에 그렇게 적고(`collecting: false` — 둘 중 무엇인지는 적지 않는다), 모아 둔 것을
  버리고 하루 동안 이 PC 에도 쌓지 않는다. 웹에서 확인하거나 켠 뒤에도 그 하루가 지나야 다시 모은다. 고지를 보기 전에 시작한 질문의 것은 서버가 버린다 — 그래서 걸린 초를 함께 보낸다.
- 그런 말 없이 하나도 받지 않으면(기능을 끈 서버, 까닭을 적지 않는 옛 서버) 모아 둔 것을 버리고 하루 동안 올릴 것을 모으지도 보내지도 않는다. 이 PC 의 기록은 이어지므로, 원하지 않으면 위의
  "끄기"대로 끈다. 어느 쪽이든 하루 뒤에 이벤트 하나로 다시 해 본다.
- 쌓지 못하면 한 번 알리고 일은 그대로 하며, 다음 이벤트부터 다시 해 본다.

서버 지침:

- **믿지 않는 글이다.** 정해진 구획에 한 줄씩 넣고 모델에도 그렇게 알린다. 도구의 범위와 확인은 이 글과 상관없이 정해진다. 하위 에이전트에는 넣지 않는다.
- **그래도 이미 허용한 것 안에서는 모델을 움직일 수 있다.** 파일 변경을 묻지 않게 했거나(`--auto-edit`, `file_changes`) "모두 허용"을 골랐거나 MCP 도구를 미리 허용했으면, 나쁜 지침에
  따른 일도 묻지 않고 돈다. 그렇게 쓸 때는 믿는 서버에서만 켠다.
- 하나에 1KiB, 모두 4KiB, 8개까지다. 넘는 것은 자르지 않고 뺀다. 보이지 않는 글자(폭 없는 글자, 방향을 바꾸는 글자)는 지운다. 기한이 지났거나 이 에이전트(`build`,
  계획 모드는 `plan`)·모델의 것이 아니면 쓰지 않는다.
- 질문을 시작할 때와 도는 동안 1분마다 서버에 확인한다. 답은 0.3초까지만 기다리고, 늦으면 가진 것으로 시작해 답이 온 뒤의 모델 호출부터 바꾼다. **서버가 끄면 가진 것을 버리고, 도는 중인 질문에서도 다음 모델 호출부터 뺀다.**
- 받지 못해도 알리지 않고 증거 올리기와 같은 간격으로 물러난다. 기능이 없거나 거절하면 가진 것도 버리고, 한 시간 넘게 확인하지 못한 것은 쓰지 않는다.

#### 지침 파일

`~/.openmake/AGENTS.md` 와 작업 폴더 루트의 `AGENTS.md`(없으면 `CLAUDE.md`)를 시스템 프롬프트 끝에 붙인다. 파일마다 16KiB 까지다. 받은 저장소의 글이라 신뢰하지
않는다 — 모델에도 그렇게 알리고, 도구의 범위와 확인은 이 글과 상관없이 정해진다. 폴더 밖이나 자격증명 파일을 가리키는 링크는 읽지 않는다.

#### MCP 서버

- 시작할 때 함께 띄우고 끝낼 때(Ctrl+C 포함) 끝낸다. 못 뜬 서버는 까닭과 표준 오류의 끝부분을 보이고 나머지로 계속한다.
- 도구는 `<서버>__<도구>` 로 모델에 보인다. 이름에 `.` 처럼 쓸 수 없는 글자가 있는 도구는 빼고 알린다.
- 부를 때마다 서버·도구·보낼 인자를 보이고 묻는다 — `y` 이번만, `a` 이 세션 동안 이 도구, `n` 거부. 서버가 스스로 읽기 전용이라고 해도 묻는다.
- **macOS 와 bwrap 이 도는 Linux 에서는 로컬 서버를 셸 명령과 같은 샌드박스에 가둔다.** 쓰기는 작업 폴더·`/tmp`·서버 전용 폴더(`~/.openmake/mcp/<이름>`)만, 문서·데스크톱·사진 같은 개인 폴더와 자격 파일은
  읽지 못한다. 처음 가두는 서버는 그렇다고 알리고 패키지를 한 번 다시 받는다. 서버를 설정에서 지우면 전용 폴더는 직접 지운다.
  - 다른 폴더를 쓰는 서버에는 그 폴더를 연다: `"files": { "type": "local", "command": […], "allow_paths": ["/절대/경로"] }`. 폴더째 읽고 쓸 수 있다. 링크를 거치는 경로와 홈 전체는 거절하고,
    `~/.ssh` 같은 자격 자리는 적어도 열리지 않는다.
  - 가두면 돌지 않는 서버(브라우저를 띄우는 것, `docker run`)는 `"sandbox": false` 로 푼다.
  - Linux 에서 더 다른 것: `/tmp` 는 서버마다 빈 것이고 서버가 끝나면 사라진다. `/run` 의 소켓(docker·D-Bus — 키링·알림)과 다른 프로세스는 보이지 않는다. 서버가 띄운 것은
    모두 서버와 함께 끝난다.
  - 막혀서 실패한 호출에는 그 까닭과 여는 법이 붙는다.
- **Windows, bwrap 을 쓸 수 없는 Linux(아래 "확인 창"), `"sandbox": false`, `OMK_BRIDGE_SANDBOX=0` 에서는 가두지 않는다** — 서버가 사용자 권한으로 돈다. 상태 줄에 `격리 없음`, 확인 창에 그 뜻이 나온다. 믿는 것만 적는다.
- 서버의 현재 폴더는 작업 폴더가 아니라 홈이다 — 받은 저장소의 `.npmrc` 같은 파일이 서버를 바꾸지 못하게.

#### 계획 모드와 하위 에이전트

- `--plan` 이나 `/plan` 이면 `read`·`list`·`code_nav` 만 쓴다. 고치기·실행·MCP·하위 에이전트는 모델에 보이지 않고, 불러도 거절한다. `/build` 로 돌아온다.
- 모델은 `task` 도구로 하위 에이전트에게 일을 맡길 수 있다. `explore` 는 읽기만 하고, `general` 은 같은 도구를 같은 확인을 거쳐 쓴다. 확인 창에는
  `[하위 에이전트가 요청: general]` 이 붙는다. "모두 허용"은 부모와 함께 쓴다.
- 하위 에이전트는 새 대화로 시작해 마지막 글만 부모에게 돌려준다. 다시 맡기지는 못한다. 진행은 들여 쓴 줄로 보인다. 단계 상한은 `--max-steps` 와 따로다(`explore` 20, 나머지 30).

## 설정 파일

- `~/.openmake/config.json`(Windows `%USERPROFILE%\.openmake\config.json`) — `serverUrl`·`apiKey`, 권한 0600. Node 판에서 로그인했으면 그대로 쓴다.
- `~/.openmake/device-id` — PC id. 폴더별 기기 id 는 `<PC id>-r-<폴더 해시>` 다.
- `~/.openmake/agent.json`·`AGENTS.md` — 로컬 에이전트의 사용자 설정과 지침(위 "사용자 설정"·"지침 파일").
- `~/.openmake/sessions/` — 로컬 에이전트의 세션(위 "세션 저장").
- `~/.openmake/evidence/` — 켰을 때만. 실행 결과의 신호(위 "증거 기록과 서버 지침(RSI)").
- `~/.openmake/guidance.json` — 켰을 때만. 받아 둔 서버 지침(위와 같다). 권한 0600.
- `~/.openmake/browser-owner.lock`·`browser-profile` — `OMK_BRIDGE_BROWSER=1` 일 때만. Windows 에서는 켜도 브라우저를 쓰지 않는다(루트 README "로컬 브라우저"). 한 PC 의 브라우저 주인은 CLI 하나다(Node 판과 같은 잠금).

## 확인 창

셸 실행은 매번 묻는다. "이 작업 동안 모두"(`a`)는 샌드박스가 켜진 macOS 에서만 보이고, Windows 는 매번 확인한다. 표준 입력이 터미널이 아니면 셸 실행과
승인 대기를 모두 거절한다 — 셸 실행을 묻지 않게 하는 것은 `OMK_BRIDGE_AUTO_APPROVE=1` 뿐이고 `--yes` 는 서버 도구 승인만 넘긴다.
대화는 한 번에 하나다. 입력이 끝나면(Ctrl+D) 거절한다. 질문이 뜨기 전에 터미널에 친 글은 Enter 를 치지 않은 글자까지 버린다 — 보지 못한 것을
허용하지 않게. 여러 답을 한꺼번에 붙여 넣어도 첫 줄만 답이 된다. 표준 입력이 파이프이거나 Windows 의 mintty(Git Bash)면 버리지 않는다.

허용한 명령은 OS 샌드박스로 감싼다 — 폴더 밖 쓰기와 비밀 파일(`.ssh`·`.aws`, `~/.openmake` 의 토큰·대화 기록·설치본 `.env` 등) 읽기를 커널이 막는다. macOS 는
`sandbox-exec`, Linux 는 bubblewrap(`bwrap`)이다.

- **도구 캐시는 연결 폴더마다 따로다.** 샌드박스 안의 npm·pnpm·yarn·corepack·pip·uv·cargo·go·gradle·maven 등은 `~/.openmake/exec-cache/<폴더>` 를 쓴다. 터미널에서 쓰는
  `~/.npm`·`~/.cargo` 같은 공용 캐시에는 쓰지 못한다(거기 심은 파일은 나중에 샌드박스 밖에서 실행된다). 그래서:
  - 폴더마다 첫 설치는 패키지를 다시 받는다. `npx <설치 안 된 패키지>` 와 corepack 의 첫 내려받기도 그대로 된다.
  - `npx playwright install` 처럼 정해진 공용 자리에 쓰는 명령과 `cargo install`·`npm i -g` 는 터미널에서 실행한다.
  - 30일 쓰지 않은 폴더의 캐시는 지운다. 다른 자리에 두려면 `OMK_BRIDGE_EXEC_CACHE=<절대 경로>`.
- **다른 앱을 거쳐 나가지 못한다.** macOS 에서 `open`(앱·주소 열기)·다른 앱에 보내는 AppleScript·`defaults write` 는 막힌다. 브라우저는 직접 연다.
- **격리가 없는 기기** — Windows, bwrap 을 쓸 수 없는 Linux, `OMK_BRIDGE_SANDBOX=0` 에서는 허용한 명령이 사용자의 권한 그대로 돈다. 로그인 토큰·대화 기록·SSH 키도 읽을 수 있다.
  확인 창이 제목 아래에 `격리 없이 실행됩니다` 라고 알린다. Linux 는 연결할 때 `bwrap` 을 실제로 띄워 보고 되면 쓴다. 설치했는데도 경고가 보이면 배포판이 일반
  사용자의 네임스페이스를 막은 것이다(`sysctl kernel.apparmor_restrict_unprivileged_userns` 가 1 이면 bwrap 용 AppArmor 프로파일이 필요하다). Ubuntu 24.04 는
  `sudo apt install bubblewrap apparmor-profiles` 뒤에 `sudo cp /usr/share/apparmor/extra-profiles/bwrap-userns-restrict /etc/apparmor.d/` 와
  `sudo apparmor_parser -r /etc/apparmor.d/bwrap-userns-restrict` 를 한 번 한다. `/tmp` 는 폴더마다 따로 보인다.
- **남는 위험** — 샌드박스 **밖에서 이미 돌고 있는** 서버에 유닉스 소켓으로 붙을 수 있으면 그 서버를 거쳐 나갈 수 있다: macOS 에서 띄워 둔 tmux 와 docker(Linux 의 bwrap 은
  `/run`·`/tmp` 의 소켓을 가린다). 네트워크는 막지 않는다. 홈 폴더 전체를 연결하면 공용 캐시와 셸 설정도 연결한 폴더라 쓸 수 있다.

파일 올리기는 따로 묻는다 — 에이전트가 브라우저로 폴더의 파일을 웹사이트에 올리려 하면 사이트와 실제 파일 경로를 보이고 묻는다. `a` 로 준 일괄 승인은 여기에
쓰이지 않는다.
답하기 전에 요청이 만료되거나 작업·연결이 끝났으면 허용해도 실행하지 않고, 다음 질문보다 먼저 `만료된 요청이라 실행하지 않았습니다` 를 찍는다.

사용자가 보고 정하는 글은 보이는 꼴로 바꿔 찍는다(`omk-bridge-host` 의 `visible` — 상주 앱과 같은 규칙) — 셸 명령과 폴더, 승인 대기의 도구 이름·질문·선택지, 외부 MCP
서버의 항목, `share` 의 미리보기다. 그대로 찍으면 `echo bad<ESC>[2K<CR>ls -la` 가 화면에 `ls -la` 로만 남는다. 실행하거나 서버에 보내는
값은 원문이다.

- 제어 문자(C0·DEL·C1), 방향 바꿈, 폭 없는 글자와 보이지 않는 서식 문자는 `\x1b`·`\r`·`\t`·`\u{202e}` 로 찍는다. 이모지를 잇는 U+200D 도
  이렇게 보인다. 명령에 원래 적힌 `\x1b` 네 글자와는 모양이 같다.
- 여러 줄 명령은 `여러 줄 명령 (3줄):` 아래에 줄마다 번호를 붙인다. 앞줄이 화면 밖으로 밀려도 마지막 줄의 번호로 안다.
- 질문은 둘째 줄부터 앞에 `│` 를 붙여 CLI 의 안내 줄과 구별한다. 이름·선택지처럼 한 줄이어야 하는 글의 줄바꿈은 `\n` 으로 찍는다.
- 작업 목록·결과·진행 표시는 바꾸지 않는다.

## Node 판과 다른 점

| 무엇 | Node 판 | 이 판 | 왜 |
|---|---|---|---|
| 작업 생성의 답을 못 받음(접속 끊김·시간 초과·409) | 한 번 보내고 실패 | 같은 제출 키로 두 번까지 다시 보낸다 | 서버가 키로 알아봐 작업이 둘 생기지 않는다 |
| 따라가는 중 Ctrl+C | 신호로 죽는다 | 실행 중인 명령·연결·Chrome 을 정리하고 130 | 코어가 명령을 별도 프로세스 그룹에서 돌려 Ctrl+C 가 닿지 않는다. 셸이 보는 코드는 같다 |
| 묻는 중 Ctrl+C | 조용히 0 | 130(신호) | 취소가 성공으로 보이지 않게 |
| 묻는 중 Ctrl+D | 조용히 0 이거나 멈춰 있다 | 거절·취소(`login` 은 같은 0) | 답할 사람이 없으면 거절 |
| 확인 창이 겹침 | 한 줄이 두 질문에 답이 된다 | 앞 질문이 끝난 뒤 다음을 묻는다 | 보지 못한 명령을 허용하지 않게 |
| 확인·승인·게시 미리보기의 제어 문자, 여러 줄 | 명령은 그대로 찍고 질문은 일부만 지운다 | 보이는 꼴로 찍고 줄마다 표를 붙인다 | 본 것과 실행되는 것이 달라지지 않게 |
| `login` 에 두 줄을 파이프로 한꺼번에 줌 | 둘째 줄을 잃고 저장하지 않는다 | 저장한다 | 표준 입력을 줄 단위로 읽는다 |
| 입력 줄 편집 | readline(화살표·이력) | 터미널의 기본 편집(`agent` 의 전체 화면만 화살표·이력) | 의존성을 더하지 않는다 |
| 깨진 서버 주소·키 | JS 예외 문구(주소는 스택까지) | `서버 주소가 올바르지 않습니다`·`API 키 형식이 올바르지 않습니다` | 값을 오류에 싣지 않는다 |
| JSON 이 아닌 오류 응답 | 본문을 그대로 | `HTTP <코드>` | 프록시의 HTML 을 터미널에 쏟지 않는다 |
| 요청 시간 상한 | 300초(undici) | 60초 | |
| `mcp_elicit` 항목 순서 | 서버가 준 순서 | 이름순 | `omk-api` 의 인자 표가 이름순이다 |
| 첫 낱말이 `agent` | 목표 글의 일부 | 실험 명령 | 그런 목표는 따옴표로 묶는다(`"agent 고치기"`) |
| 끝낼 때 남은 Chrome | 잠금을 그 pid 에 넘긴다 | Chrome 이 끝난 뒤 잠금을 놓는다 | 코어가 끝을 기다린다 |

## Node 판과 대조

Node 판의 빌드 결과를 주면 같은 시험을 Node 판에 돌린다. 기대값은 여섯만 빼고 같다 — 재전송 시험
(`creation_is_resent_with_the_same_key`)과 제어 문자 시험 셋(`terminal_*` 둘, `share_preview_cannot_hide_what_is_published`)은 Node 판에
없는 동작이라 건너뛰고, Ctrl+C 시험 둘은 끝나는 방식이 판마다 다르다.

```bash
cargo test --locked -p omk-cli
OMK_CLI_NODE=<openmake_llm>/apps/cli/dist/index.js cargo test --locked -p omk-cli --test commands --test bridge
```
