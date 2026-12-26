# omk-bridge-core

로컬 브리지의 보안 코어다. 지금 이 크레이트에는 판정 순수 함수(차단 목록·exec 환경·플랫폼 분기·샌드박스 프로파일 텍스트·상수)와
파일 kind 처리(경로 스코프·`read` `write` `list` `listAll` `delete` `folders`·`task_end`·시간 제한·요청 만료/중복 판정),
`exec`(차단 → 사용자 확인 → OS 샌드박스의 3단 방어·일괄 승인·exec PATH 계산. macOS 는 `sandbox-exec`, Linux 는 `bwrap` 이 돌 때만)와 `worktree`(`add`·`diff`·`remove`),
읽기 전용 도구 `code_nav`(grep·files)·`lsp_diagnostics`(tsc·py_compile)·`test_runner`(탐지)가 있다.
기준은 TS 구현(openmake_llm 의 `packages/local-bridge-core`)의 현재 동작이며, 두 구현이 같은 적합성 fixture 를 통과해야 한다.
능력 목록은 `BRIDGE_KINDS` 12종이고, 호스트가 전용 프로필 브라우저를 얹고 Chrome 이 있으면(Windows 제외) 끝에 `browser`·`browser_upload` 가 붙는다(아래 "로컬 브라우저").
브라우저(`browser::`)는 기기 쪽 판정·파일 경계(사이트 정책·제어 흐름·요청 도우미·차단 표식·업로드 파일 검사·다운로드 저장, PR-1.6a)와
CDP·Chrome 기동·실행 조정·다운로드 추적·`LocalBrowser`·액션 14종(PR-1.6b)이다.
`exec`·`worktree`·`lsp_diagnostics`·`test_runner` 는 호스트가 `BridgeCore::with_exec_host(ExecHost { … })` 로 확인 창·환경 사본·홈·플랫폼·샌드박스 설정을 얹어야 돈다
(코어는 프로세스 환경을 읽지 않는다). 호스트가 없는 코어는 exec 를 "거부"(126)로, worktree·lsp_diagnostics·test_runner 를 거절로 끝낸다
(code_nav 는 호스트 없이 돈다). 계속 도는 명령(개발 서버)은 `BridgeCore::start_long` 으로 띄운다 — `exec` 와 같은 문을 지나되 매번 묻고(자동 승인은 듣는다), 기다리지 않고 손잡이(`proc::LongChild`)를 돌려준다. 손잡이를 버리면 그룹째 끝난다. 브리지 메시지에는 없는 길이다. 가둔 exec 는 연결 폴더마다의 전용 캐시(`~/.openmake/exec-cache/<키>`, `exec_cache`)를 쓰고 사용자의 공용 캐시에는 쓰지 못한다.
가두지 못하면 확인 창에 그렇게 알린다(`ConfirmRequest::confined`). 파일 kind 는 폴더를 연 채로 그 폴더 기준으로 만들고 지운다(`held_dir`). 도구 자식(tsc·python3)은 exec 와 같은 샌드박스 안에서 돈다. 샌드박스가 꺼진 기기(Windows, `OMK_BRIDGE_SANDBOX=0`)에서는
가둘 것이 없으므로 띄우기 직전에 exec 와 같은 확인을 거치고(요청마다 한 번, 띄울 것이 없으면 묻지 않는다), exec PATH 를 계산할 때 연결 폴더에서 mise 를 띄우지 않는다.
확인 없이 도는 git(연결 탐지·worktree)은 그때 연결 폴더 밖의 절대경로로 띄우고, 설정으로 적은 훅을 끈다. 레포의 git 설정이 폴더 안의 파일을 `include` 하면
git-lfs 같은 필터와 줄 끝 변환도 끄고, 끌 수 없는 git(2.41 미만, 2.54)이면 worktree 를 만들지 않는다(`git_config_guard`).
외부 diff·textconv·지연 내려받기는 샌드박스와 상관없이 끈다.
읽기 전용 도구의 시간 제한은 호스트가 `with_tool_timeouts(ToolTimeouts { code_nav_ms, diag_ms })` 로 얹는다
(`timed_fs::ms_from_env` 로 `OMK_BRIDGE_CODE_NAV_TIMEOUT_MS`·`OMK_BRIDGE_DIAG_TIMEOUT_MS` 를 채운다, 기본 15초).
진단 도구가 검사를 마치지 못했으면(띄우지 못함·시간 초과·신호·깨진 설치, tsconfig 가 잘못돼 타입을 보지 않음) 그 도구를 `serverKind` 에서 뺀다 —
"오류 0건" 과 "검사하지 못함"(`none`)은 다르다. 일부만 확인했으면(tsconfig 둘 가운데 하나, `.py` 만, tsconfig 에 들지 않은 파일) 그 자리와 까닭을
`ToolOutput::Diagnostics` 의 `unchecked` 에 담는다. 서버로는 진단 목록이 빌 때만 도구마다 경고(`severity: "warning"`) 한 줄로 보낸다(빈 목록은 "문제가
없었다" 이다). 하나만 예외다: tsc 가 종료 코드 2 로 끝났는데 읽을 수 있는 줄이 없으면 계약대로 빈 목록을 보내고 `unchecked` 에만 남긴다.
진단을 내던 도구가 끊겼으면 `truncated` 를 켠다. 진단의 글에서 파일이나 폴더가 오는 자리(`file '…'`, `import("…")`)의 절대경로는 연결 폴더 기준으로
바꾼다. 소스에 적힌 글일 수 있는 것(`"/home"`, 모듈·속성 이름)과 맨 위 폴더 하나(`/app`)만 같은 것은 그대로 둔다.

tsc 는 tsconfig 가 넣은 파일만 본다. 물은 파일이 들었는지 설정만으로 확실하지 않으면 `--listFiles` 를 붙여 본 파일의 목록을 받아 확인한다(`tsc_files.rs`).
Windows 의 tsc 는 `node_modules/typescript/bin/tsc` 를 PATH 의 `node.exe` 로 띄운다(npm 이 두는 `.bin/tsc` 는 sh 스크립트다).

## 런타임과 종료

`BridgeCore::handle_exec`·`prepare` 는 시간 + I/O 가 켜진 tokio 런타임(`enable_all()`) 안에서 불러야 한다 — exec·git·PATH 탐지가
자식 프로세스를 띄운다(크레이트는 tokio 의 `rt`·`time`·`sync`·`process`·`io-util` 기능만 쓴다). 자식 프로세스는 비동기로 기다려 blocking 스레드를 쓰지 않는다.
파일 작업은 `spawn_blocking` 으로 돌고 시간 제한(`OMK_BRIDGE_FS_TIMEOUT_MS`, 기본 15초)과 코어마다 동시 작업 4개 상한을 받는다.
블록된 FS 호출은 취소할 수 없어 스레드가 남는다. tokio 런타임은 drop 때 `spawn_blocking` 작업이 끝나기를 기다리므로,
호스트는 런타임을 `shutdown_background()` 또는 `shutdown_timeout()` 으로 끝낸다 — 그냥 drop 하면 영영 블록된 호출이 있을 때 종료가 멈춘다.

**남는 위험(ReDoS) — 예산 동안 코어 하나·최대 약 43MB × 2칸**: grep 정규식은 모델이 준 값이다. 엔진은 저장소 안 regress 사본
(`vendor/regress`, 출처·패치는 `vendor/regress/OMK-PATCHES.md`)으로, 판정 결함 두 개(루프 재진입·그룹 끝의 역추적 복원 누락 — 매치 누락과
빈 반복을 끝없이 쌓는 메모리 폭주의 원인)를 고치고 실행 한도 두 개를 넣었다: 역추적 스택 상한(`CODE_NAV_REGEX_MAX_BACKTRACK` = 1,048,575 항목,
판정 하나 최대 약 43MB)과 시간 예산 중단(엔진 검사점 256번마다, 1,024 단위보다 긴 줄은 줄 길이에 맞춰 더 자주 예산을 묻는다 — 물음 사이의 일이 줄 길이와 무관하게 묶인다). 예산에 멈추면 그 줄에서 `truncated: true` + 그때까지의 매치,
스택 상한을 넘으면 요청 오류(`정규식 판정이 너무 깊어 중단했습니다 (역추적 한도 초과) — …`)다. 판정 스레드는 예산 시각에서 0.1~0.2초 안(512KiB 한 줄·500자 패턴에서 물음 간격 실측 0.05~0.23초 — 가장 느린 꼴은 `i` 의 `(?=\w*)` 반복)에 code_nav 전용
관문(2칸)을 돌려주므로 묶인 스레드가 남지 않는다 — 관문 시간 제한이 먼저 답한 경우에도 같다. 남는 것: 느린 판정 하나가 예산(기본 15초)
동안 코어 하나·최대 약 43MB 를 쓴다(폴더마다 2칸). 대소문자 무시 접기의 엔진 차이(ſ·ı·K 등)는 공용 fixture README "fixture 에 넣지 않는 차이".

## 로컬 브라우저 (PR-1.6b)

- **얹기**: `BridgeCore::with_browser_profile(프로필 폴더, BrowserEnv::from_env(lookup, platform, home))` — Chrome 을 찾았을 때만 브라우저를 쥔다
  (TS 생성자와 같은 조건). Windows 에서는 쥐지 않는다 — 아래 "디버깅 연결". 프로필마다 `LocalBrowser` 하나(프로세스 전역 표)라 여러 연결 폴더의 코어가 같은 브라우저를 쓴다. 코어는 환경을 읽지 않는다 —
  호스트가 `OMK_BRIDGE_CHROME`·`OMK_BRIDGE_BROWSER_HEADLESS`·`OMK_BRIDGE_BROWSER_TIMEOUT_MS`·`OMK_BRIDGE_BROWSER_EXTRACT_READY_MS`·
  `OMK_BRIDGE_BROWSER_DOWNLOAD_WAIT_MS`·`OMK_BRIDGE_UPLOAD_MAX_FILE_BYTES` 와 플랫폼·홈을 넘긴다.
- **호스트가 잇는 것**(PR-1.7, `omk-helper`): 제어권 넘기기·돌려주기 = 모든 루트에 `set_browser_user_control(on)` + 연결의 `notify_browser_control(on)`,
  중지 = `stop_browser()`. 연결은 `bridge_ready` 마다 지금 제어권을 다시 알린다(브라우저 있는 코어만). 헬퍼는 끝날 때 루트를 모두 해제한 **뒤**
  `BridgeCore::dispose_browser()` 를 부른다 — 인스턴스 표가 `static` 이라 프로세스 종료 때 `Drop` 이 돌지 않는다. SIGKILL·패닉으로 죽으면
  디버깅 파이프가 닫혀 Chrome 이 스스로 끝난다(TS 와 같다). 정리는 먼저 "정리됨" 표식을 세운다 — 띄우는 중인 연결 시도는 끊겨(띄우던 자식은
  `kill_on_drop`) 1초 상한까지 그 끝을 기다리고, 이후 그 인스턴스로 온 요청은 Chrome 을 띄우지 않고 `BROWSER_DISPOSED_ERROR` 다(TS 코어도 같다).
- **디버깅 연결**: `--remote-debugging-pipe` — 이 프로세스만 쥔 파이프(Chrome 의 fd 3·4)로 NUL 로 끊은 JSON 을 주고받는다. 포트를 열지 않는다: 루프백
  포트에는 인증이 없어, 허용한 셸 명령이 붙어 로그인 쿠키를 읽을 수 있었다(2026-12-24 보안 점검 F-1). `unsafe` 없이 fd 를 넘기려고 `/bin/sh` 가 표준
  입출력을 3·4 로 옮긴 뒤 `exec` 로 Chrome 이 된다. Windows 에는 그런 길이 없어 포트를 여는 대신 브라우저 능력을 알리지 않는다.
- **런타임**: tokio 하나. CDP 는 최소 클라이언트(읽기·쓰기 태스크, 보내기는 파이프 쓰기를 기다리지 않는다)다. 확인창·다운로드 이벤트는 연결마다 태스크 하나가 실행 줄기와 따로 처리한다. 공유 상태는 `std::sync::Mutex` 를 짧게만 쥔다.
- **종료**: `Browser.close`(1초까지) → 종료 5초 대기 → 남아 있으면 SIGKILL(workspace 가 `unsafe` 를 금지해 SIGTERM 을 보낼 안전한 API 가 없다).
  연결만 끊기고 Chrome 이 남았으면 같은 순서로 끄고 새로 띄운다.
- **업로드 확인**: 파일 검사를 통과하면 exec 와 같은 확인 창에 사이트와 실제 경로를 보이고 묻는다(일괄 승인은 쓰지 않는다). 창의 제목은 `ConfirmRequest.kind` 로 정한다.
  Chrome 에 넘기는 것은 확인한 파일의 사본이다(`<프로필>-uploads`, 폴더 0700·파일 0600, 12-24 F-5) — 그 작업의 탭이 닫히거나 정리·새 기동 때 지운다.
- **저장**: 스크린샷·다운로드·업로드 파일 검사는 write 와 같은 가드(`safe_from` + `assert_git_path_allowed`)로 코어의 FS 관문 안에서 돈다 — 막힌 볼륨에서는
  `… 시간 초과` 로 끝난다(TS 는 시간 제한 없음).
- **시험**: 가짜 CDP(멈춘 시계 + duplex) — `tests/browser_cdp.rs`·`browser_scheduler.rs`·`browser_downloads*.rs`·`browser_local.rs`·`browser_core.rs`·
  `browser_timeouts.rs`, fixture `browser-run.json`. 실제 Chrome 은 `tests/browser_chrome.rs` — **로컬 전용, 켰을 때만**
  (`OMK_TEST_REAL_CHROME=1` 없음·`CI=true`·Chrome 없음이면 `SKIP(local-browser)` — 새 프로필의 Chrome 은 macOS 키체인 확인 창을 띄울 수 있다),
  다른 무거운 실행과 겹치지 않게
  `OMK_TEST_REAL_CHROME=1 cargo test -j 2 --locked -p omk-bridge-core --test browser_chrome -- --test-threads=1 --nocapture`.

## 적합성 fixture

- 위치: `contracts/conformance/*.json` — openmake_llm 의 `packages/local-bridge-core/conformance` 사본(형식·알려진 차이는 그 폴더의 `README.md`, 사본 규칙은 `contracts/README.md`)
- Rust 러너: `crates/omk-bridge-core/tests/conformance.rs`
- TS 러너: openmake_llm 의 `packages/local-bridge-core/src/__tests__/conformance.test.ts`(exec·worktree 계열은 `conformance-exec.test.ts`)
- 브라우저: fixture `browser-*.json`(형식·넣지 않는 차이는 `BROWSER.md`), 러너 `tests/conformance_browser.rs`(TS 는 `conformance-browser.test.ts`·`conformance-browser-run.test.ts`), 공용 흐름 사례 `tests/browser_flow_cases.rs`, JS 값 변환·Rust 전용 사례 `tests/browser_js_value.rs`.
- 시간·크기에 기대는 프로세스 동작은 `tests/exec_proc.rs`, 샌드박스가 실제로 막는 것은 `tests/exec_sandbox.rs`(macOS, 실제 `sandbox-exec`)가 본다.
- 읽기 전용 도구: 러너 `tests/conformance/code_nav.rs`·`diagnostics.rs`·`test_runner.rs`(TS 는 `conformance-tools.test.ts`), fixture 밖은
  `tests/tools_core.rs`, 끝나지 않는 판정의 CPU 묶기는 `tests/tools_redos.rs`(CPU 2개를 묶어 따로 둔다 — 메모리 폭주는 시험하지 않는다), 도구 자식 샌드박스는 `tests/tools_sandbox.rs`(macOS), 샌드박스가 꺼졌을 때의 확인은 `tests/tool_confirm.rs`, 그때의 git 은 `tests/git_config_guard.rs`.
