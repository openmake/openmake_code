# 릴리스와 게시

릴리스(이 저장소)와 게시는 따로다. 태그를 달아 릴리스를 만들어도 업데이트는 나가지 않는다. 앱이 새 판을 받는 곳은 둘이다.

| 앱 | 받는 곳 | 나가는 때 |
|---|---|---|
| OpenMake 서버를 쓰는 앱 | 그 서버의 `GET /api/desktop/latest` | [서버에 게시](#서버에-게시하기)할 때 |
| 서버 없이 쓰는 앱(0.16.0 부터) | 이 저장소의 최신(latest) 릴리스 | [최신으로 열](#최신-릴리스로-열기) 때 |

latest 는 README 의 받는 링크도 정한다. `release.yml` 은 릴리스를 latest 가 아닌 것으로 만든다.

**판**은 루트 `Cargo.toml` 의 `[workspace.package] version` 한 곳에만 적는다. 앱·CLI·설치 파일이 그것을 읽고, 태그 `vX.Y.Z` 와 다르면 릴리스가 멈춘다.

## 릴리스 만들기

1. 판을 올리는 PR 을 병합한다(`Cargo.toml` 을 고치고 `cargo update --workspace --offline` 로 `Cargo.lock` 을 맞춘다).
2. 시험 실행: `gh workflow run release.yml -R openmake/openmake_code --ref main` — 같은 파일을 만들어 실행 결과 `release-files` 로만 남긴다. 이것으로 [업데이트가 되는지 먼저 본다](#태그-전에-업데이트를-먼저-본다).
3. 병합 커밋에 태그를 단다: `git tag vX.Y.Z <커밋> && git push origin vX.Y.Z`. `release.yml` 이 파일을 만들고 GitHub 릴리스에 올린다.
4. 릴리스의 글은 PR 제목 목록으로 채워진다. 사용자가 읽을 글로 바꾼다: `gh release edit vX.Y.Z -R openmake/openmake_code --notes-file <파일>`.
5. 서버에 게시해 두 OS 의 업데이트를 본 뒤 [최신으로 연다](#최신-릴리스로-열기).

| 파일 | 무엇 |
|---|---|
| `OpenMake-Code-<판>-arm64.dmg` | macOS 앱(Apple Silicon, macOS 14 이상). ad-hoc 서명 |
| `OpenMake-Companion-Setup-<판>.exe` | Windows 앱 설치 파일(x64). 서명 없음. 이름은 서버와 옛 앱이 받는 꼴이라 옛 이름 그대로다 |
| `openmake-code-<판>-macos-arm64`·`-windows-x64.exe`·`-linux-x64` | 터미널 CLI. Linux 판은 musl 에 정적으로 링크한다(`x86_64-unknown-linux-musl`) |
| `THIRD_PARTY_LICENSES-macos-arm64.txt`·`-windows-x64.txt`·`-linux-x64.txt` | 그 OS 의 앱·CLI 에 링크되는 크레이트와 Rust 표준 라이브러리(Linux 는 musl·libunwind 도)의 라이선스 글. 앱 안에도 `THIRD_PARTY_LICENSES.txt` 로 들어 있다 |
| `SIGNATURES.json` | 업데이트 서명 — v0.9.0 까지는 없다(아래 "업데이트 서명") |
| `SHA256SUMS`·`LICENSE`·`NOTICE`·`THIRD_PARTY_NOTICES.md` | 해시와 고지(`THIRD_PARTY_NOTICES.md` 는 MPL-2.0 크레이트의 소스 안내) |

라이선스 글은 릴리스마다 `tools/licenses.mjs` 가 만든다(커밋하지 않는다). 새 의존성의 패키지에 라이선스 파일이 없으면 CI 의 `node --test tools/` 가 멈춘다 — `tools/licenses/README.md` 대로 그 글을 넣는다.
Rust 툴체인을 올려 그 안의 musl 이 바뀌면 Linux 판의 `licenses.mjs make` 가 멈춘다 — 새 판의 글로 바꾼다.

### 태그 전에 업데이트를 먼저 본다

앱은 높은 판으로만 올라가고, 업데이트가 안 되는 판이 나가면 그 사람들은 손으로 다시 깔아야 한다. 그래서 태그를 달기 전에 시험 실행의 `release-files` 로 본다.
사용자의 서버가 아닌 곳(staging, 또는 제 PC 에 띄운 서버)에 아래 "서버에 게시하기" 대로 게시하고, 앱의 사본을 격리해서 띄운다(`OMK_COMPANION_ISOLATED_HOME`, [omk-app-core](../crates/omk-app-core/README.md)).

1. **지금 나가 있는 판 → 새 판**: 권하고, 받아서 바꾸고, 새 판으로 다시 열린다. 다시 열린 앱은 같은 것을 또 권하지 않는다.
2. **새 판 → 그다음 판**: 새 판이 다음 업데이트를 받을 수 있는지는 이때만 미리 볼 수 있다. 판만 하나 올린 브랜치(`trial/…`, 병합하지 않는다)를 시험 실행해 서명된 파일을 만든다.
   서명이 맞으면 받고, `latest.json` 의 `signatures` 를 지우거나 한 글자를 바꾸면 권하지 않아야 한다.
3. 끝나면 2 의 실행과 브랜치를 지운다. 그 파일은 **진짜 키로 서명한 다음 판**이라 앱이 받아들이고, 공개 저장소의 실행 결과는 남이 내려받을 수 있다:
   `gh run delete <실행> -R openmake/openmake_code && git push origin --delete trial/…`

태그의 실행은 파일을 새로 만든다. 같은 커밋이어도 dmg 와 Windows 파일의 해시가 시험 실행 때와 다르니, 게시할 때는 릴리스의 `SHA256SUMS` 를 본다.

### macOS 장비를 받지 못했을 때

GitHub 이 `macos-latest` 를 오래 배정하지 못하면 그 job 을 취소하고 실행은 실패로 끝난다(20~40분 기다린 끝에 취소된 적도, 한 시간을 기다려 배정된 적도 있다). 릴리스는 만들어지지 않는다. 코드의 문제가 아닌지는 job 의 주석으로 가린다 —
"The job was not acquired by Runner of type hosted even after multiple attempts" 면 러너를 받지 못한 것이다.

```bash
R=openmake/openmake_code; RUN=<실행>
JOB=$(gh run view $RUN -R $R --json jobs --jq '.jobs[] | select(.name == "macOS arm64") | .databaseId')
gh api repos/$R/check-runs/$JOB/annotations --jq '.[].message'
gh run rerun $RUN -R $R --failed
```

- `--failed` 는 실패한 job 과 그 뒤의 것만 다시 돌린다. 끝난 Windows 의 파일은 그대로 쓴다(7일 동안 남는다). **태그를 지우거나 다시 달지 않는다.**
- `ci-rerun` 은 `ci` 만 다시 건다. 릴리스는 사람이 건다.
- 급하면 PR 의 `ci` 를 취소해 자리를 내줄 수 있다. 사람이 취소한 실행은 `ci-rerun` 이 다시 걸지 않으므로, 릴리스가 끝나면 손으로 다시 건다.

## 서버에 게시하기

staging 에서 두 OS 의 업데이트를 확인한 뒤 운영에 같은 파일을 게시한다. 게시 스크립트는 openmake_llm 의 것을 그대로 쓴다. 파일 하나를 받아 게시 폴더에 복사하고
`latest.json` 의 제 블록(`macos`·`windows`)만 바꾼다. API 를 다시 띄울 필요는 없다.

1) 받아서 맞춰 본다. `SIGNATURES.json` 은 설치 파일과 같은 폴더에 둔다 — 게시 스크립트가 옆에서 찾는다.

```bash
mkdir omk-release && cd omk-release
gh release download vX.Y.Z -R openmake/openmake_code
shasum -a 256 -c SHA256SUMS
```

2) 그 서버의 openmake_llm 체크아웃에서 게시한다. 게시 폴더는 서버 `.env` 의 `DESKTOP_UPDATE_DIR`, 없으면 `<체크아웃>/data/desktop-updates` 다.

```bash
export DESKTOP_UPDATE_DIR=<게시 폴더>
cp "$DESKTOP_UPDATE_DIR/latest.json" "$DESKTOP_UPDATE_DIR/latest.json.before-X.Y.Z"
bash scripts/publish-desktop.sh         <받은 폴더>/OpenMake-Code-X.Y.Z-arm64.dmg
bash scripts/publish-desktop-windows.sh <받은 폴더>/OpenMake-Companion-Setup-X.Y.Z.exe
```

3) 받은 폴더(`omk-release`)에서, 사용자가 쓰는 공개 주소로 본다. 두 OS 모두 `true` 이고 두 파일 모두 `OK` 여야 한다.

```bash
S=https://<서버>
curl -fsS "$S/api/desktop/latest" | jq -r --slurpfile sig SIGNATURES.json '
  .data.macos, .data.windows | . as $b | $sig[0][$b.file] as $x
  | "\([$b.version, $b.sha256, $b.size, $b.signatures] == [$x.version, $x.sha256, $x.size, $x.signatures])  \($b.file)"'
for f in OpenMake-Code-X.Y.Z-arm64.dmg OpenMake-Companion-Setup-X.Y.Z.exe; do
  echo "$(curl -fsS "$S/api/desktop/download/$f" | shasum -a 256 | cut -d' ' -f1)  $f"
done > served.txt && shasum -a 256 -c served.txt
```

3 은 서버 안이 아니라 밖에서 본다 — 앞단의 캐시나 프록시까지 지난 것이 사용자가 받는 것이다. `SIGNATURES.json` 은 릴리스가 앱에 묻은 공개 키와 맞춰 만든 것이라, 피드가 그것과 같으면 앱이 받는다.
웹의 데스크톱 앱 화면이 새 판을 보이는지도 본다.

## 최신 릴리스로 열기

staging 과 운영에서 두 OS 의 업데이트를 확인한 뒤에 한다. 이때부터 서버 없이 쓰는 앱이 새 판을 받고, README 의 링크가 새 판을 준다.

```bash
R=openmake/openmake_code
gh release edit vX.Y.Z -R $R --latest
curl -fsSL https://github.com/$R/releases/latest/download/SIGNATURES.json | jq -r 'to_entries[] | "\(.value.version)  \(.key)"'
```

마지막 줄에 새 판의 이름이 나와야 한다. 열기를 잊으면 서버 없이 쓰는 앱은 새 판을 모른다. GitHub 의 화면에서 릴리스를 고치거나 새로 만들 때도 "Set as the latest release" 를 함부로 켜지 않는다.

## 업데이트 서명

앱에 묻은 공개 키(`crates/omk-app-core/src/identity.rs` 의 `UPDATE_PUBLIC_KEYS`)로 업데이트의 Ed25519 서명을 본다. 서명이 없거나 틀리면 권하지도 받지도 않는다.
서명하는 바이트의 규칙은 `crates/omk-app-core/src/signature.rs` 맨 위에 있다(판·OS·파일 이름·sha256·크기).

- **v0.9.0 까지의 앱**은 공개 키가 없어 서명을 보지 않는다. 다음 판도 전처럼 받고, 그 판부터 서명을 본다.
- **서명**은 `release.yml` 이 secret `OMK_UPDATE_SIGNING_KEY`(개인 키, PKCS#8 PEM)로 만들어 `SIGNATURES.json` 에 싣는다. secret 이 없거나 공개 키의 짝이 아니면 릴리스가 멈춘다.
- **서버**는 openmake_llm v1.204.0 이상이어야 한다. 그보다 옛 서버는 `size`·`signatures` 를 내주지 않아, 거기에 붙은 앱은 업데이트만 받지 못한다(다른 기능은 그대로다).
- **게시할 때** v0.9.0 보다 높은 판은 `SIGNATURES.json` 이 옆에 없거나 파일과 맞지 않으면 게시 스크립트가 멈춘다(openmake_llm v1.207.1 부터. 그 전의 것은 "서명 없음" 을 알리고 게시한다).
  `--allow-unsigned` 로 넘기지 않는다 — 서명을 보는 앱은 그 업데이트를 받지 않는다.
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

## 되돌리기

서버의 게시와 최신 릴리스를 함께 되돌린다. 이미 새 판을 받은 앱은 내려가지 않는다 — 앱은 높은 판으로만 간다. 그 사람들은 이전 판을 손으로 깐다.

최신 릴리스는 이전 판을 다시 latest 로 한다. 나쁜 릴리스를 지우는 것만으로 맡기지 않는다 — 그때 무엇이 latest 가 될지는 GitHub 이 정한다.

```bash
gh release edit v<이전 판> -R openmake/openmake_code --latest
```

서버는 게시하기 전에 남긴 `latest.json.before-X.Y.Z` 를 제자리에 되돌린다. 이전 설치 파일은 게시 폴더에 그대로 있고 API 를 다시 띄울 필요는 없다.

```bash
S=https://<서버>
cp "$DESKTOP_UPDATE_DIR/latest.json" "$DESKTOP_UPDATE_DIR/latest.json.rolled-back-X.Y.Z"
cp "$DESKTOP_UPDATE_DIR/latest.json.before-X.Y.Z" "$DESKTOP_UPDATE_DIR/latest.json"
curl -fsS "$S/api/desktop/latest" | jq -r '.data.macos, .data.windows | "\(.version)  \(.file)"'
```

마지막 줄에 이전 판이 나와야 한다.

한 OS 만 되돌리거나 백업이 없으면, 이전 파일을 밖으로 복사해 게시 스크립트를 한 번 더 돌린다. 그 블록만 바뀐다(게시 폴더 안의 파일을 바로 넘기면 자기 자신에 복사하려다 멈춘다).
v0.9.0 보다 높은 판은 그 릴리스의 `SIGNATURES.json` 도 함께 옆에 둔다.

```bash
cp "$DESKTOP_UPDATE_DIR/OpenMake-Code-0.7.2-arm64.dmg" /tmp/ && bash scripts/publish-desktop.sh /tmp/OpenMake-Code-0.7.2-arm64.dmg
cp "$DESKTOP_UPDATE_DIR/OpenMake-Companion-Setup-0.1.11.exe" /tmp/ && bash scripts/publish-desktop-windows.sh /tmp/OpenMake-Companion-Setup-0.1.11.exe
```

되돌리면 **아직 받지 않은 사람**에게만 듣는다. 앱은 높은 판으로만 올라가므로 이미 받은 사람은 손으로 되돌린다. 새 앱은 저장 형식을 바꾸지 않아 설정·폴더·기기 id 가 이어진다.

- macOS: 앱을 끝내고 이전 dmg 의 `OpenMake Code.app` 으로 응용 프로그램 폴더의 것을 덮어쓴다. 키체인 접근을 한 번 물을 수 있다.
- Windows: 설정의 설치된 앱에서 `OpenMake Code` 를 제거한 뒤 이전 설치 파일을 돌린다. 둘을 함께 두면 같은 기기 id 로 다툰다.

## 옛 앱에서 넘어오기

- macOS 0.7.x: 앱의 업데이트로 넘어온다(같은 번들 ID·같은 자리).
- Windows 0.1.x(Electron, `OpenMake Companion`): 앱의 업데이트가 새 설치 파일을 띄운다. 설치 프로그램이 옛 앱을 끝내고 지우되 자료(`%APPDATA%\openmake-companion-desktop`)는 남긴다
  (`crates/omk-app/windows/installer.nsh`). 새 앱이 그 폴더를 이어 써 서버 주소·폴더·기기 id 가 그대로다. API 키는 한 번 다시 넣는다.
