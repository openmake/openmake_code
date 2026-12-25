# omk-helper

OpenMake Companion 헬퍼 실행 파일 — Node 헬퍼(openmake_llm 의 `apps/desktop-native/helper/src/helper.mjs`)와 같은 stdio JSON-lines 계약. 띄우는 법·환경 변수·종료 순서·
시험은 아래 "띄우기·환경 변수·종료·시험". 같은 하네스(`tools/helper-harness/harness.cjs` — openmake_llm 의 `apps/desktop-native/helper/harness.cjs` 에서 옮김)를 두 헬퍼가 같은 단언으로 통과한다.

| 파일 | 내용 |
|---|---|
| `src/main.rs` | 인자 → `run` → 종료 코드, 패닉 훅 |
| `src/lib.rs` | `run`(→ `omk_bridge_host::serve::serve`, 신호·stdin 읽기 연결, `--resolve`), stderr 고정 문구 |
| `src/args.rs` · `src/commands.rs` · `src/events.rs` | 인자·명령 줄 해석(→ `Command`)·이벤트(`Event`) → JSON 줄(순수 함수) |
| `src/stdio.rs` | stdin 읽기 스레드·stdout 쓰기 스레드 |

호스트 로직(지원 폴더 잠금·호스트 값·주 actor·종료 순서)은 PR-3.2 에서 `crates/omk-bridge-host` 로 옮겼다 — 이 헬퍼와 앱 안 호스트(`crates/omk-ffi`)가
같은 코드를 쓴다. 이 크레이트는 stdio JSON-lines 어댑터다(하네스·Windows 사이드카용, 0.6.0 macOS 앱 번들에는 없다).

## 그대로 옮긴 Node 동작 (이상해 보여도 바꾸지 않았다)

1. 주소 찾기가 끝나기 전에 `connect` → `disconnect` 가 이어 오면 `disconnect` 가 먼저 처리돼(아직 루트 없음) 결국 연결된다. `connect` 만 주소 찾기를 기다린다.
2. `connected` 이벤트는 "connect 를 처리했다"는 뜻이다(실제 연결은 `status connected`). 순서는 `connected` → `연결 중…` → `연결됨`.
3. 루트를 해제하면 `disconnected` 뒤에 그 연결의 `status closed`(폴더 있음)가 늦게 온다. 재연결 대기 중(예: 인증 사유로 닫힘)이던 루트는 `closed` 가 없다.
   `connect` 직후에 해제하면 그 폴더의 `status connecting` 도 `disconnected` 뒤에 올 수 있다(계약에 없는 순서 — D-93).
4. `api_key_required`·`folder_open_failed` 는 폴더 필드가 없다.
5. 같은 루트 재연결은 `disconnected` 없이 연결만 바뀐다. 없는 루트의 `disconnect` 는 아무 이벤트도 내지 않는다. 루트가 없을 때 종료하면 해제 이벤트·`idle` 이 없다.
6. `browserControl` 은 브라우저가 꺼져 있어도 서버에 제어권 프레임을 보내고 메아리를 낸다.
7. 확인에는 시간 제한이 없다.
8. `disconnect` 의 `folder` 가 문자열이 아니면(수·`null`) 전체 해제다. `connect` 의 `folder: ""` 는 헬퍼의 현재 폴더로 풀린다(Node `realpathSync('')`).
9. `--server` 다음 인자는 무엇이든 주소다(`--server --resolve` 면 주소가 `--resolve` 이고 조회 전용도 켜진다).
10. realpath 오류 문구는 Node `fs.realpathSync` 와 같은 글자다(`ENOENT: no such file or directory, lstat '…'` 등).

## Node 헬퍼와 다른 점 (모두 더 엄격하거나 부모·서버에서 관찰할 수 없다)

1. 키 env 폴백(`OMK_COMPANION_API_KEY`) 없음 — 있으면 exit 2(일반 실행만).
2. JSON `null` 한 줄을 버린다(Node 는 `null.cmd` 로 죽는다, exit 1). serde_json 만 거부하는 줄(중첩 128 초과, 짝 없는 서로게이트 이스케이프)도 버린다.
3. 줄은 `\n`(앞의 `\r` 하나 포함)에서만 자른다 — Node readline 은 홀로 선 `\r`·U+2028·U+2029 에서도 잘라 그 글자가 든 명령을 깨뜨린다.
4. `--resolve` 실행은 stdin 명령을 읽지 않고, 신호 처리기를 달지 않는다(SIGTERM 이면 기본 동작대로 죽는다).
5. `--server` 에 값이 없으면 기본 주소(Node 는 깨진 결과).
6. `autoApprove.count` 는 낸 시점의 합이고, 해제 때 `autoApprove` 는 `disconnected` 뒤에 온다(Node 는 앞뒤로). 값은 같다.
7. base id 는 기동 때 한 번 읽는다(Node 는 연결마다).
8. 종료가 Chrome 정리를 기다린다(최악 약 8.6초). 종료 코드·이벤트는 같다. 띄우는 중인 Chrome·실행 중이던 exec 자식도 끈다(`stdio_browser_shutdown`)
   — Node 헬퍼는 `dispose` 를 부르지 않아 띄우는 중인 Chrome 을 남기고(리뷰 실측 3/3), exec 자식(`sleep`)을 고아로 남긴다. Node 쪽은 이 PR 에서 고치지 않는다.
9. 패닉은 exit 101 + 위치 한 줄(Node 는 스택 전문 + exit 1).
10. 잘못된 서버 주소로 접속하면 죽지 않고 `status server_error`.
11. 종료가 시작된 뒤(첫 계기 뒤 100ms 안)에 온 확인 요청은 부모에 묻지 않고 곧바로 거부한다(Node 는 묻고 그대로 끝나 서버가 시간 초과를 본다).
12. 코어 생성이 realpath 직후 실패하면(그 사이 폴더 삭제) `folder_open_failed` 로 알린다(Node 는 잡히지 않은 거부로 죽는 자리). 같은 루트 재연결이었으면
    옛 연결은 그대로 둔다(코어를 먼저 만들고 성공한 뒤에 바꾼다).
13. `endpoints` 는 호스트 이름 조회(`/bin/hostname`, 2초 제한)와 함께 끝난다 — 보통 수 ms 늦다.
14. 주소 찾기가 끝난 **뒤**의 명령은 받은 순서대로 처리한다 — Node 는 `connect` 마다 `await endpointsReady` 라 같은 읽기 조각의 뒷줄보다 늦게 돈다
    (한 번에 쓴 `auth`·`connect`·`disconnect` → Node 는 연결 유지, 여기는 해제 / `connect`·`auth` → Node 는 연결, 여기는 `api_key_required`). 둘 다 덜 붙는 쪽
    이고, 앱은 `auth` 를 먼저 보내고 명령마다 따로 쓴다(`stdio_roots` `after_discovery_commands_run_in_order`).
15. 지원 폴더 잠금(device-id 충돌 설계 §3.3) — 일반 실행은 `device-id` 를 읽기 전에 `<지원 폴더>/instance.lock` 을 잡고 런타임 정리(남은 Chrome·exec 자식·FS 작업)가 끝날 때까지 쥔다. 다른 헬퍼가
    쥐고 있으면 처음 한 번 `status connecting`(폴더 없음)을 내고 `OMK_HELPER_LOCK_WAIT_MS`(기본 15000) 동안 다시 시도한다. 끝내 못 잡으면
    `status instance_conflict`(`arg` = 주인의 실행 경로), 지원 폴더를 만들지 못하거나 잠금 파일을 열지 못하거나 잠금이 안 되면 곧바로 `status instance_lock_failed` 를 내고
    exit 3 — 어느 쪽도 `idle`·`endpoints`·연결·`device-id`·브라우저 프로필에 닿지 않는다. `--resolve` 는 잠금과 무관하다. Node 헬퍼에는 잠금이 없다
    (`stdio_instance_lock`).

## 띄우기·환경 변수·종료·시험

계약의 원본은 `helper.mjs` 머리 주석(이벤트 10종·명령 8종)이고, 이벤트 줄은 `JSON.stringify` 의 키 순서까지 같다. 판정 로직은 없다 — 코어·연결을 호스트 값으로 잇는다.
앱 0.4.0 부터 이 실행 파일을 쓴다(openmake_llm 의 `apps/desktop-native/build.sh`).

- **띄우기**: `omk-helper --server <주소>`(없으면 `http://localhost:52416`) — 첫 줄 `status idle`, 주소 찾기 뒤 `endpoints` 한 번. 키는 stdin 의
  `{"cmd":"auth","apiKey":…}` 로만 받는다. `omk-helper --server <주소> --resolve` 는 `{"bridgeUrl","webUrl","discovered"}` 한 줄만 내고 끝낸다(stdin 을 읽지 않는다).
- **런타임**: `runtime::host_runtime()` 하나. 주 actor 하나가 루트 표·확인 대기·종료 표식을 혼자 쥐고(자물쇠 없음), stdin 읽기·stdout 쓰기는 OS 스레드 하나씩이다
  (stdout 에 쓰는 곳은 그 스레드뿐). 끝낼 때 `shutdown_background()`.
- **환경 변수**(기동 때 한 번 읽는다 — 이름·기본값은 TS 와 같다):

  | 변수 | 뜻 |
  |---|---|
  | `HOME` | 지원 폴더 `<HOME>/Library/Application Support/OpenMakeCompanion`(device-id·샌드박스·브라우저 프로필 — Node 헬퍼와 같은 자리) |
  | `OMK_COMPANION_BROWSER` | 정확히 `1` 이면 전용 프로필 브라우저(`<지원 폴더>/browser-profile`) |
  | `OMK_COMPANION_API_KEY` | **쓰지 않는다** — 있으면 stderr 한 줄 + exit 2(지울 수 없어 자식에 넘어간다. 조회 전용 실행은 보지 않는다) |
  | `OMK_BRIDGE_SANDBOX` | `0` 이면 exec 샌드박스 끔(macOS) — `lsp_diagnostics`·`test_runner` 의 자식도 확인을 거친다 |
  | `OMK_BRIDGE_EXEC_CACHE` | exec 의 전용 캐시를 모으는 폴더(절대 경로, 기본 `~/.openmake/exec-cache`) |
  | `OMK_BRIDGE_AUTO_APPROVE` | `1` 이면 확인 없이 실행(개발·테스트 훅) |
  | `OMK_BRIDGE_FS_TIMEOUT_MS`·`OMK_BRIDGE_CODE_NAV_TIMEOUT_MS`·`OMK_BRIDGE_DIAG_TIMEOUT_MS` | 시간 제한(기본 15초) |
  | `OMK_BRIDGE_CHROME`·`OMK_BRIDGE_BROWSER_*`·`OMK_BRIDGE_UPLOAD_MAX_FILE_BYTES` | 브라우저 환경([omk-bridge-core](../omk-bridge-core/README.md) "로컬 브라우저") |

- **종료**: stdin 끝(부모가 죽었다)·`quit`·SIGTERM·SIGINT 가 같은 길 — ① 확인 대기 전부 거부 ② 100ms(거부 결과가 서버로 나갈 시간) ③ 전체 해제
  (`disconnected`·`autoApprove`·마지막 `status idle`) ④ 띄운 Chrome 정리(`dispose_browser` — 띄우는 중이면 그 시도를 끊는다) ⑤ stdout 비우기(500ms 까지)
  ⑥ 런타임 정리(`shutdown_timeout` 1초 — 남은 태스크를 버려 실행 중인 exec 자식·띄우는 중인 Chrome 이 `kill_on_drop` 으로 꺼진다, 블록된 FS 호출은
  상한에서 포기) → exit 0. 최악 약 8.6초. 두 번째 계기는 무시한다(앱은 `quit` 1초 뒤 SIGTERM 을 보낸다).
- **로그를 달지 않는다**: 로거를 설치하지 않아 `tungstenite`·`rustls` 의 `log` 기록(핸드셰이크의 Authorization, CDP 프레임의 입력값)이 찍힐 길이 없다.
  stderr 는 고정 문구 셋뿐이다(기동 실패, 키 env 거절, 패닉 위치 — 패닉은 exit 101). `RUST_LOG=trace` 에서도 stderr 가 비어 있음을 테스트가 본다.
- **시험**: `cargo test --locked -j 2 -p omk-helper` — 실제 프로세스·실 TCP 가짜 서버(`tests/stdio_*.rs`), ReDoS 뒤 같은 연결 유지와 RSS 800MB 감시
  (`stdio_redos.rs`), 자식이 도는 중의 종료(`stdio_browser_shutdown.rs` — 가짜 Chrome·exec 자식이라 CI 에서도 돈다), 실제 Chrome 종료 정리
  (`helper_chrome.rs` — **로컬 전용, 켰을 때만**, `OMK_TEST_REAL_CHROME=1` 없음·`CI=true`·Chrome 없음·GUI 로그인 세션 없음이면 `SKIP(local-browser)`,
  `RUST_LOG=trace` 로 띄워 stderr 빈 것도 본다,
  `OMK_TEST_REAL_CHROME=1 cargo test -j 2 --locked -p omk-helper --test helper_chrome -- --test-threads=1 --nocapture`). 같은 하네스를 두 헬퍼로:

  ```bash
  # Node 헬퍼: openmake_llm 에서 node apps/desktop-native/helper/harness.cjs(사전: build:packages + esbuild 번들)
  (cd tools/helper-harness && npm ci --ignore-scripts)
  cargo build -j 2 --locked -p omk-helper
  node tools/helper-harness/harness.cjs --helper target/debug/omk-helper   # omk-helper
  ```
