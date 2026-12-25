# omk-app-core

상주 앱(`omk-app`)의 화면 없는 부분이다. Tauri 에 기대지 않으므로 두 OS 의 `cargo test` 로 다 돈다. 화면이 하는 말은 여기로 들어와 판정되고, 화면은 여기서 준 것을 그리기만 한다.

| 모듈 | 하는 일 |
|---|---|
| `model` | 상태기계 — 호스트 세대, 폴더, 확인 대기, 종료(12초 상한). 입력을 받아 할 일(`Effect`)을 낸다 |
| `controller` | 상태기계를 쥔 스레드 하나. 화면(`Shell`)과 OS·서버(`Backend`)를 밖에서 받는다 |
| `host` | `omk-bridge-host` 를 같은 프로세스의 스레드에서 돌린다. 끝은 언제나 `Exited(code)` 하나다 |
| `spawn` | exec 자식·Chrome 에 앱의 fd 와 키 환경 변수를 넘기지 않는다 |
| `dialog` | 확인·안내 창의 차례, 답의 판정(아래) |
| `menu`·`status`·`notice`·`tasks` | 트레이 메뉴 모양, 상태 글, 알림 글, 작업 창의 내용 |
| `settings`·`keys`·`identity` | 옛 앱과 같은 저장 자리, OS 보관함 |
| `migrate`·`handoff` | macOS 0.4.x 에서의 첫 실행 이전, 업데이트 때 새 판이 키를 넘겨받는 길(FIFO) |
| `update`·`download`·`replace.sh` | 서버 `GET /api/desktop/latest` 를 읽는 자체 업데이트. Windows 는 설치 파일을 `/P /R /UPDATE` 로 띄운다(묻지 않고 덮고 앱을 다시 켠다). 언제 묻고 무엇을 알리는지는 `controller` 가 정한다: 켠 뒤 5초와 그 뒤 하루마다(실패했으면 한 시간마다), 자동 확인은 한 판을 한 번만 묻는다 |
| `signature` | 업데이트 서명 확인(아래) |
| `staging` | 업데이트 파일을 두는 자리와 설치 직전의 재확인(아래) |
| `l10n` | 5개 언어(ko·en·ja·zh-Hans·de) |

## 확인 창의 판정

화면이 보낸 답은 다음이 모두 맞을 때만 받는다. 하나라도 어긋나면 아무 일도 일어나지 않고 창은 그대로 있다.

- 번호가 **지금 맨 앞에 있는** 확인의 것이다.
- 화면이 그 확인을 가져간 지 0.5초가 지났다(창이 뜨는 순간 누르던 키·클릭이 답이 되지 않게). 거부·닫기도 같다. 창을 띄우지 못했을 때만 기다리지 않고 거부한다.
- 그 확인이 **내놓은** 단추다 — 샌드박스가 꺼져 있으면(Windows 는 언제나) "이 작업 동안 모두 실행"은 없다.

확인을 기다리던 작업이 끝나거나 연결이 끊기면 그 확인은 스스로 닫히고, 서버는 만료와 같은 응답을 바로 받는다. 다른 작업의 확인은 그대로다.

서버·에이전트에서 온 글은 `omk_bridge_host::visible` 로 제어 문자·방향 바꿈 문자를 보이는 꼴로 바꾼다(`omk-cli` 와 한 벌).

## 저장 자리

| | macOS | Windows |
|---|---|---|
| 지원 폴더·기기 id | `~/Library/Application Support/OpenMakeCompanion` | `%APPDATA%\openmake-companion-desktop` |
| 설정 | UserDefaults `cc.openmake.code` | 같은 폴더의 `settings.json` |
| API 키 | 키체인 | 자격 증명 관리자 |

형식은 옛 앱과 같다 — 되돌려 깔아도 읽힌다. `OMK_COMPANION_ISOLATED_HOME=<폴더>` 를 주면 지원 폴더가 그 아래로, macOS 의 설정이
`<폴더>/Library/Preferences/cc.openmake.code.isolated.plist` 로 바뀐다(시험·손 확인용 — `defaults` 에 `.plist` 를 뺀 그 경로를 준다). API 키는 OS 보관함 대신 그 지원 폴더의 `isolated-keys/` 에 **암호화하지 않고** 둔다 — 사용자의 로그인 키체인·자격
증명 관리자를 읽지도 쓰지도 않는다. 시험용 키만 넣는다.

## 암호화되지 않은 서버(http)

원격 `http://` 서버에는 연결도 작업 창의 요청도 하지 않는다 — API 키와 명령이 암호화되지 않은 채 나간다(이 PC 자신의 주소는 된다). 사내망처럼 https 를 쓸 수 없으면 설정 창에서
그 주소에만 허용한다(CLI 의 `--insecure-http` 에 해당). 허용은 주소와 함께 저장되고(`insecureHttpServer`) 주소를 바꾸면 풀린다. 켜 두면 연결될 때마다 알리고 메뉴에 경고 줄이 남는다.

## 업데이트 파일의 자리

받은 파일은 `<지원 폴더>/updates/<새 폴더>/` 에 둔다(macOS 는 폴더 0700·파일 0600). 임시 폴더에 두지 않는다 — exec 샌드박스가 임시 폴더 쓰기를 열어 두어, 명령의
자식이 sha256 을 맞춘 뒤 설치 전에 파일을 바꿀 수 있다. 지원 폴더는 샌드박스의 쓰기 허용에 들지 않는다.

- 설치 직전에 다시 본다(`Staged::verify`): 폴더와 파일이 링크가 아니고, 이 사용자의 것이고, 남에게 열려 있지 않고, 하드링크가 없고, sha256 이 맞다. 다르면 설치하지 않고 알린다.
- macOS 의 교체 스크립트는 파일로 쓰지 않고 `bash -c` 로 준다(도는 중에 바꿔치기할 파일이 없다). 앱이 끝나기를 기다린 뒤 마운트 직전에 sha256 을 한 번 더 맞춰 본다.
- Windows 는 확인한 파일을 쓰기·삭제를 나누지 않는 핸들로 쥔 채 설치 프로그램을 띄운다.
- 남은 폴더는 1시간, 기록(`.log`)은 7일이 지나면 다음 기동 때 치운다.

막지 못하는 것:

- 샌드박스 밖에서 이 사용자 권한으로 도는 프로세스. 설치된 앱도 바꿀 수 있는 권한이라 여기서 막을 수 없다. Windows 는 샌드박스가 없어 앱이 띄운 명령도 여기에 든다 —
  설치 프로그램이 뜬 뒤 스스로 임시 폴더에 푸는 파일이 그 예다.
- 연결한 폴더가 지원 폴더를 품을 때(홈 전체를 연결한 경우 등) — 그 폴더의 쓰기가 열리므로 자리는 지켜지지 않고 재확인만 남는다. macOS 에서는 마지막 sha256 과 마운트 사이의 짧은 틈이 남는다.
- 공개 키를 묻기 전의 앱(0.9.0 까지)에서는 서버가 내준 sha256 자체. 아래 "업데이트 서명".

## 업데이트 서명

`identity.rs` 의 `UPDATE_PUBLIC_KEYS` 중 하나로 매니페스트 블록의 `size`·`signatures` 를 보고, 서명이 없거나 맞지 않는 새 판은
권하지 않는다(`update::check`). 목록이 비면 서명을 요구하지 않는다(0.9.0 까지가 그랬다). 받기 전에도 다시 보고(`update::fetch`) 크기까지 맞춘다. 맞춘 sha256 이 서명한 값이라 설치 직전의 재확인은 sha256 만 본다. 서명하는 바이트는
`signature.rs` 맨 위에 있고, `tests/update-signature.json`(공개된 시험 키)을 `tools/release.test.mjs` 와 함께 본다. 키를 넣고 바꾸는 절차는 [docs/releasing.md](../../docs/releasing.md) "업데이트 서명".

서명해도 남는 것: 서버가 새 판을 숨기는 것, 지금 판보다 높지만 최신은 아닌 서명된 판을 내주는 것, 서명 키나 릴리스 워크플로가 뚫리는 것.

## 글자

`l10n/<언어>.lproj/Localizable.strings` 는 macOS 앱 0.7.2 의 것 그대로(140키)이고, 새로 필요한 것만 `Extra.strings` 에 있다. `X.windows` 키가 있으면 Windows 에서
`X` 대신 쓴다. `tests/l10n.rs` 가 언어 사이의 빠진 키·인자 자리, 코드와 화면이 부르는 키, 안 쓰는 키를 잡는다.

## 시험

```bash
cargo test --locked -p omk-app-core
```

`tests/controller.rs` 는 가짜 화면·OS 로 조율 스레드를, `tests/shell_guard.rs` 는 껍데기의 명령 목록·창별 권한·CSP 를 본다.
