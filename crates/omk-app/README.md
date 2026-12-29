# omk-app — 상주 앱 (Tauri 2)

메뉴바(macOS)·트레이(Windows)에 상주하며 이 컴퓨터의 폴더를 OpenMake 서버에 연결하는 앱이다. macOS SwiftUI 앱(0.7.2)과 Windows Electron 앱(0.1.11)을 한 벌로 잇는다.
기능 범위는 0.7.2 와 같고, 여기에 이 PC 에서 도는 대화(미리 보기)를 더한다 — 고른 모델 서버에 바로 붙으며 OpenMake 서버가 없어도 된다.

이 크레이트는 트레이·창·알림·OS 열기만 하는 껍데기이고, 판단은 모두 [`omk-app-core`](../omk-app-core/README.md) 에 있다. 브리지 호스트(`omk-bridge-host`)는 같은 프로세스에서 돈다.

## 웹뷰 경계

- 화면은 `ui/` 의 파일 그대로다(프레임워크·npm 의존성 없음). 대화 창은 `chat.html`·`chat.css` 와 여섯 스크립트(`chat`·`card`·`flow`·`changes`·`tabs`·`ask`)이고, 나머지 네 창은 `windows.css` 를 함께 쓴다. 원격 콘텐츠를 띄우지 않고, 링크는 기본 브라우저가 연다. 다른 주소로의 이동과 새 창은 막는다. Windows 는 웹뷰의 이름 찾기도 끈다(WebView2 는 이동을 취소해도 요청 하나를 먼저 보낸다).
- 화면이 부를 수 있는 Rust 명령은 아래 34개뿐이고, 창마다 제 것만 연다(`capabilities/`). 임의 경로를 읽거나 명령을 실행하는 것은 없다.

  | 창 | 명령 |
  |---|---|
  | 모두 | `strings` |
  | 설정 | `settings_get`·`settings_save`·`settings_check_server`·`settings_open_api_access` |
  | 확인 | `dialog_current`·`dialog_answer` |
  | 작업 | `tasks_view`·`tasks_refresh`·`tasks_select`·`tasks_open_web`·`tasks_open_settings` |
  | 대화 | `chat_view`·`chat_more`·`chat_send`·`chat_changed`·`chat_diff`·`chat_tool`·`chat_tools`·`files_find`·`chat_undo`·`chat_sessions`·`chat_sessions_find`·`chat_sessions_more`·`chat_sessions_open`·`chat_sessions_delete`·`chat_sessions_delete_all`·`chat_session_look`·`chat_stop`·`chat_new`·`chat_pick_folder`·`chat_open_connect`·`chat_guide`·`chat_update`·`chat_show_dialog` |
  | 모델 연결 | `connect_view`·`connect_find`·`connect_test`·`connect_save`·`connect_use`·`connect_forget`·`connect_guide` |

- 파일 변경과 명령의 허락은 확인 창에서만 답한다. 대화 창은 그 창을 앞으로 부르기만 한다. 되돌리기와 다시 하기도 바뀔 파일을 확인 창에서 보이고 허락을 받는다.

- 화면에 가는 답은 주 스레드에서만 보낸다. `#[tauri::command] async fn` 과 Tauri 이벤트(`listen`)는 작업 스레드에서 답하고 거기서 웹뷰를 놓아, 창이 닫히는 순간과 겹치면 macOS 에서 앱이 죽는다(`src/commands.rs` 의 `handler`).
- 받은 글은 글자로만 넣는다(`textContent`). CSP 는 `default-src 'none'` 에서 시작하고, `sandbox` 로 팝업·내려받기도 막는다.
- 저장된 API 키는 화면으로 가지 않는다 — 있는지만 알린다.
- 창은 부를 때 만들고 닫으면 없앤다. 쉬는 동안 웹뷰 프로세스가 없다. 대화 창만 닫으면 숨긴다 — 도는 대화는 이어지고 적던 글도 남는다.

## 빌드

첫 줄은 실행 파일만, 둘째 줄은 묶음(`.app`·`.dmg` / NSIS)을 만든다.

```bash
cargo build -p omk-app
cd crates/omk-app && npm ci && npx tauri build
```

배포용 묶음은 외부 크레이트의 라이선스 글도 담는다: 루트에서 `node tools/licenses.mjs make` 를 돌린 뒤 `npx tauri build --config tauri.release.conf.json`. 평소의 빌드가
그 파일을 찾지 않도록 설정을 따로 두었다. 둘 다 `rust-toolchain.toml` 의 Rust 로 돌려야 한다. Homebrew 의 Rust 는 그 파일을 보지 않는다 — PATH 앞에 있으면
`export PATH="$(dirname "$(rustup which rustc)"):$PATH"` 를 먼저 친다.

dmg 를 만들 때 Tauri 는 Finder 로 창을 꾸민다. 자동화 권한이 없으면 거기서 멈추므로 `CI=true` 를 주어 건너뛴다(릴리스도 그렇게 만든다).

macOS 알림은 `.app` 묶음에서만 뜬다. 서명은 ad-hoc 이다. 판은 루트 `Cargo.toml` 에서 온다.

배포 파일은 `release.yml` 이 만든다 — [docs/releasing.md](../../docs/releasing.md). Windows 설치 프로그램은 옛 Electron 앱을 끝내고 지운다(`windows/installer.nsh`). 설정과 기기 id 가 있는
`%APPDATA%\openmake-companion-desktop` 은 새 앱이 이어 쓰므로 남긴다.

## 시험

판단은 `cargo test -p omk-app-core` 가 본다. 이 크레이트에는 시험이 없다 — Windows 시험 실행 파일은 공용 컨트롤 매니페스트가 없어 Tauri 를 링크하면 뜨지 않는다.
화면은 연기 시험이 두 OS 의 CI 에서 돈다: 가짜 서버에 진짜 앱을 붙여 연결·확인 창·일괄 승인·작업·설정·브라우저·업데이트·종료를 한 바퀴 돈다.

```bash
(cd tools/helper-harness && npm ci --ignore-scripts)
cargo build -p omk-app --features smoke
node tools/app-smoke/smoke.cjs target/debug/omk-app
node tools/app-smoke/chat.cjs target/debug/omk-app
```

`chat.cjs` 는 OpenMake 서버 없이 이 PC 의 대화를 돈다: 가짜 모델 서버로 처음 화면(모델 → 폴더) → 시키기 → 허락 → 답, 바뀐 파일 보기 → 되돌리기 → 다시 하기, 창을 닫은 채 멈추기와 끝나기, 앞 세션을 열지 않고 읽다가 이어 보내기, 다른 곳과 나눈 대화는 보내기 전에 묻기, 도는 중의 종료. 폴더 고르기 창과 알림은 OS 의 것이라 눈으로 본다.

`smoke.cjs` 끝에 `--shots <폴더>` 를 붙이면 화면을 그 폴더에 찍어 둔다.

깔린 앱이 스스로 바뀌는 길은 `tools/app-smoke/update.cjs` 가 Windows CI 에서 진짜 설치 프로그램으로 돈다: 판을 0.0.1 로 낮추고 임시 공개 키를 넣은
옛 판을 깔아, 이번 판을 받게 한다. 파일이 서명과 다르면 버리는 것과, 바뀐 앱이 다시 켜져 같은 서버를 쓰는 것까지 본다. 릴리스 키는 쓰지 않는다.
macOS 에서는 임시 폴더에서 손으로 돌릴 수 있다(쓰는 법은 그 파일의 머리말). `--releases` 를 붙이면 서버 없이 쓰는 앱이 가짜 공개 릴리스에서 받는 길을 돈다.

`smoke` 기능은 표준 입력으로 메뉴를 고르고 화면을 읽는 길을 연다(격리 실행에서만 듣는다). **배포 빌드에는 넣지 않는다** — 켠 빌드는 표식을 찍고, 릴리스가 그 표식을 찾으면 멈춘다(`tools/release.mjs`).
