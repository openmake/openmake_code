//! 브리지 코어 공통 상수 — TS `constants.ts` 중 판정 함수가 쓰는 값. fixture `constants.json` 과 같아야 한다.

/// exec 1회 시간 제한(ms).
pub const EXEC_TIMEOUT_MS: u64 = 120_000;
/// exec 출력 버퍼 상한(bytes).
pub const MAX_BUFFER: u64 = 1024 * 1024;

/// exec 를 코어가 끊은 사유 — 결과 stderr 끝에 붙일 문구의 종류(설계 2026-11-16 D1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecStop {
    /// 시간 제한을 넘어 직접 자식을 끊었다.
    TimedOut,
    /// 출력이 [`MAX_BUFFER`] 를 넘어 끊었다.
    Overflow,
}

/// 중단 사유 문구 — TS `execStopNotice` 와 같은 글자(fixture `constants.json` `execStopNotice`). 초는 쓰인 시간 제한을
/// 1000 으로 나눠 올림한 값(최소 1), 상한은 [`MAX_BUFFER`] 의 MB.
pub fn exec_stop_notice(kind: ExecStop, timeout_ms: u64) -> String {
    match kind {
        ExecStop::TimedOut => format!(
            "[명령이 시간 제한({}초)을 넘어 중단됐습니다 — 끝나지 않거나 오래 걸리는 명령은 범위를 줄이거나 나눠서 실행하세요]",
            timeout_ms.div_ceil(1000).max(1)
        ),
        ExecStop::Overflow => format!(
            "[출력이 상한({}MB)을 넘어 중단됐습니다 — head·grep 등으로 출력을 줄여 다시 실행하세요]",
            MAX_BUFFER / (1024 * 1024)
        ),
    }
}

pub const SANDBOX_BIN: &str = "/usr/bin/sandbox-exec";

/// 허용한 명령이 쓰는 도구 캐시(홈 기준) — 연결 폴더마다 따로다: `<이 폴더>/<키>`(`exec_cache`).
///
/// 홈의 캐시(`~/.npm`·`~/.cache`·`~/Library/Caches`·`~/.cargo/registry`…)에는 쓰기를 하나도 열지 않는다. 그 폴더들은 사용자가 샌드박스
/// **밖에서** 쓰는 도구도 읽는다: 받아 둔 소스·컴파일 결과·실행 파일이 섞여 있어, 허용한 명령 하나가 바꿔 두면 사용자의 다음 빌드가 샌드박스
/// 밖에서 그것을 실행했다. 실행되는 자리를 골라 막는 목록은 도구마다 자리가 달라 늘 모자랐다(TS 같음).
pub const EXEC_CACHE_SUBPATH: &str = ".openmake/exec-cache";
/// 전용 캐시 폴더 이름의 길이(16진수 글자 수).
pub const EXEC_CACHE_KEY_LENGTH: usize = 16;
/// 캐시 자리를 옮기는 환경변수(기기 주인만 정한다).
pub const EXEC_CACHE_DIR_ENV: &str = "OMK_BRIDGE_EXEC_CACHE";
/// 임시 폴더 — 전용 캐시 안. 끝의 `/` 는 macOS 의 TMPDIR 관행이다(이름을 바로 붙이는 스크립트가 있다).
pub const EXEC_CACHE_TMP: &str = "tmp";
/// Linux 샌드박스가 `/tmp` 로 보이는 폴더 — 전용 캐시 폴더 이름 뒤에 붙인다(그 옆에 둔다).
pub const EXEC_CACHE_SHARED_TMP_SUFFIX: &str = "-tmp";
/// 도구를 전용 캐시로 보내는 환경변수 — `{cache}` 자리에 그 폴더가 들어간다. 여기 없는 도구는 홈 캐시에 쓰지 못해 캐시 없이 돌거나
/// 실패한다(열리지 않는다). Playwright·Puppeteer·Cypress 의 브라우저 폴더는 옮기지 않는다 — 이미 받아 둔 것을 못 찾게 된다.
pub const EXEC_CACHE_ENV: &[(&str, &str)] = &[
    ("TMPDIR", "{cache}/tmp/"),
    ("XDG_CACHE_HOME", "{cache}/xdg"),
    ("JAVA_TOOL_OPTIONS", "-Djava.io.tmpdir={cache}/tmp"),
    ("CLANG_MODULE_CACHE_PATH", "{cache}/clang"),
    ("npm_config_cache", "{cache}/npm"),
    ("npm_package_config_node_gyp_devdir", "{cache}/node-gyp"),
    ("COREPACK_HOME", "{cache}/corepack"),
    ("PNPM_HOME", "{cache}/pnpm"),
    ("YARN_GLOBAL_FOLDER", "{cache}/yarn"),
    ("BUN_INSTALL_CACHE_DIR", "{cache}/bun"),
    ("DENO_DIR", "{cache}/deno"),
    ("electron_config_cache", "{cache}/electron"),
    ("PIP_CACHE_DIR", "{cache}/pip"),
    ("UV_CACHE_DIR", "{cache}/uv"),
    ("CARGO_HOME", "{cache}/cargo"),
    ("GOMODCACHE", "{cache}/go-mod"),
    ("GOCACHE", "{cache}/go-build"),
    ("GRADLE_USER_HOME", "{cache}/gradle"),
    ("MAVEN_OPTS", "-Dmaven.repo.local={cache}/m2"),
    ("COMPOSER_CACHE_DIR", "{cache}/composer"),
];
/// 폴더째 옮겨 간 도구가 계속 읽어야 하는 사용자 설정 — (전용 캐시의 하위 폴더, 홈의 폴더, 이름들). 심링크만 둔다(원본은 읽기 전용이다).
pub const EXEC_CACHE_LINKS: &[(&str, &str, &[&str])] = &[
    (
        "cargo",
        ".cargo",
        &["config", "config.toml", "credentials", "credentials.toml"],
    ),
    (
        "gradle",
        ".gradle",
        &[
            "gradle.properties",
            "init.gradle",
            "init.gradle.kts",
            "init.d",
        ],
    ),
];
/// 이만큼 쓰지 않은 전용 캐시(연결하지 않게 된 폴더의 것)는 다음 연결 때 지운다.
pub const EXEC_CACHE_KEEP_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// 전용 임시 폴더에서 이만큼 지난 것은 다음 연결 때 지운다 — macOS 가 자기 임시 폴더를 비우는 주기와 같다.
pub const EXEC_TMP_KEEP_MS: u64 = 3 * 24 * 60 * 60 * 1000;
/// 사용자 임시 폴더(`/private/var/folders/…/T`)에서 여는 이름 — TMPDIR 을 따르지 않는 도구가 만드는 무작위 이름뿐이다: `mktemp`(점 + 10자)·
/// SwiftPM·Chrome(점 + 6자)·Foundation 의 바꿔 쓰기 자리. 폴더째 열면 그 안의 `node-compile-cache`·`xcrun_db`(와 옆 폴더 `C` 의 clang 모듈
/// 캐시)를 바꿔 사용자의 다음 `node`·`git`·`clang` 이 샌드박스 밖에서 다른 코드를 돌렸다(TS 쪽 실측).
pub const USER_TMP_WRITE_REGEX: &str = r"^/private/var/folders/[^/]+/[^/]+/T/([^/.]+(\.X+)?\.[A-Za-z0-9][A-Za-z0-9][A-Za-z0-9][A-Za-z0-9][A-Za-z0-9][A-Za-z0-9][A-Za-z0-9][A-Za-z0-9][A-Za-z0-9][A-Za-z0-9]|(TemporaryDirectory|com\.google\.Chrome)\.[A-Za-z0-9][A-Za-z0-9][A-Za-z0-9][A-Za-z0-9][A-Za-z0-9][A-Za-z0-9]|TemporaryItems)(/|$)";
/// 툴 캐시 폴더 전체 — 연결 때 이 안의 심링크는 따라가지 않는다(`link_followable`). 지금은 이 폴더들에 쓰기를 열지 않지만, 열던 예전 판의
/// 자식이 심어 둔 링크도 믿지 않는다(TS 같음).
pub const CACHE_SUBPATHS: &[&str] = &[
    ".npm",
    ".cache",
    "Library/Caches",
    ".cargo",
    ".gradle",
    ".m2",
    ".yarn",
    ".pnpm-store",
    "go/pkg",
];
/// 샌드박스 밖에서 도는 프로그램에게 일을 시키는 길 — 쓰기·읽기 규칙은 자식에게만 걸리고, 부탁받은 쪽은 사용자 권한 그대로 한다.
/// `lsopen`: `open x.app` 으로 띄운 앱은 샌드박스 밖에서 돈다. `appleevent-send`: osascript 로 Finder·터미널 등을 부린다.
/// `user-preference-write`: `defaults write` 는 cfprefsd 가 대신 써서 폴더 밖(`~/Library/Preferences`)이 바뀌었다. 유닉스 소켓으로 말하는
/// 데몬(tmux·docker)은 여기서 막지 못한다(TS 같음).
pub const OUTSIDE_AGENT_DENY: &str = "(deny lsopen appleevent-send user-preference-write)";
/// CLI·데스크톱 앱·설치본이 함께 쓰는 폴더(홈 기준) — 프로파일은 이 폴더의 읽기를 닫고 아래 자리만 연다.
pub const OWN_DIR: &str = ".openmake";
/// [`OWN_DIR`] 안에서 Linux 샌드박스가 가릴 자리를 적어 두는 파일 — [`OWN_DIR`] 을 직접 연결해도 명령과 파일 도구가 다루지 않는다.
pub const LINUX_SANDBOX_RECORD: &str = "linux-sandbox.json";
/// `.openmake` 에서 읽기를 여는 자리 — omk·node 같은 도구, 홈을 연결했을 때 작업이 도는 worktree. 나머지는 새로 생기는 이름까지 닫힌다:
/// 설치본의 `.env`(`<환경>/llm/.env`)·게이트웨이 키·DB 백업·다른 폴더의 전용 캐시. 설치본에서 일하려면 그 폴더를 연결한다(연결 폴더는 다시
/// 열린다).
pub const OWN_READ_SUBPATHS: &[&str] = &["bin", "node", "node-dist", "worktrees"];
/// 연결 폴더 자리가 심링크 등으로 바뀌어 연결할 때의 폴더가 아니다 — 폴더 밖이 스코프가 되지 않게 그 요청을 거절한다.
pub const FOLDER_MOVED_ERROR: &str =
    "연결 폴더가 연결할 때와 다른 곳을 가리켜 요청을 거부했습니다(폴더 재연결 필요).";
/// 연 폴더 기준 삭제(`held_dir`)가 내려가는 깊이 상한 — 단계마다 파일 디스크립터 하나를 잡는다.
pub const HELD_DEPTH_MAX: usize = 256;
/// Linux 에서 bwrap 을 찾는 자리 — PATH 는 보지 않는다(연결 폴더가 끼어들 수 있다).
pub const BWRAP_PATHS: &[&str] = &[
    "/usr/bin/bwrap",
    "/bin/bwrap",
    "/usr/local/bin/bwrap",
    "/run/current-system/sw/bin/bwrap",
];
pub const BWRAP_PROBE_TIMEOUT_MS: u64 = 5000;
/// 부모 종료 신호를 거는 util-linux 의 setpriv — bwrap 과 같은 이유로 PATH 는 보지 않는다.
pub const SETPRIV_PATHS: &[&str] = &[
    "/usr/bin/setpriv",
    "/bin/setpriv",
    "/run/current-system/sw/bin/setpriv",
];
/// 읽기를 막는 비밀 경로 — 연결 폴더 재허용 줄보다 뒤라 이 안을 연결해도 막힌다. `.openmake/…` 는 브리지(CLI·앱)·로컬 에이전트 자신의
/// 자격이다(API 키가 든 설정, 로그인 쿠키가 든 브라우저 프로필과 그 다운로드 대기·업로드 사본 폴더, MCP 서버 토큰·헤더가 든 `agent.json`,
/// 대화 기록 `sessions`, 모델 서버 키 `providers.json`, 폴더·꾸러미 허락 기록 `trust.json`, 식별자를 해시하는 열쇠가 든 기록 폴더 `evidence`,
/// 깨진 설정을 옮겨 두는 폴더 `broken`). `.openmake` 의 나머지는 [`OWN_READ_SUBPATHS`] 가 닫는다(TS 같음). 끝의 셋은 [`APP_SUBPATHS`] 다.
pub const SECRET_SUBPATHS: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".kube",
    ".docker",
    ".config/gcloud",
    "Library/Keychains",
    ".openmake/config.json",
    ".openmake/browser-profile",
    ".openmake/browser-profile-downloads",
    ".openmake/browser-profile-uploads",
    ".openmake/agent.json",
    ".openmake/sessions",
    ".openmake/providers.json",
    ".openmake/trust.json",
    ".openmake/evidence",
    ".openmake/broken",
    "Library/Application Support/OpenMakeCompanion",
    "Library/Application Support/openmake-desktop",
    "AppData/Roaming/openmake-companion-desktop",
];
/// 앱의 지원 폴더(macOS 앱, 옛 macOS 앱, Windows 앱) — [`SECRET_SUBPATHS`] 에도 있다. 앱과 헬퍼만 쓰고 가둔 자식은 쓰지 않아 폴더째 닫는다.
/// 파일이 많을 수 있어, 연결할 때 그 안의 링크는 첫 단계만 본다.
pub const APP_SUBPATHS: &[&str] = &[
    "Library/Application Support/OpenMakeCompanion",
    "Library/Application Support/openmake-desktop",
    "AppData/Roaming/openmake-companion-desktop",
];
/// 연결할 때 비밀 폴더 안에서 링크를 찾는 깊이와, 모두 합쳐 보는 항목 수.
pub const SECRET_LINK_SCAN_DEPTH: usize = 2;
pub const SECRET_LINK_SCAN_MAX: usize = 500;
/// 위의 한계를 넘은 곳에 링크가 있는지 보려고 더 훑는 항목 수 — 닫지는 않고 알리기만 한다. 이것도 넘으면 다 보지 못했다고 알린다.
pub const SECRET_LINK_LOOK_MAX: usize = 20_000;
/// 도구 프로파일에서만 더 막는 자격 파일 — 확인 없이 뜨는 자식(폴더의 tsc 등)은 이 파일이 필요 없다(설계 D-7).
/// exec 프로파일에는 넣지 않는다 — 승인된 `npm install`·`gh` 가 쓴다. 목록이라 빠지는 이름이 생긴다(닫는 길은 허용 목록, PR-C).
pub const TOOL_SECRET_SUBPATHS: &[&str] = &[
    ".npmrc",
    ".yarnrc.yml",
    ".netrc",
    ".git-credentials",
    ".config/git/credentials",
    ".config/gh",
    ".config/hub",
    ".config/glab-cli",
    ".pypirc",
    ".cargo/credentials",
    ".cargo/credentials.toml",
    ".gem/credentials",
    ".m2/settings.xml",
    ".gradle/gradle.properties",
    ".composer/auth.json",
    ".config/composer/auth.json",
    ".config/op",
    ".terraform.d",
    ".azure",
    ".vault-token",
    ".pgpass",
    ".my.cnf",
    ".boto",
    ".s3cfg",
];

/// 도구 프로파일이 홈에서 읽기를 여는 허용 목록(홈 기준) — git 설정·mise·버전 파일·node/python 런타임 관리자(설계 2026-11-16
/// D-15·§9 L8). 나머지 홈은 읽기 거절(메타데이터만 허용). 새 관리자는 한 줄 더한다. `Library/Python`(framework 빌드)·
/// `.local/lib`(mise·pyenv·uv 등)은 pytest 탐지가 붙이는 사용자 site(`site.getusersitepackages()`)다.
pub const TOOL_HOME_READ_SUBPATHS: &[&str] = &[
    ".gitconfig",
    ".config/git",
    ".config/mise",
    ".config/mise.toml",
    ".mise.toml",
    "mise.toml",
    ".mise.local.toml",
    "mise.local.toml",
    ".mise",
    "mise",
    ".tool-versions",
    ".nvmrc",
    ".node-version",
    ".python-version",
    ".local/share/mise",
    ".local/state/mise",
    ".cache/mise",
    "Library/Caches/mise",
    ".nvm",
    ".volta",
    ".fnm",
    ".local/share/fnm",
    "Library/Application Support/fnm",
    ".local/state/fnm_multishells",
    ".asdf",
    ".asdfrc",
    ".nodenv",
    "n",
    "Library/pnpm",
    ".pyenv",
    ".local/share/uv/python",
    ".rye",
    "miniconda3",
    "anaconda3",
    "miniforge3",
    "mambaforge",
    "micromamba",
    "opt/anaconda3",
    "opt/miniconda3",
    ".conda",
    "Library/Python",
    ".local/lib",
    ".local/bin",
];
/// macOS 가 앱 이름으로 접근 권한 창을 띄우는 홈 위치 — 두 프로파일 모두 내용 읽기를 막고 메타데이터만 둔다(설계 D-16).
pub const HOME_PRIVACY_SUBPATHS: &[&str] = &[
    "Desktop",
    "Documents",
    "Downloads",
    "Pictures",
    "Music",
    "Movies",
    "Library/Mobile Documents",
    "Library/CloudStorage",
    "Library/Photos",
    "Library/Containers",
    "Library/Group Containers",
    "Library/Daemon Containers",
    "Library/Application Support/AddressBook",
    "Library/Calendars",
    "Library/Reminders",
];
/// 연결 폴더와 홈 사이 조상 폴더마다 도구 프로파일이 읽기를 여는 이름 — mise·버전 파일의 조상 탐색(설계 §8 M2·§9 L8).
pub const TOOL_ANCESTOR_READ_NAMES: &[&str] = &[
    "mise.toml",
    ".mise.toml",
    "mise.local.toml",
    ".mise.local.toml",
    ".config/mise.toml",
    ".config/mise",
    ".mise",
    "mise",
    ".tool-versions",
    ".nvmrc",
    ".node-version",
    ".python-version",
];
/// 조상 이름 줄을 붙이는 조상 폴더 수 상한(연결 폴더에 가까운 것부터).
pub const TOOL_ANCESTOR_MAX: usize = 16;
/// 허용 항목·env 위치의 심링크를 hop 단위로 풀 때 따라가는 심링크 수 상한(설계 D-15 보완 2, 넘으면 버린다).
pub const LINK_HOP_MAX: usize = 8;
/// 추가 subpath(env 위치·심링크 realpath)·git 설정 literal 전체 상한(넘으면 앞에서부터, 조상 이름 줄은 세지 않는다).
pub const TOOL_READ_EXTRA_MAX: usize = 64;
/// git 전역·로컬 설정이 가리키는 파일 literal 상한(설계 D-18).
pub const GIT_CONFIG_READ_MAX: usize = 32;

/// exec 자식에 넘기는 env 허용 목록 — 호스트 env 를 통째로 물려주면 헬퍼의 API 키 등 비밀이 도구 결과로 샌다.
pub const EXEC_ENV_ALLOWLIST_POSIX: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TERM",
    "COLORTERM",
    "LANG",
    "LANGUAGE",
    "TMPDIR",
    "TZ",
];
pub const EXEC_ENV_ALLOWLIST_PREFIX_POSIX: &[&str] = &["LC_"];
/// 셸 경로 탐색 자식에만 더 넘기는 위치 변수. `MISE_GITHUB_TOKEN` 같은 비밀이 같은 접두를 써서 접두 매칭 없이 하나씩 적는다.
pub const PATH_PROBE_ENV_EXTRA_POSIX: &[&str] = &[
    "ZDOTDIR",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_STATE_HOME",
    "MISE_DATA_DIR",
    "MISE_CONFIG_DIR",
    "MISE_CACHE_DIR",
    "MISE_STATE_DIR",
    "MISE_INSTALLS_DIR",
    "MISE_INSTALL_STORE_DIR",
    "MISE_PLUGINS_DIR",
    "MISE_SHIMS_DIR",
    "MISE_SHARED_INSTALL_DIRS",
    "MISE_GLOBAL_CONFIG_FILE",
    "MISE_GLOBAL_CONFIG_ROOT",
    "MISE_SYSTEM_CONFIG_DIR",
    "MISE_SYSTEM_DIR",
    "MISE_SYSTEM_CONFIG_FILE",
    "MISE_SYSTEM_DATA_DIR",
    "MISE_SYSTEM_INSTALLS_DIR",
    "MISE_SYSTEM_SHIMS_DIR",
];
pub const EXEC_ENV_ALLOWLIST_WIN32: &[&str] = &[
    "SystemRoot",
    "windir",
    "SystemDrive",
    "ComSpec",
    "PATHEXT",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "USERNAME",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "NUMBER_OF_PROCESSORS",
    "OS",
];

/// 이 코어가 처리하는 요청 종류 — 서버는 여기 없는 종류를 이 기기로 보내지 않는다.
pub const BRIDGE_KINDS: &[&str] = &[
    "exec",
    "read",
    "write",
    "list",
    "listAll",
    "delete",
    "task_end",
    "worktree",
    "folders",
    "lsp_diagnostics",
    "code_nav",
    "test_runner",
];

/// 브라우저 요청 종류 — 능력 목록에는 조건부로만 들어간다.
pub const BROWSER_KIND: &str = "browser";
/// 요청 만료 판정에서 서버·PC 시계 어긋남을 봐주는 폭(ms).
pub const EXPIRY_SKEW_TOLERANCE_MS: u64 = 120_000;
/// 중복 판정을 위해 기억하는 reqId 수.
pub const SEEN_REQ_MAX: usize = 2000;
/// `folders` 1회 상한 — 서버 `BRIDGE_FOLDERS_MAX_ENTRIES` 와 같은 축.
pub const FOLDERS_MAX_ENTRIES: usize = 200;
/// `listAll` 1회 상한.
pub const LIST_ALL_MAX: usize = 1000;
/// 파일 kind FS 처리 시간 제한 기본값(ms). TS 는 `OMK_BRIDGE_FS_TIMEOUT_MS || 15000` 이다.
pub const FS_OP_TIMEOUT_DEFAULT_MS: u64 = 15_000;
/// 코어 하나가 동시에 돌리는 FS 작업 수 — TS 에는 대응 값이 없고, libuv 스레드 풀 기본값(4)이
/// 사실상의 상한이었다. 블록된 볼륨에 요청이 쌓여도 스레드가 늘지 않게 한다(설계 D-13).
pub const FS_MAX_CONCURRENT: usize = 4;

// exec·worktree (PR-1.3)

/// mise shim 폴더(홈 기준 기본 위치) — exec PATH 의 폴백 항목이자, 샌드박스가 꺼진 기기에서는 맨 앞 항목(`exec_path`).
pub const MISE_SHIMS_SUBPATH: &str = ".local/share/mise/shims";
/// 로그인 셸·mise PATH 탐지 1회 시간 제한(ms).
pub const PATH_PROBE_TIMEOUT_MS: u64 = 5_000;
/// 샌드박스 git 디렉터리 탐지 시간 제한(ms).
pub const GIT_PROBE_TIMEOUT_MS: u64 = 5_000;
/// 자식에게 넘길 PATH 를 절대경로 항목만 남겼더니 비었을 때의 값 — POSIX 의 빈 PATH 는 현재 폴더(연결 폴더) 한 항목이라
/// 폴더의 `git`·`python3` 가 떴다(설계 D-14 보완, 리뷰 r2 F4).
pub const FALLBACK_CHILD_PATH: &str = "/usr/bin:/bin";
/// 확인 없이 띄우는 git(worktree·연결 시점 탐지)에 늘 붙이는 인자 — 레포 설정의 fsmonitor·훅을 끈다(설계 D-2).
/// 경계는 도구 프로파일이 맡고 이것은 겹방어다.
pub const GIT_FIXED_ARGS: &[&str] = &[
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.hooksPath=/dev/null",
];
/// 확인 없이 띄우는 git 의 환경에 더하는 값 — 부분 클론이 없는 객체를 내려받는 길을 닫는다(그 내려받기는 레포 설정의 `remote.*.uploadpack`·
/// `core.sshCommand` 를 실행한다). `GIT_NO_LAZY_FETCH` 는 git 2.45 부터라, 어느 판이나 읽는 `GIT_ALLOW_PROTOCOL`(허용 목록 — 'none' 이라는
/// 프로토콜은 없다)도 준다. 여기서 쓰는 연산은 모두 로컬이다(TS 같음).
pub const GIT_CHILD_ENV: &[(&str, &str)] =
    &[("GIT_NO_LAZY_FETCH", "1"), ("GIT_ALLOW_PROTOCOL", "none")];
/// 샌드박스 없이 띄우는 git 에서 설정으로 적은 훅(`hook.<이름>.command`)을 끄는 이벤트 — `hook.<이벤트>.enabled=false` 로 이벤트째 끄면 이름을
/// 몰라도 닫힌다(git 2.55 부터, 그 전 판은 모르는 키로 넘긴다). githooks(5) 의 이벤트 전부다(git 2.56, TS `GIT_HOOKS_OFF_ARGS`).
pub const GIT_HOOK_EVENTS: &[&str] = &[
    "applypatch-msg",
    "pre-applypatch",
    "post-applypatch",
    "pre-commit",
    "pre-merge-commit",
    "prepare-commit-msg",
    "commit-msg",
    "post-commit",
    "pre-rebase",
    "post-checkout",
    "post-merge",
    "pre-push",
    "pre-receive",
    "update",
    "proc-receive",
    "post-receive",
    "post-update",
    "reference-transaction",
    "push-to-checkout",
    "pre-auto-gc",
    "post-rewrite",
    "sendemail-validate",
    "fsmonitor-watchman",
    "p4-changelist",
    "p4-prepare-changelist",
    "p4-post-changelist",
    "p4-pre-submit",
    "post-index-change",
];
/// 빈 트리의 객체 id(`rev-parse --show-object-format` 이 주는 이름별) — 속성의 출처로 줘 레포의 `.gitattributes` 를 읽지 않게 한다.
pub const GIT_EMPTY_TREE: [(&str, &str); 2] = [
    ("sha1", "4b825dc642cb6eb9a060e54bf8d69288fbee4904"),
    (
        "sha256",
        "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321",
    ),
];
/// 서버가 고칠 수 있는 설정이 섞인 레포에서 필터를 끌 수 없어 git 을 띄우지 않는 문구(`git_config_guard`).
pub const GIT_CONFIG_EXPOSED_ERROR: &str = "레포의 git 설정이 연결 폴더 안의 파일을 끌어 쓰는데 그 파일의 필터·훅을 끌 수 없어 실행하지 않았습니다";
/// worktree diff 에 늘 붙이는 인자 — 레포 설정의 외부 diff·textconv 와, 서브모듈 안에서 그것을 다시 여는 `diff.submodule=diff` 를 끈다(TS 같음).
pub const GIT_DIFF_FIXED_ARGS: [&str; 3] = ["--no-ext-diff", "--no-textconv", "--submodule=short"];
/// 연결 시점 git 탐지를 감싸는 인라인 프로파일(`sandbox-exec -p`) — git 은 표준 입출력을 /dev/null 로 다시 열어 그 쓰기만 연다.
pub const GIT_PROBE_PROFILE: &str = r#"(version 1)(allow default)(deny file-write*)(allow file-write* (literal "/dev/null"))(deny network*)"#;
/// worktree 연산 직전 대조에서 git 디렉터리가 연결 때 고정한 값과 다를 때의 거절(git 을 띄우지 않는다).
pub const GIT_DIR_MISMATCH_ERROR: &str =
    "git 디렉터리가 연결할 때와 달라 worktree 연산을 거부했습니다(폴더 재연결 필요).";
/// 파일 kind 가 git 금지 경로(git 디렉터리 자신·config·hooks, worktree 의 .git)를 쓰거나 지우려 할 때의 거절 머리.
pub const GIT_PATH_DENIED_PREFIX: &str = "git 디렉터리 보호 경로는 쓰거나 지울 수 없습니다: ";
/// 업로드 확인을 기다리는 사이 파일이 다른 것으로 바뀌었다(심링크 갈아 끼우기 등) — 본 것과 다른 파일은 올리지 않는다.
pub const UPLOAD_FILES_CHANGED_ERROR: &str =
    "확인하는 사이 파일 경로가 바뀌어 업로드하지 않았습니다";
/// read 가 자격증명 파일을 거절하는 문구 머리 — 모델이 읽는다(TS 와 같은 글자).
pub const SECRET_READ_DENIED_PREFIX: &str =
    "자격증명 파일로 보여 읽지 않습니다(내용이 필요하면 사용자에게 물어보세요): ";
/// 파일 도구가 닫힌 자리(`closed`)를 거절하는 문구의 앞부분 — 뒤에 요청 경로가 온다.
pub const CLOSED_PLACE_ERROR: &str = "자격증명이 있을 수 있는 자리라 다루지 않습니다: ";
/// 닫힌 자리가 든 폴더를 통째로 지우려 할 때.
pub const HOLDS_CLOSED_ERROR: &str = "자격증명이 들어 있을 수 있어 폴더째 지우지 않습니다: ";
/// 닫힌 자리를 정하지 못해 파일을 다루지 않을 때 — 뒤에 까닭을 붙인다.
pub const CLOSED_UNKNOWN_ERROR: &str =
    "연결 폴더를 준비하지 못해 파일을 다루지 않습니다. 다시 연결하세요: ";
/// worktree diff 에서 자격증명 파일의 본문 자리에 넣는 줄(`worktree_diff`).
pub const DIFF_SECRET_OMITTED_LINE: &str = "# 내용 생략 — 자격증명 파일";
/// 자격증명 패턴(`.env.*`)에 걸리지만 값이 비어 있는 본보기 파일 — read·list·diff 는 그대로 통과시킨다(소문자로 비교). code_nav 는
/// 서버 셸 폴백과 결과가 같아야 해서 이 예외를 쓰지 않는다(TS 같음).
pub const SECRET_TEMPLATE_NAMES: &[&str] =
    &[".env.example", ".env.sample", ".env.template", ".env.dist"];
/// 감싼 자식에서 sandbox-exec 가 실행 파일을 띄우지 못했다(종료 코드 71) — 뒤에 `(<파일 이름>).` 가 붙는다, 종료 코드는 같은 126(설계 D-8).
pub const SANDBOX_SPAWN_ERROR_PREFIX: &str =
    "샌드박스 안에서 실행 파일을 띄우지 못해 실행을 거부했습니다";
/// 코어가 직접 읽는 gitfile(`gitdir: <경로>`) 크기 상한(바이트) — 경로 한 줄이면 충분하다. 넘으면 gitfile 이 아니다(TS 같음).
pub const GITFILE_MAX_BYTES: u64 = 4096;
/// worktree 를 만드는 자리(연결 폴더 기준).
pub const WORKTREE_DIR: &str = ".openmake/worktrees";
pub const WORKTREE_BRANCH_PREFIX: &str = "omk-task/";
/// taskId 형식 — TS `TASK_ID_RE.source`(플래그 없음). 경로·브랜치 이름에 들어가는 유일한 서버 문자열이다.
pub const TASK_ID_RE: &str = "^[a-zA-Z0-9-]{8,64}$";
/// 종료 정리 때 무시 항목이어도 지워도 되는 폴더 이름 — 설치 명령·도구가 다시 만들 수 있고 요청한 산출물이 놓일 일이 없는 것만
/// (설계 2026-11-18 ignored-cleanup K3). 빌드 산출물 폴더(dist·build·out·target·.next)는 넣지 않는다. 서버가 보내지 않는다(TS 같음).
pub const WORKTREE_DISPOSABLE_DIRS: &[&str] = &[
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
];
/// 무시 파일만 만든 작업 폴더를 종료 정리 때 지우지 않는다는 능력(K6) — 옛 기기에는 서버가 파일을 만든 작업의 remove 를 보내지 않는다.
pub const WORKTREE_KEEP_IGNORED_CAPABILITY: &str = "worktree_keep_ignored";

// 읽기 전용 도구 (PR-1.4)

/// 탐색에서 제외하는 자격증명 글롭 — TS 는 `@openmake/config` `SENSITIVE_FILE_PATTERNS` 를 다시 내보낸다.
/// fixture `code-nav.json` `excludedFiles` 와 순서까지 같아야 한다. 같은 이름의 폴더도 건너뛴다.
pub const CODE_NAV_EXCLUDED_FILES: &[&str] = &[
    ".env",
    ".env.*",
    "*.pem",
    "*.key",
    "*.p12",
    "*.pfx",
    "*.jks",
    "*.keystore",
    "id_rsa",
    "id_rsa.*",
    "id_ed25519",
    "id_ed25519.*",
    ".npmrc",
    ".netrc",
    ".pgpass",
    ".htpasswd",
    "credentials",
    "credentials.*",
    "service-account*.json",
    "*.kdbx",
];
/// 탐색에서 제외하는 이름(폴더·파일 모두) — 서버 `TASK_CODE_NAV.EXCLUDED_DIRS` 와 같은 목록.
pub const CODE_NAV_EXCLUDED_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    "dist",
    "build",
    ".next",
    "__pycache__",
    ".venv",
    "venv",
    "coverage",
    ".openmake",
];

/// code_nav 시간 예산 기본값(ms) — TS 는 `OMK_BRIDGE_CODE_NAV_TIMEOUT_MS || 15000`. 호스트가 `with_tool_timeouts` 로 바꾼다.
/// 실제 예산은 관문 제한의 4/5 이하다([`code_nav_budget_ms`]).
pub const CODE_NAV_TIMEOUT_MS: u64 = 15_000;

/// 실제로 쓰는 code_nav 예산 — 설정한 값은 상한이고, 감싼 관문 제한(`fs_timeout_ms`)의 4/5 이하로 묶는다. 예산이 관문보다
/// 늦게 끝나면 잘린 결과 대신 관문 오류가 먼저 나간다(설계 2026-11-15 D-3, TS `codeNavBudgetMs`). 기본값은 12000ms.
pub fn code_nav_budget_ms(configured: u64, gate_ms: u64) -> u64 {
    configured.min(gate_ms.saturating_mul(4) / 5)
}
/// 1회 요청에서 훑을 최대 파일 수.
pub const CODE_NAV_MAX_FILES: usize = 4000;
/// 내용을 읽을 파일 크기 상한(bytes).
pub const CODE_NAV_MAX_FILE_BYTES: u64 = 512 * 1024;
/// grep 매치 상한.
pub const CODE_NAV_MAX_MATCHES: usize = 400;
/// 한 파일에서 가져올 최대 매치 수.
pub const CODE_NAV_MAX_PER_FILE: usize = 20;
/// 매치 줄 1건 길이 상한(UTF-16 단위).
pub const CODE_NAV_LINE_MAX_CHARS: usize = 300;
/// 정규식 소스 길이 상한(UTF-16 단위).
pub const CODE_NAV_PATTERN_MAX_CHARS: usize = 500;
/// 코어 하나의 code_nav 동시 작업 수 — TS 에는 대응 값이 없다. 느린 판정은 예산까지만 이 칸을 쥔다(설계 D-62).
pub const CODE_NAV_MAX_CONCURRENT: usize = 2;
/// grep 판정 한 번의 역추적 스택 항목 수 상한(regress 사본의 `ExecLimits::max_backtrack`). 2^20−1 — 스택 `Vec` 용량이 2^20 항목,
/// 약 40MB(항목 약 40바이트)를 넘지 않는다. 넘으면 그 요청은 오류다. V8 의 정규식 스택 상한과 같은 종류의 한도다
/// (TS 는 스택 초과를 잡아 같은 문구의 요청 오류로 답한다 — 걸리는 문턱은 엔진마다 다르다).
pub const CODE_NAV_REGEX_MAX_BACKTRACK: usize = 1_048_575;
/// 진단 도구 1회 시간 제한 기본값(ms) — TS 는 `OMK_BRIDGE_DIAG_TIMEOUT_MS || 15000`.
pub const DIAG_TIMEOUT_MS: u64 = 15_000;
/// 파일당 진단 상한.
pub const DIAG_MAX_PER_FILE: usize = 20;
/// 전체 진단 상한(요청 `paths` 도 앞의 이만큼만 본다).
pub const DIAG_MAX_TOTAL: usize = 60;
/// 진단 메시지 1건 길이 상한(UTF-16 단위).
pub const DIAG_MSG_MAX: usize = 300;
/// pytest 탐지 자식 시간 제한(ms) — TS 도 상수다.
pub const TEST_RUNNER_PROBE_TIMEOUT_MS: u64 = 5_000;
/// py_compile 출력의 어떤 줄이 이것으로 시작하면 인터프리터가 못 뜬 것 — 그 파일은 "검사 못 함"(설계 D-21·§9 L1).
pub const PY_FATAL_MARKER: &str = "Fatal Python error:";
/// tsc 가 설정 파일을 못 읽음 — 샌드박스에서 이 출력이 나온 묶음의 진단은 버린다(설계 D-22).
pub const TSC_CONFIG_UNREADABLE: &str = "error TS5083:";
/// tsc 실행 전 `node_modules` 훑기에서 살펴볼 심링크 수 상한(설계 D-22·§9 N2).
pub const TSC_LINK_SCAN_MAX: usize = 2000;
