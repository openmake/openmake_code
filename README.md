# OpenMake Code

이 컴퓨터의 폴더를 OpenMake 서버에 연결해, 서버의 에이전트가 그 폴더에서 파일을 읽고 고치고 명령을 실행하게 하는 프로그램이다.
두 가지 꼴로 나온다.

| | 무엇 | 누구에게 |
|---|---|---|
| **앱** `OpenMake Code` | 메뉴바(macOS)·트레이(Windows)에 상주한다. 폴더를 연결해 두고 작업은 웹에서 시작한다 | 웹에서 쓰는 사람 |
| **터미널 CLI** `openmake-code` | 터미널에서 폴더를 연결하거나 작업을 바로 만들어 따라간다 | 터미널에서 쓰는 사람 |

앱과 CLI 의 대부분은 **OpenMake 서버**([openmake_llm](https://github.com/openmake/openmake_llm))가 있어야 쓴다. 이 저장소에는 서버가 없다.
서버 없이 쓸 수 있는 것은 이 PC 에서 도는 대화다(미리 보기) — 앱의 메뉴 `OpenMake Code 열기 (미리 보기)…` 와 CLI 의 `openmake-code agent`. [서버 없이 쓰기](#서버-없이-쓰기).

- [설치](#설치) · [처음 쓰기](#처음-쓰기) · [업데이트와 제거](#업데이트와-제거) · [문서](#문서) · [개발](#개발)

## 설치

### 준비물

이 PC 의 대화(앱)나 로컬 에이전트(CLI)만 서버 없이 쓸 것이면 앞의 둘은 없어도 된다.

- 접속할 OpenMake 서버의 주소 — 브라우저에서 OpenMake 를 여는 주소 그대로다(예: `https://chat.회사.co.kr`).
- 그 서버의 웹 "API 액세스" 페이지에서 발급한 **bridge 스코프 API key**(`omk_live_…`).
- 지원 환경: **macOS 14 이상(Apple Silicon)**, **Windows x64**, **Linux x64**(터미널 CLI 만). 그 밖은 릴리스 파일이 없다 — [소스에서 빌드](#소스에서-빌드).

파일은 모두 [릴리스](https://github.com/openmake/openmake_code/releases/latest)에 있다. 앱은 서버의 다운로드 화면에서도 같은 파일을 받는다.

### 앱 — macOS

최신 판을 받아 체크섬을 맞춰 보고 연다. `V` 는 최신 판 번호이고, `shasum` 줄에서 `OK` 가 나와야 한다.

```bash
V=$(curl -fsS -o /dev/null -w '%{redirect_url}' https://github.com/openmake/openmake_code/releases/latest | sed 's|.*/v||')
url="https://github.com/openmake/openmake_code/releases/download/v$V"
curl -fLO "$url/OpenMake-Code-$V-arm64.dmg"
curl -fsSL "$url/SHA256SUMS" | grep "OpenMake-Code-$V-arm64.dmg" | shasum -a 256 -c
open "OpenMake-Code-$V-arm64.dmg"
```

열린 창에서 `OpenMake Code` 를 응용 프로그램 폴더로 옮기고 실행한다. 창은 뜨지 않고 메뉴바에 아이콘이 생긴다.

앱은 ad-hoc 서명이고 공증이 없다. 위처럼 `curl` 로 받으면 그냥 열리지만, 브라우저로 받으면 처음 열 때 macOS 가 "'OpenMake Code'을(를) 열지 않음" 이라며 막는다.
기본 단추인 **휴지통으로 이동**을 누르면 앱이 지워진다 — **완료**를 누르고, 시스템 설정 → 개인정보 보호 및 보안에서 **그래도 열기**를 누른다.
터미널에서 풀려면 옮긴 뒤 한 번 돌린다: `xattr -dr com.apple.quarantine "/Applications/OpenMake Code.app"`.

쓰던 앱 위에 dmg 로 덮어 깔면 macOS 가 키체인 접근을 물을 수 있다 — 저장해 둔 API key 를 새 판이 읽으려는 것이다. 메뉴의 **업데이트 확인…** 으로 올리면 옛 판이 키를 넘겨준다.

### 앱 — Windows

[릴리스](https://github.com/openmake/openmake_code/releases/latest)의 파일 목록에서 `OpenMake-Companion-Setup-<판>.exe` 하나를 받는다(`<판>` 은 그 릴리스의 번호다. 파일 이름만 옛 이름이고, 깔리는 앱은 `OpenMake Code` 다).
**실행하기 전에** 받은 파일이 있는 폴더에서 PowerShell 을 열고, 받은 파일이 맞는지 본다 — 같은 릴리스의 `SHA256SUMS` 에 적힌 값과 같아야 한다. 대문자·소문자가 다르게 보여도 같은 값이다.

```powershell
(Get-FileHash .\OpenMake-Companion-Setup-<판>.exe).Hash
curl.exe -fsSL "https://github.com/openmake/openmake_code/releases/download/v<판>/SHA256SUMS" | Select-String "OpenMake-Companion-Setup-<판>.exe"
```

서명이 없어 Windows 가 막을 수 있다. 값이 같을 때만 **추가 정보** → **실행**을 누른다. 다르면 지우고 다시 받는다.

설치하면 트레이에 아이콘이 생긴다. 옛 `OpenMake Companion`(Electron)이 깔려 있으면 설치 프로그램이 지우고, 서버 주소·폴더는 이어진다(API key 는 한 번 다시 넣는다).

### 터미널 CLI

실행 파일 하나를 받아 PATH 에 둔다. Node 판(`@openmake/cli`)을 쓰고 있었으면 먼저 지운다 — [crates/omk-cli/README.md](crates/omk-cli/README.md) "설치".

macOS(Apple Silicon) — `shasum` 줄에서 `OK` 가, 마지막 줄에서 `~/.local/bin/openmake-code` 하나만 나와야 한다:

```bash
V=$(curl -fsS -o /dev/null -w '%{redirect_url}' https://github.com/openmake/openmake_code/releases/latest | sed 's|.*/v||')
url="https://github.com/openmake/openmake_code/releases/download/v$V"
curl -fLO "$url/openmake-code-$V-macos-arm64"
curl -fsSL "$url/SHA256SUMS" | grep "openmake-code-$V-macos-arm64" | shasum -a 256 -c
mkdir -p ~/.local/bin && install -m 755 "openmake-code-$V-macos-arm64" ~/.local/bin/openmake-code
hash -r; which -a openmake-code
```

`which` 가 아무것도 내지 않으면 `~/.local/bin` 이 PATH 에 없는 것이다 — `~/.zshrc` 에 `export PATH="$HOME/.local/bin:$PATH"` 를 넣는다.
서명·공증이 없어 브라우저로 받으면 macOS 가 막는다. 위처럼 `curl` 로 받거나 `xattr -d com.apple.quarantine <파일>` 을 한 번 돌린다.

Windows(x64, PowerShell):

```powershell
$V = (curl.exe -fsS -o NUL -w '%{redirect_url}' https://github.com/openmake/openmake_code/releases/latest) -replace '.*/v', ''   # 최신 판 번호
$url = "https://github.com/openmake/openmake_code/releases/download/v$V"
$dir = "$env:LOCALAPPDATA\Programs\openmake-code"; New-Item -ItemType Directory -Force $dir | Out-Null
curl.exe -fL -o "$dir\openmake-code.exe" "$url/openmake-code-$V-windows-x64.exe"
(Get-FileHash "$dir\openmake-code.exe").Hash; curl.exe -fsSL "$url/SHA256SUMS" | Select-String "openmake-code-$V-windows-x64"   # 두 값이 같아야 한다
[Environment]::SetEnvironmentVariable('Path', "$dir;" + [Environment]::GetEnvironmentVariable('Path', 'User'), 'User')
```

새 터미널에서 `where.exe openmake-code` 로 하나만 나오는지 본다.

Linux(x64) — `sha256sum` 줄에서 `OK`(또는 `성공`)가, 마지막 줄에서 `~/.local/bin/openmake-code` 하나만 나와야 한다:

```bash
V=$(curl -fsS -o /dev/null -w '%{redirect_url}' https://github.com/openmake/openmake_code/releases/latest | sed 's|.*/v||')
url="https://github.com/openmake/openmake_code/releases/download/v$V"
curl -fLO "$url/openmake-code-$V-linux-x64"
curl -fsSL "$url/SHA256SUMS" | grep "openmake-code-$V-linux-x64" | sha256sum -c
mkdir -p ~/.local/bin && install -m 755 "openmake-code-$V-linux-x64" ~/.local/bin/openmake-code
hash -r; which -a openmake-code
```

`which` 가 아무것도 내지 않으면 `~/.local/bin` 이 PATH 에 없는 것이다 — Ubuntu·Debian 은 그 폴더가 생긴 뒤 다시 로그인하면 들어간다. 그래도 없으면 `~/.bashrc` 에 `export PATH="$HOME/.local/bin:$PATH"` 를 넣고 새 터미널을 연다.
정적으로 링크한 파일 하나라 배포판을 가리지 않는다. 대신 서버 이름은 `/etc/hosts` 와 DNS 로만 찾는다 — `.local`(mDNS) 이름이나, AAAA 물음을 거절하는
DNS 에만 있는 이름은 찾지 못한다. 그때는 `/etc/hosts` 에 적거나 [소스에서 빌드](#소스에서-빌드)한다. 명령을 가두는 데는 배포판의 `bubblewrap` 을 쓴다. 없으면 허용한 명령이 가두지 않은 채 돈다.

Ubuntu·Debian:

```bash
sudo apt install bubblewrap
```

Fedora:

```bash
sudo dnf install bubblewrap
```

Ubuntu 24.04 에서 깔았는데도 "격리 없이 실행됩니다" 가 나오면 한 번 한다.

```bash
sudo apt install bubblewrap apparmor-profiles
sudo cp /usr/share/apparmor/extra-profiles/bwrap-userns-restrict /etc/apparmor.d/
sudo apparmor_parser -r /etc/apparmor.d/bwrap-userns-restrict
```

### 소스에서 빌드

Rust 는 `rust-toolchain.toml` 의 판을 쓴다(`rustup` 이 알아서 받는다). 실행 파일은 `target/release/openmake-code` 에 생긴다.

```bash
git clone https://github.com/openmake/openmake_code.git && cd openmake_code
cargo build --release --locked -p omk-cli
```

CI 는 macOS·Windows·Linux 에서 시험하지만 앱과 그 릴리스 파일은 macOS·Windows 에만 있다. 앱 묶음(.dmg·설치 파일)은 [crates/omk-app/README.md](crates/omk-app/README.md) "빌드".

## 처음 쓰기

에이전트가 명령을 실행하려 하면 확인 창이 뜬다. **Windows 와 bubblewrap 을 쓸 수 없는 Linux 에서는 허용한 명령이 내 권한 그대로 돈다** — 끝까지 읽고 허용한다("알아 둘 것"의 격리).

### 앱

1. 메뉴바·트레이 아이콘 → **설정…**
2. **서버**에 서버 주소를, **API key** 에 발급한 키를 넣고 **저장**한다. 키가 없으면 "API 액세스 페이지 열기"로 웹에서 발급한다.
   키는 키체인(macOS)·자격 증명 관리자(Windows)에 저장된다.
3. 아이콘 → **작업 폴더 연결…** 로 에이전트가 쓸 폴더를 고른다. 메뉴의 상태가 "연결됨"이 되면 끝이다.
4. 웹에서 작업을 시작한다. 에이전트가 명령을 실행하려 하면 이 컴퓨터에 확인 창이 뜬다.

### 터미널 CLI

```bash
openmake-code login
openmake-code status
openmake-code connect ~/work/my-project
openmake-code "테스트가 깨지는 원인을 찾아 고쳐줘" --dir ~/work/my-project
openmake-code help
```

- `login` — 서버 URL 과 API key 를 묻고 `~/.openmake/config.json` 에 저장한다.
- `status` — 서버·기기 상태를 보인다.
- `connect <폴더>` — 폴더를 상주 연결한다(웹에서 작업을 시작할 수 있게 된다). Ctrl+C 로 끝낸다.
- `"<할 일>" --dir <폴더>` — 작업을 만들어 끝까지 따라간다.

판은 `openmake-code --version` 으로 본다(0.10.0 부터). **0.9.0 까지는 `--version` 같은 모르는 첫 인자도 "목표"가 되어 작업을 만든다** — 도움말은 `help` 로 본다.
모든 명령과 옵션, 미리 보기인 로컬 에이전트(`openmake-code agent`)는 [crates/omk-cli/README.md](crates/omk-cli/README.md).

### 서버 없이 쓰기

로컬 에이전트는 로그인하지 않고 이 PC 의 모델 서버(llama.cpp, Ollama)나 OpenAI 호환 제공자에 바로 붙여 쓸 수 있다(CLI 는 0.11.0 부터).
**미리 보기**다. 동작과 저장하는 형식이 바뀔 수 있다. 형식을 바꾸더라도 앞 판이 저장한 대화와 되돌리기 자료는 새 판이 읽는다. 새 판이 저장한 것을 옛 판으로 여는 것은 약속하지 않는다.

실제로 붙여 확인한 모델 서버는 **llama.cpp**(b10964)와 **Ollama**(0.40.26)다. CLI 로 확인했고, 앱도 같은 코드로 붙는다. OpenAI 호환인 다른 서버는 확인하지 않았다.

#### 앱

메뉴의 `OpenMake Code 열기 (미리 보기)…` 를 고른다. 모델을 고르고 폴더를 고르면 세션이 열린다. OpenMake 서버의 주소도 API key 도 필요 없다.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/app/04-done-dark.png">
  <img src="docs/app/04-done-light.png" alt="끝난 세션. 맨 위에 에이전트의 답과 되돌리기 단추, 가운데에 한 일과 실패한 명령의 출력, 오른쪽에 바뀐 파일의 지운 줄과 더한 줄이 있다">
</picture>

- **허락**: 파일을 바꾸거나 명령을 실행하기 전에 확인 창이 뜬다.
  macOS 에서는 "이 대화 동안 모두"를 고르면 그 대화에서 같은 종류를 더 묻지 않는다. 화면 하나 만들기, 깨진 시험 고치기, 의존성을 더하고 빌드하기에서 각각 2번(파일 1, 명령 1) 물었다.
  **Windows 에서는 명령을 가두지 못해 명령마다 묻는다.** 같은 일에서 3~4번이고, 명령이 늘면 그만큼 는다. 두 수는 실제 모델이 아니라 정해 둔 도구 호출의 차례로 셌다.
- **한 일과 바뀐 것**: 도구를 쓸 때마다 한 줄이 쌓이고, 누르면 출력이나 바뀐 줄이 펴진다. 바뀐 파일은 오른쪽에서 줄마다 견준다. 마지막으로 시킨 일이 바꾼 파일을 되돌리거나 다시 할 수 있다.
- **되돌리기의 한계**: 에이전트가 파일 도구로 바꾼 것만 돌아온다. **명령이 바꾸거나 지운 파일은 돌아오지 않는다.** 그 뒤에 다른 곳에서 바뀐 파일은 건드리지 않고 알린다. 대화는 되감지 않는다. 중요한 폴더는 Git 같은 것으로 따로 지켜 둔다.
- **세션 탭과 지난 세션**: 모든 폴더에서 나눈 대화를 찾아 탭으로 본다. 터미널에서 나눈 것도 보인다. 탭을 고르는 것은 읽기만 하고, 글을 보낼 때 그 폴더로 옮겨 이어 연다. 한 번에 한 세션만 일한다. 앞의 대화가 다른 곳으로 이어지게 되면 열기 전에 묻는다. 다른 창이나 터미널에서 쓰는 중인 대화는 이어 열지 않는다. 하나씩, 또는 고른 폴더의 것을 모두 지울 수 있고, 지우기 전에 묻는다. 열려 있거나 쓰는 중인 것은 지우지 않는다.
- **새 버전**: GitHub 의 릴리스에서 받는다. 새 판이 있으면 대화 창의 상태 줄과 메뉴가 말한다. 스스로 확인하는 것은 허락한 뒤에만 한다([업데이트와 제거](#서버-없이-쓰는-앱의-업데이트)).
- **창을 닫으면**: 대화는 계속 돌고, 메뉴에서 멈출 수 있다. 앱을 종료하면 도는 대화와 대화가 띄운 서버가 끝난다.

#### CLI

CLI 에서는 이렇게 쓴다.

```bash
openmake-code agent setup
mkdir -p ~/work/my-project
openmake-code agent --dir ~/work/my-project
```

- `--dir` 의 폴더는 먼저 만들어 둔다. 없으면 만들지 않고 끝난다.
- `agent setup` — 도는 모델 서버를 찾거나 주소를 적어 연결을 시험하고 `~/.openmake/providers.json` 에 저장한다.
- 질문, 에이전트가 읽은 파일의 내용, 명령의 출력은 고른 주소로 간다. 바깥 주소는 `https` 로 적는다. OpenMake 서버로는 보내지 않는다. 새 판 알림도 없으니 [릴리스](https://github.com/openmake/openmake_code/releases/latest)를 직접 본다.
- 확인한 서버와 키를 두는 법은 [crates/omk-cli/README.md](crates/omk-cli/README.md) "서버 없이 쓰기(직접 연결)".

### CLI 의 설정 파일

`~/.openmake`(Windows 는 `%USERPROFILE%\.openmake`)에 있다.

| 파일 | 들어 있는 것 | 지우면 |
|---|---|---|
| `config.json` | OpenMake 서버의 주소와 API key | 로그인이 풀린다 |
| `providers.json` | 직접 연결의 주소·모델·키 | 직접 연결이 없어진다 |
| `agent.json` | 로컬 에이전트의 모델·권한·MCP 서버 | 기본값으로 돈다 |
| `AGENTS.md` | 로컬 에이전트에게 늘 붙이는 지침 | 지침 없이 돈다 |

앞의 셋에는 키가 들 수 있어 나만 읽는 권한(0600)으로 둔다. **`~/.openmake` 를 연결 폴더로 주지 않는다** — 저장한 키를 에이전트의 명령이 읽을 수 있다. 자세한 것은 [crates/omk-cli/README.md](crates/omk-cli/README.md) "설정 파일".

### 알아 둘 것

- **`http://` 서버**: 이 컴퓨터(`localhost`·`127.0.0.1`·`[::1]`)가 아닌 `http://` 주소에는 연결하지 않는다 — API key 와 파일 내용이 암호화 없이 나간다.
  믿을 수 있는 망이면 CLI 는 `--insecure-http`(또는 `OMK_INSECURE_HTTP=1`)로 허용한다. 앱은 0.9.0 까지 허용할 길이 없고, 0.10.0 부터 설정 창에서 그 주소에만 허용한다.
- **격리**: 허용한 명령은 macOS 와 bubblewrap 이 있는 Linux 에서 샌드박스에 갇힌다. **Windows 와 bubblewrap 을 쓸 수 없는 Linux 에서는 가두지 않는다** — 명령이 사용자의 권한 그대로 돈다.
  Windows 에서 CLI 를 가두어 쓰려면 WSL 2 안에서 Linux 판을 쓴다([crates/omk-cli/README.md](crates/omk-cli/README.md) "확인 창").
- **브라우저 기능**: 에이전트가 전용 프로필의 Chrome 을 조작하는 기능은 macOS 에서만 되고 Chrome 이 깔려 있어야 한다. 앱은 설정의 "에이전트의 브라우저 사용 허용", CLI 는 `OMK_BRIDGE_BROWSER=1` 로 켠다. Windows 에서는 켜도 쓰지 않는다.
- **자기개선(RSI)**: CLI 의 `agent` 는 실패 신호를 서버에 올리고 서버가 만든 지침을 받을 수 있다. **기본은 모두 꺼짐이다.** 켜고 끄는 법, 서버로 가는 것과 가지 않는 것은
  [crates/omk-cli/README.md](crates/omk-cli/README.md) "증거 기록과 서버 지침(RSI)".

## 업데이트와 제거

- **앱**: 메뉴의 **업데이트 확인…**. 앱은 접속한 서버에 게시된 판을 받는다 — GitHub 릴리스가 새로 나와도 서버에 게시되기 전에는 나오지 않는다.
  켤 때와 그 뒤 하루에 한 번 스스로도 확인한다. 서버 없이 쓸 때는 다르다([아래](#서버-없이-쓰는-앱의-업데이트)). 새 판이 있으면 그 메뉴가 **새 버전 v… 설치…** 로 바뀌고, "나중에" 라고 답한 뒤에도 남는다.
  열린 대화(미리 보기)가 있으면 다 받은 뒤 설치하기 전에 한 번 더 묻는다 — 설치하면 도는 대화가 멈춘다.
  서명을 확인하지 못한 새 판은 받지 않고, 0.10.2 부터는 그 메뉴가 **새 버전 v… 의 서명을 확인하지 못함…** 으로 바뀐다.
  v0.10.0 부터 앱은 서명이 맞는 업데이트만 받는다 — 서버가 openmake_llm v1.204.0 보다 옛것이면 업데이트만 받지 못한다([docs/releasing.md](docs/releasing.md) "업데이트 서명").
- **CLI**: 설치 명령을 다시 돌려 같은 자리에 덮어쓴다. 스스로 받거나 바꾸지 않는다.
  0.10.2 부터는 터미널에서 `status`·`connect`·`agent` 를 쓸 때 하루에 한 번, 연결한 서버에 게시된 판이 더 새것이면 한 줄로 알린다. 서버의 게시 판만 묻고(API key 는
  싣지 않는다) 1초 안에 답이 없으면 그만둔다. 출력이 터미널이 아니면 묻지 않고, `OMK_NO_UPDATE_NOTICE=1`(또는 `true`)이면 언제나 묻지 않는다.
- **제거**: macOS 는 응용 프로그램 폴더의 `OpenMake Code` 를 지운다. Windows 는 설정의 설치된 앱에서 `OpenMake Code` 를 제거한다. CLI 는 실행 파일을 지운다.

### 서버 없이 쓰는 앱의 업데이트

서버 주소와 API key 를 모두 넣지 않은 앱(0.16.0 부터)은 이 저장소의 최신 릴리스에서 새 판을 받는다. 서명 확인은 서버에서 받을 때와 같다.

- 메뉴의 **업데이트 확인…** 은 고를 때마다 GitHub 에 묻는다. 스스로 확인하는 것은 첫 답이 끝난 뒤 앱이 한 번 묻고, 허락하면 하루에 한 번 한다. GitHub 에 닿지 못했으면 한 시간 뒤에 다시 한다. 찾은 새 판은 앱을 다시 켜도 묻지 않고 메뉴에 남는다. 설정에서 바꾼다.
- GitHub 에는 이 컴퓨터의 IP 주소가 보인다. 대화와 키는 보내지 않는다.
- 서버 주소나 API key 를 넣으면 그 서버에만 묻는다. 서버가 답하지 않아도 GitHub 에 묻지 않는다.

  남는 자료:

  | | macOS | Windows |
  |---|---|---|
  | 앱 | `~/Library/Application Support/OpenMakeCompanion`, 키체인의 API key | `%APPDATA%\openmake-companion-desktop`, 자격 증명 관리자의 API key |
  | CLI | `~/.openmake` | `%USERPROFILE%\.openmake` |

## 문서

| 문서 | 내용 |
|---|---|
| [crates/omk-cli/README.md](crates/omk-cli/README.md) | CLI 의 명령·옵션·설정 파일·확인 창, 로컬 에이전트(미리 보기) |
| [crates/omk-app/README.md](crates/omk-app/README.md) · [omk-app-core](crates/omk-app-core/README.md) | 앱의 구조·빌드·시험, 저장 자리, 업데이트 |
| [docs/releasing.md](docs/releasing.md) | 릴리스 만들기, 서버에 게시하기, 최신 릴리스로 열기, 업데이트 서명, 되돌리기, 옛 앱에서 넘어오기 |
| [crates/omk-bridge-core/README.md](crates/omk-bridge-core/README.md) | 보안 코어 — 파일·exec·샌드박스·로컬 브라우저의 설계와 남는 위험, 적합성 fixture |
| [contracts/README.md](contracts/README.md) | 서버와 함께 쓰는 공용 계약 사본 |

## 개발

Cargo workspace 다. 서버·웹·TS 구현(적합성 기준)은 [openmake_llm](https://github.com/openmake/openmake_llm) 에 있고, 2026-12 에 그 저장소의
`apps/openmake-code` 에서 떼어 냈다(이력은 그대로이고, 커밋 글의 `#번호` 는 `openmake/openmake_llm#번호` 로 바꿨다).

### 구성

| 크레이트 | 맡는 일 |
|---|---|
| [`omk-bridge-core`](crates/omk-bridge-core/README.md) | 보안 코어 — 차단 목록, 경로 스코프, 파일·exec·worktree, 읽기 전용 도구, 로컬 브라우저 |
| [`omk-bridge-conn`](crates/omk-bridge-conn/README.md) | 서버와의 연결(WS 상태기계), 서버 주소 찾기, 기기 id |
| `omk-bridge-host` | 코어와 연결을 호스트 값으로 잇는 호스트 — 앱·CLI·헬퍼가 같은 코드를 쓴다 |
| [`omk-api`](crates/omk-api/README.md) | REST 클라이언트 |
| [`omk-cli`](crates/omk-cli/README.md) | 터미널 CLI(실행 파일 `openmake-code`) |
| [`omk-agent`](crates/omk-agent/README.md) · [`omk-mcp`](crates/omk-mcp/README.md) | `openmake-code agent`(미리 보기)의 로컬 에이전트 루프와 MCP 클라이언트 |
| [`omk-desk`](crates/omk-desk/README.md) | 로컬 에이전트를 붙이는 코드 — CLI 와 상주 앱이 함께 쓴다. 터미널도 화면도 모른다 |
| [`omk-app`](crates/omk-app/README.md) · [`omk-app-core`](crates/omk-app-core/README.md) | 상주 앱(Tauri 2)의 껍데기와 화면 없는 부분 |
| [`omk-helper`](crates/omk-helper/README.md) | 브리지 호스트를 stdio JSON-lines 로 부리는 실행 파일 — 시험용이며 배포하지 않는다 |
| [`omk-fake-model`](crates/omk-fake-model/README.md) | 시험에만 쓰는 가짜 모델 서버 — 배포하지 않는다 |

그 밖: `contracts/`(공용 계약 사본 — 여기서 고치지 않고 매일 동기화 PR 로 받는다), `vendor/regress`(패치한 정규식 엔진), `tools/`(릴리스·라이선스·계약 동기화·CI 재실행 스크립트와 연기 시험).

### 검사

CI(`.github/workflows/ci.yml`, macOS·Windows·Linux)와 같은 순서다. 툴체인은 `rust-toolchain.toml` 로 고정한다.
`CI=true` 는 실제 Chrome 을 띄우는 시험을 건너뛰게 한다. 마지막 줄에는 `cargo-deny` 가 필요하다(CI 는 버전을 고정해 깐다).

```bash
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
CI=true cargo test --locked
cargo test --locked --manifest-path vendor/regress/Cargo.toml --features utf16
node --test tools/
(cd tools/helper-harness && npm ci --ignore-scripts)
cargo build --locked -p omk-helper
node tools/helper-harness/harness.cjs --helper target/debug/omk-helper
cargo build --locked -p omk-app --features smoke
node tools/app-smoke/smoke.cjs target/debug/omk-app
cargo deny check advisories licenses
```

macOS 러너를 배정받지 못해 취소된 실행은 `.github/workflows/ci-rerun.yml` 이 3차 시도까지 자동으로 다시 건다(조건은 `tools/ci-rerun.mjs` 머리말).
그 밖의 실패·취소는 다시 걸지 않는다.

Linux 의 bubblewrap 가둠은 `crates/omk-bridge-core/tests/linux_sandbox.rs` 가 실제 커널에서 본다. bwrap 이 돌지 않는 PC 에서는 `SKIP(bwrap)` 을 찍고
지나가므로, 꼭 돌아야 하는 곳에서는 `OMK_TEST_BWRAP=on` 을 준다(돌지 않으면 실패). `off` 는 반대로 bwrap 없는 PC 의 동작을 본다.

## 라이선스

Apache-2.0 — [LICENSE](LICENSE)·[NOTICE](NOTICE). 외부 소프트웨어의 고지는 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md), 실행 파일에 든 크레이트의 라이선스 글은
릴리스의 `THIRD_PARTY_LICENSES-<OS>.txt` 에 있다.
