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

## 설정 파일

- `~/.openmake/config.json`(Windows `%USERPROFILE%\.openmake\config.json`) — `serverUrl`·`apiKey`, 권한 0600. Node 판에서 로그인했으면 그대로 쓴다.
- `~/.openmake/device-id` — PC id. 폴더별 기기 id 는 `<PC id>-r-<폴더 해시>` 다.
- `~/.openmake/browser-owner.lock`·`browser-profile` — `OMK_BRIDGE_BROWSER=1` 일 때만. 한 PC 의 브라우저 주인은 CLI 하나다(Node 판과 같은 잠금).

## 확인 창

셸 실행은 매번 묻는다. "이 작업 동안 모두"(`a`)는 샌드박스가 켜진 macOS 에서만 보이고, Windows 는 매번 확인한다. 표준 입력이 터미널이 아니면 셸 실행과
승인 대기를 모두 거절한다 — 셸 실행을 묻지 않게 하는 것은 `OMK_BRIDGE_AUTO_APPROVE=1` 뿐이고 `--yes` 는 서버 도구 승인만 넘긴다.
대화는 한 번에 하나다. 입력이 끝나면(Ctrl+D) 거절한다. 질문이 뜨기 전에 터미널에 친 글은 Enter 를 치지 않은 글자까지 버린다 — 보지 못한 것을
허용하지 않게. 여러 답을 한꺼번에 붙여 넣어도 첫 줄만 답이 된다. 표준 입력이 파이프이거나 Windows 의 mintty(Git Bash)면 버리지 않는다.
macOS 샌드박스 안에서는 홈의 도구 캐시 데이터만 쓸 수 있다 — `~/.cargo`·`~/.gradle`·`~/.m2`·`~/.yarn` 이 아직 없으면 그 도구를 터미널에서 한 번 실행해
두어야 한다. 캐시 안이라도 나중에 사용자가 켤 때 실행되는 자리에는 쓰지 못한다. 그래서 두 가지가 달라진다:

- `npx <설치 안 된 패키지>` 는 `~/.npm/_npx` 에 쓰지 못해 실패한다(npm 이 "root-owned files" 라고 안내하지만 권한 문제가 아니다 — `sudo chown` 을 하지
  않는다). `npx --cache "$TMPDIR/npx-cache" <패키지>` 로 실행하거나 프로젝트에 설치해 쓴다. 이미 설치된 패키지의 `npx` 는 그대로 된다.
- corepack 이 처음 받는 yarn·pnpm 판은 터미널에서 한 번 실행해 두어야 한다(받아 둔 판은 그대로 된다).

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
| 입력 줄 편집 | readline(화살표·이력) | 터미널의 기본 편집 | 의존성을 더하지 않는다 |
| 깨진 서버 주소·키 | JS 예외 문구(주소는 스택까지) | `서버 주소가 올바르지 않습니다`·`API 키 형식이 올바르지 않습니다` | 값을 오류에 싣지 않는다 |
| JSON 이 아닌 오류 응답 | 본문을 그대로 | `HTTP <코드>` | 프록시의 HTML 을 터미널에 쏟지 않는다 |
| 요청 시간 상한 | 300초(undici) | 60초 | |
| `mcp_elicit` 항목 순서 | 서버가 준 순서 | 이름순 | `omk-api` 의 인자 표가 이름순이다 |
| 끝낼 때 남은 Chrome | 잠금을 그 pid 에 넘긴다 | Chrome 이 끝난 뒤 잠금을 놓는다 | 코어가 끝을 기다린다 |

## Node 판과 대조

Node 판의 빌드 결과를 주면 같은 시험을 Node 판에 돌린다. 기대값은 여섯만 빼고 같다 — 재전송 시험
(`creation_is_resent_with_the_same_key`)과 제어 문자 시험 셋(`terminal_*` 둘, `share_preview_cannot_hide_what_is_published`)은 Node 판에
없는 동작이라 건너뛰고, Ctrl+C 시험 둘은 끝나는 방식이 판마다 다르다.

```bash
cargo test --locked -p omk-cli
OMK_CLI_NODE=<openmake_llm>/apps/cli/dist/index.js cargo test --locked -p omk-cli --test commands --test bridge
```
