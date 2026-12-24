# openmake_code

OpenMake 로컬 실행 브리지의 Rust 코어다 — 보안 코어(`omk-bridge-core`)·연결부(`omk-bridge-conn`)·호스트(`omk-bridge-host`)·
Companion 헬퍼 실행 파일(`omk-helper`)·REST 클라이언트(`omk-api`)·macOS 앱 UniFFI 표면(`omk-ffi`)·터미널 CLI(`omk-cli`, 실행 파일
`openmake-code`)와 그 실험 명령이 쓰는 로컬 에이전트 루프(`omk-agent`)·MCP 클라이언트(`omk-mcp`)·상주 앱(`omk-app`, 화면 없는 부분은 `omk-app-core`)을 담은 Cargo workspace 다.
서버·웹·TS 구현(적합성 기준)은 [openmake_llm](https://github.com/openmake/openmake_llm) 에 있다.

- **분리**: 2026-12 에 openmake_llm 의 `apps/openmake-code` 에서 이 저장소로 떼어 냈다. 이력은 그대로다
  (커밋 글의 `#번호` 는 `openmake/openmake_llm#번호` 로 바꿨다).
- **공용 계약 사본**: `contracts/` 는 openmake_llm 의 적합성 fixture·OpenAPI·브라우저 흐름 사례 사본이다. 여기서 고치지 않는다 —
  매일 동기화 PR 로 받는다([contracts/README.md](contracts/README.md)).
- **검사**(CI `.github/workflows/ci.yml` 과 같은 순서, 툴체인은 `rust-toolchain.toml`):

  ```bash
  cargo fmt --check
  cargo clippy --all-targets --locked -- -D warnings
  cargo test --locked
  cargo test --locked --manifest-path vendor/regress/Cargo.toml --features utf16
  node --test tools/
  (cd tools/helper-harness && npm ci --ignore-scripts)
  cargo build --locked -p omk-helper
  node tools/helper-harness/harness.cjs --helper target/debug/omk-helper
  cargo build --locked -p omk-app --features smoke
  node tools/app-smoke/smoke.cjs target/debug/omk-app
  cargo deny check advisories licenses
  ```

- **상주 앱**: [crates/omk-app/README.md](crates/omk-app/README.md) — macOS·Windows 한 벌(Tauri 2). 옛 앱(openmake_llm 의 `apps/desktop-native`·`apps/desktop-windows`)과
  같은 기능·같은 저장 자리다.
- **설치**: 앱은 서버의 다운로드 화면에서 받는다. 터미널 CLI 는 [crates/omk-cli/README.md](crates/omk-cli/README.md) "설치".
- **자기개선(RSI)**: 터미널 CLI 의 `agent` 는 실패 신호를 서버에 올리고 서버가 만든 지침을 받을 수 있다. **기본은 모두 꺼짐이다.** 켜고 끄는 법, 서버로 가는 것과 가지 않는 것은
  [crates/omk-cli/README.md](crates/omk-cli/README.md) "증거 기록과 서버 지침(RSI)".

## 릴리스와 게시

릴리스(이 저장소)와 게시(서버)는 따로다. 사용자의 앱은 서버의 `GET /api/desktop/latest` 만 보므로 릴리스를 만들어도 업데이트는 나가지 않는다.

**판**은 루트 `Cargo.toml` 의 `[workspace.package] version` 한 곳에만 적는다. 앱·CLI·설치 파일이 그것을 읽고, 태그 `vX.Y.Z` 와 다르면 릴리스가 멈춘다.

### 릴리스 만들기

1. 판을 올리는 PR 을 병합한다(`Cargo.toml` 을 고치고 `cargo update --workspace --offline` 로 `Cargo.lock` 을 맞춘다).
2. 필요하면 시험 실행: `gh workflow run release.yml -R openmake/openmake_code --ref main` — 같은 파일을 만들어 실행 결과 `release-files` 로만 남긴다.
3. 병합 커밋에 태그를 단다: `git tag vX.Y.Z <커밋> && git push origin vX.Y.Z`. `release.yml` 이 파일을 만들고 GitHub 릴리스에 올린다.

| 파일 | 무엇 |
|---|---|
| `OpenMake-Code-<판>-arm64.dmg` | macOS 앱(Apple Silicon, macOS 14 이상). ad-hoc 서명 |
| `OpenMake-Companion-Setup-<판>.exe` | Windows 앱 설치 파일(x64). 서명 없음. 이름은 서버와 옛 앱이 받는 꼴이라 옛 이름 그대로다 |
| `openmake-code-<판>-macos-arm64`·`openmake-code-<판>-windows-x64.exe` | 터미널 CLI |
| `THIRD_PARTY_LICENSES-macos-arm64.txt`·`THIRD_PARTY_LICENSES-windows-x64.txt` | 그 OS 의 앱·CLI 에 링크되는 크레이트와 Rust 표준 라이브러리의 라이선스 글. 앱 안에도 `THIRD_PARTY_LICENSES.txt` 로 들어 있다 |
| `SIGNATURES.json` | 업데이트 서명 — v0.9.0 까지는 없다(아래 "업데이트 서명") |
| `SHA256SUMS`·`LICENSE`·`NOTICE`·`THIRD_PARTY_NOTICES.md` | 해시와 고지(`THIRD_PARTY_NOTICES.md` 는 MPL-2.0 크레이트의 소스 안내) |

라이선스 글은 릴리스마다 `tools/licenses.mjs` 가 만든다(커밋하지 않는다). 새 의존성의 패키지에 라이선스 파일이 없으면 CI 의 `node --test tools/` 가 멈춘다 — `tools/licenses/README.md` 대로 그 글을 넣는다.

### 서버에 게시하기

staging 에서 두 OS 의 업데이트를 확인한 뒤 운영에 같은 파일을 게시한다. 게시 스크립트는 openmake_llm 의 것을 그대로 쓴다. 파일 하나를 받아 게시 폴더에 복사하고
`latest.json` 의 제 블록(`macos`·`windows`)만 바꾼다. API 를 다시 띄울 필요는 없다.

```bash
# 1) 받아서 맞춰 본다. SIGNATURES.json 은 설치 파일과 같은 폴더에 둔다 — 게시 스크립트가 옆에서 찾는다
mkdir omk-release && cd omk-release
gh release download vX.Y.Z -R openmake/openmake_code
shasum -a 256 -c SHA256SUMS

# 2) 그 서버의 openmake_llm 체크아웃에서. 게시 폴더는 서버 .env 의 DESKTOP_UPDATE_DIR, 없으면 <체크아웃>/data/desktop-updates
export DESKTOP_UPDATE_DIR=<게시 폴더>
cp "$DESKTOP_UPDATE_DIR/latest.json" "$DESKTOP_UPDATE_DIR/latest.json.before-X.Y.Z"
bash scripts/publish-desktop.sh         <받은 폴더>/OpenMake-Code-X.Y.Z-arm64.dmg
bash scripts/publish-desktop-windows.sh <받은 폴더>/OpenMake-Companion-Setup-X.Y.Z.exe

# 3) 서버가 내주는 것을 본다 — macos·windows 블록의 version·sha256 이 SHA256SUMS 와 같고 size·signatures 가 있어야 한다
curl -fsS https://<서버>/api/desktop/latest
curl -fsS https://<서버>/api/desktop/download/OpenMake-Code-X.Y.Z-arm64.dmg | shasum -a 256
```

### 업데이트 서명

앱에 묻은 공개 키(`crates/omk-app-core/src/identity.rs` 의 `UPDATE_PUBLIC_KEYS`)로 업데이트의 Ed25519 서명을 본다. 서명이 없거나 틀리면 권하지도 받지도 않는다.
서명하는 바이트의 규칙은 `crates/omk-app-core/src/signature.rs` 맨 위에 있다(판·OS·파일 이름·sha256·크기).

- **v0.9.0 까지의 앱**은 공개 키가 없어 서명을 보지 않는다. 다음 판도 전처럼 받고, 그 판부터 서명을 본다.
- **서명**은 `release.yml` 이 secret `OMK_UPDATE_SIGNING_KEY`(개인 키, PKCS#8 PEM)로 만들어 `SIGNATURES.json` 에 싣는다. secret 이 없거나 공개 키의 짝이 아니면 릴리스가 멈춘다.
- **서버**는 openmake_llm v1.204.0 이상이어야 한다. 그보다 옛 서버는 `size`·`signatures` 를 내주지 않아, 거기에 붙은 앱은 업데이트만 받지 못한다(다른 기능은 그대로다).
- **게시할 때** `SIGNATURES.json` 이 옆에 없으면 게시 스크립트는 "서명 없음" 을 알리고 그대로 게시한다. 그러면 서명을 보는 앱은 그 업데이트를 받지 않는다.
- **개인 키**는 secret 말고도 배포하는 사람이 따로 보관한다(secret 은 다시 읽을 수 없다). 잃어버리면 이미 깔린 앱에 업데이트를 보낼 수 없다 — 손으로 다시 깔아야 한다.
- 포크해서 따로 배포하면 제 키를 발급해 `UPDATE_PUBLIC_KEYS` 를 바꾼다.

키 발급은 배포하는 사람이 제 PC 에서 한다. 저장소 밖의 파일에 개인 키를 쓰고 공개 키(16진 64자)를 찍는다. 따로 보관한 뒤 그 파일은 지운다.

```bash
node tools/release.mjs keygen ~/omk-update-key.pem
gh secret set OMK_UPDATE_SIGNING_KEY -R openmake/openmake_code < ~/omk-update-key.pem
```

secret 을 넣거나 바꾼 뒤에는 릴리스를 시험 실행해 `release-files` 에 `SIGNATURES.json` 이 있고, 그 단계의 로그에 찍힌 공개 키가 발급한 것과 같은지 본다.

**키 바꾸기**: 서명과 공개 키는 여러 개를 둘 수 있고 하나만 맞으면 된다.

1. 새 키를 발급하고 `UPDATE_PUBLIC_KEYS` 를 `&["<옛 키>", "<새 키>"]` 로 한다. secret 은 두 PEM 을 이은 것으로 바꾼다: `cat old.pem new.pem | gh secret set OMK_UPDATE_SIGNING_KEY -R openmake/openmake_code`.
2. 이 판이 퍼진 뒤 `UPDATE_PUBLIC_KEYS` 에서 옛 키를 뺀다. secret 의 옛 키는 옛 키만 아는 앱이 남아 있는 동안 둔다 — 빼면 그 앱은 업데이트를 받지 못한다.

옛 키가 샜으면 1·2 를 한 판에 한다(`&["<새 키>"]`, 서명은 둘 다). 그 판을 받기 전의 앱은 샌 키도 믿으므로 서둘러 내보낸다.

### 되돌리기

`latest.json` 의 그 블록을 이전 판으로 되돌린다. 이전 파일은 게시 폴더에 남아 있으므로, 밖으로 복사해 게시 스크립트를 한 번 더 돌리면 그 블록만 바뀐다
(게시 폴더 안의 파일을 바로 넘기면 자기 자신에 복사하려다 멈춘다). v0.9.0 다음 판부터는 그 릴리스의 `SIGNATURES.json` 도 함께 옆에 둔다 — 아래처럼 파일만 복사하면 서명 없이 게시된다.

```bash
cp "$DESKTOP_UPDATE_DIR/OpenMake-Code-0.7.2-arm64.dmg" /tmp/ && bash scripts/publish-desktop.sh /tmp/OpenMake-Code-0.7.2-arm64.dmg
cp "$DESKTOP_UPDATE_DIR/OpenMake-Companion-Setup-0.1.11.exe" /tmp/ && bash scripts/publish-desktop-windows.sh /tmp/OpenMake-Companion-Setup-0.1.11.exe
```

되돌리면 **아직 받지 않은 사람**에게만 듣는다. 앱은 높은 판으로만 올라가므로 이미 받은 사람은 손으로 되돌린다. 새 앱은 저장 형식을 바꾸지 않아 설정·폴더·기기 id 가 이어진다.

- macOS: 앱을 끝내고 이전 dmg 의 `OpenMake Code.app` 으로 응용 프로그램 폴더의 것을 덮어쓴다. 키체인 접근을 한 번 물을 수 있다.
- Windows: 설정의 설치된 앱에서 `OpenMake Code` 를 제거한 뒤 이전 설치 파일을 돌린다. 둘을 함께 두면 같은 기기 id 로 다툰다.

### 옛 앱에서 넘어오기

- macOS 0.7.x: 앱의 업데이트로 넘어온다(같은 번들 ID·같은 자리).
- Windows 0.1.x(Electron, `OpenMake Companion`): 앱의 업데이트가 새 설치 파일을 띄운다. 설치 프로그램이 옛 앱을 끝내고 지우되 자료(`%APPDATA%\openmake-companion-desktop`)는 남긴다
  (`crates/omk-app/windows/installer.nsh`). 새 앱이 그 폴더를 이어 써 서버 주소·폴더·기기 id 가 그대로다. API 키는 한 번 다시 넣는다.

## openmake-code (Rust)

로컬 브리지 코어를 Rust 로 옮기는 Cargo workspace 다. 지금 `omk-bridge-core` 에는 판정 순수 함수(차단 목록·exec 환경·플랫폼 분기·샌드박스 프로파일 텍스트·상수)와
파일 kind 처리(경로 스코프·`read` `write` `list` `listAll` `delete` `folders`·`task_end`·시간 제한·요청 만료/중복 판정),
`exec`(차단 → 사용자 확인 → OS 샌드박스의 3단 방어·일괄 승인·exec PATH 계산. macOS 는 `sandbox-exec`, Linux 는 `bwrap` 이 돌 때만)와 `worktree`(`add`·`diff`·`remove`),
읽기 전용 도구 `code_nav`(grep·files)·`lsp_diagnostics`(tsc·py_compile)·`test_runner`(탐지)가 있다.
기준은 TS 구현(openmake_llm 의 `packages/local-bridge-core`)의 현재 동작이며, 두 구현이 같은 적합성 fixture 를 통과해야 한다.
능력 목록은 `BRIDGE_KINDS` 12종이고, 호스트가 전용 프로필 브라우저를 얹고 Chrome 이 있으면(Windows 제외) 끝에 `browser`·`browser_upload` 가 붙는다(아래 "로컬 브라우저").
브라우저(`browser::`)는 기기 쪽 판정·파일 경계(사이트 정책·제어 흐름·요청 도우미·차단 표식·업로드 파일 검사·다운로드 저장, PR-1.6a)와
CDP·Chrome 기동·실행 조정·다운로드 추적·`LocalBrowser`·액션 14종(PR-1.6b)이다.
`exec`·`worktree`·`lsp_diagnostics`·`test_runner` 는 호스트가 `BridgeCore::with_exec_host(ExecHost { … })` 로 확인 창·환경 사본·홈·플랫폼·샌드박스 설정을 얹어야 돈다
(코어는 프로세스 환경을 읽지 않는다). 호스트가 없는 코어는 exec 를 "거부"(126)로, worktree·lsp_diagnostics·test_runner 를 거절로 끝낸다
(code_nav 는 호스트 없이 돈다). 가둔 exec 는 연결 폴더마다의 전용 캐시(`~/.openmake/exec-cache/<키>`, `exec_cache`)를 쓰고 사용자의 공용 캐시에는 쓰지 못한다.
가두지 못하면 확인 창에 그렇게 알린다(`ConfirmRequest::confined`). 파일 kind 는 폴더를 연 채로 그 폴더 기준으로 만들고 지운다(`held_dir`). 도구 자식(tsc·python3)은 exec 와 같은 샌드박스 안에서 돈다. 샌드박스가 꺼진 기기(Windows, `OMK_BRIDGE_SANDBOX=0`)에서는
가둘 것이 없으므로 띄우기 직전에 exec 와 같은 확인을 거치고(요청마다 한 번, 띄울 것이 없으면 묻지 않는다), exec PATH 를 계산할 때 연결 폴더에서 mise 를 띄우지 않는다.
확인 없이 도는 git(연결 탐지·worktree)은 그때 연결 폴더 밖의 절대경로로 띄우고, 설정으로 적은 훅을 끈다. 레포의 git 설정이 폴더 안의 파일을 `include` 하면
git-lfs 같은 필터와 줄 끝 변환도 끄고, 끌 수 없는 git(2.41 미만, 2.54)이면 worktree 를 만들지 않는다(`git_config_guard`).
외부 diff·textconv·지연 내려받기는 샌드박스와 상관없이 끈다.
읽기 전용 도구의 시간 제한은 호스트가 `with_tool_timeouts(ToolTimeouts { code_nav_ms, diag_ms })` 로 얹는다
(`timed_fs::ms_from_env` 로 `OMK_BRIDGE_CODE_NAV_TIMEOUT_MS`·`OMK_BRIDGE_DIAG_TIMEOUT_MS` 를 채운다, 기본 15초).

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

## omk-helper (PR-1.7)

`crates/omk-helper` — Node 헬퍼(openmake_llm 의 `apps/desktop-native/helper/src/helper.mjs`)와 **같은 stdio JSON-lines 계약**의 실행 파일이다. 계약의 원본은
`helper.mjs` 머리 주석(이벤트 10종·명령 8종)이고, 이벤트 줄은 `JSON.stringify` 의 키 순서까지 같다. 판정 로직은 없다 — 코어·연결을 호스트 값으로 잇는다.
Node 와 다른 점·그대로 옮긴 점은 `crates/omk-helper/README.md`. 앱 0.4.0 부터 이 실행 파일을 쓴다(openmake_llm 의 `apps/desktop-native/build.sh`).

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
  | `OMK_BRIDGE_CHROME`·`OMK_BRIDGE_BROWSER_*`·`OMK_BRIDGE_UPLOAD_MAX_FILE_BYTES` | 브라우저 환경(위 "로컬 브라우저") |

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

## 검사

```bash
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
CI=true cargo test --locked   # CI=true: 실제 Chrome 을 띄우는 시험을 건너뛴다
cargo deny check advisories licenses   # cargo-deny 필요(CI 는 버전 고정 설치)
```

툴체인은 `rust-toolchain.toml` 로 고정한다. CI 는 `.github/workflows/ci.yml`(macOS·Windows·Linux) 이다.
macOS 러너를 배정받지 못해 취소된 실행은 `.github/workflows/ci-rerun.yml` 이 3차 시도까지 자동으로 다시 건다(조건은 `tools/ci-rerun.mjs` 머리말).
그 밖의 실패·취소는 다시 걸지 않는다.

Linux 의 bubblewrap 가둠은 `crates/omk-bridge-core/tests/linux_sandbox.rs` 가 실제 커널에서 본다. bwrap 이 돌지 않는 PC 에서는 `SKIP(bwrap)` 을 찍고
지나가므로, 꼭 돌아야 하는 곳에서는 `OMK_TEST_BWRAP=on` 을 준다(돌지 않으면 실패). `off` 는 반대로 bwrap 없는 PC 의 동작을 본다.

## 적합성 fixture

- 위치: `contracts/conformance/*.json` — openmake_llm 의 `packages/local-bridge-core/conformance` 사본(형식·알려진 차이는 그 폴더의 `README.md`, 사본 규칙은 `contracts/README.md`)
- Rust 러너: `crates/omk-bridge-core/tests/conformance.rs`
- TS 러너: openmake_llm 의 `packages/local-bridge-core/src/__tests__/conformance.test.ts`(exec·worktree 계열은 `conformance-exec.test.ts`)
- 브라우저: fixture `browser-*.json`(형식·넣지 않는 차이는 `BROWSER.md`), 러너 `tests/conformance_browser.rs`(TS 는 `conformance-browser.test.ts`·`conformance-browser-run.test.ts`), 공용 흐름 사례 `tests/browser_flow_cases.rs`, JS 값 변환·Rust 전용 사례 `tests/browser_js_value.rs`.
- 시간·크기에 기대는 프로세스 동작은 `tests/exec_proc.rs`, 샌드박스가 실제로 막는 것은 `tests/exec_sandbox.rs`(macOS, 실제 `sandbox-exec`)가 본다.
- 읽기 전용 도구: 러너 `tests/conformance/code_nav.rs`·`diagnostics.rs`·`test_runner.rs`(TS 는 `conformance-tools.test.ts`), fixture 밖은
  `tests/tools_core.rs`, 끝나지 않는 판정의 CPU 묶기는 `tests/tools_redos.rs`(CPU 2개를 묶어 따로 둔다 — 메모리 폭주는 시험하지 않는다), 도구 자식 샌드박스는 `tests/tools_sandbox.rs`(macOS), 샌드박스가 꺼졌을 때의 확인은 `tests/tool_confirm.rs`, 그때의 git 은 `tests/git_config_guard.rs`.
