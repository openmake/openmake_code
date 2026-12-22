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
| `update`·`download`·`replace.sh` | 서버 `GET /api/desktop/latest` 를 읽는 자체 업데이트. Windows 는 설치 파일을 `/P /R /UPDATE` 로 띄운다(묻지 않고 덮고 앱을 다시 켠다) |
| `l10n` | 5개 언어(ko·en·ja·zh-Hans·de) |

## 확인 창의 판정

화면이 보낸 "허용"은 다음이 모두 맞을 때만 받는다. 하나라도 어긋나면 아무 일도 일어나지 않고 창은 그대로 있다.

- 번호가 **지금 맨 앞에 있는** 확인의 것이다.
- 화면이 그 확인을 가져간 지 0.5초가 지났다(창이 뜨는 순간 누르던 키·클릭이 허용이 되지 않게). 거부는 바로 받는다 — 줄에 서 있다가 앞 창에 이어서 뜬 창만 거부·닫기도 똑같이 기다린다(앞 창에 답한 손이 다음 물음까지 거부하지 않게).
- 그 확인이 **내놓은** 단추다 — 샌드박스가 꺼져 있으면(Windows 는 언제나) "이 작업 동안 모두 실행"은 없다.

서버·에이전트에서 온 글은 `omk_bridge_host::visible` 로 제어 문자·방향 바꿈 문자를 보이는 꼴로 바꾼다(`omk-cli` 와 한 벌).

## 저장 자리

| | macOS | Windows |
|---|---|---|
| 지원 폴더·기기 id | `~/Library/Application Support/OpenMakeCompanion` | `%APPDATA%\openmake-companion-desktop` |
| 설정 | UserDefaults `cc.openmake.code` | 같은 폴더의 `settings.json` |
| API 키 | 키체인 | 자격 증명 관리자 |

형식은 옛 앱과 같다 — 되돌려 깔아도 읽힌다. `OMK_COMPANION_ISOLATED_HOME=<폴더>` 를 주면 지원 폴더가 그 아래로, 설정 도메인과 보관함 항목이
`….isolated` 로 바뀐다(시험·손 확인용).

## 글자

`l10n/<언어>.lproj/Localizable.strings` 는 macOS 앱 0.7.2 의 것 그대로(140키)이고, 새로 필요한 것만 `Extra.strings` 에 있다. `X.windows` 키가 있으면 Windows 에서
`X` 대신 쓴다. `tests/l10n.rs` 가 언어 사이의 빠진 키·인자 자리, 코드와 화면이 부르는 키, 안 쓰는 키를 잡는다.

## 시험

```bash
cargo test --locked -p omk-app-core
```

`tests/controller.rs` 는 가짜 화면·OS 로 조율 스레드를, `tests/shell_guard.rs` 는 껍데기의 명령 목록·창별 권한·CSP 를 본다.
