# 릴리스와 게시

릴리스(이 저장소)와 게시(서버)는 따로다. 사용자의 앱은 서버의 `GET /api/desktop/latest` 만 보므로 릴리스를 만들어도 업데이트는 나가지 않는다.

**판**은 루트 `Cargo.toml` 의 `[workspace.package] version` 한 곳에만 적는다. 앱·CLI·설치 파일이 그것을 읽고, 태그 `vX.Y.Z` 와 다르면 릴리스가 멈춘다.

## 릴리스 만들기

1. 판을 올리는 PR 을 병합한다(`Cargo.toml` 을 고치고 `cargo update --workspace --offline` 로 `Cargo.lock` 을 맞춘다).
2. 필요하면 시험 실행: `gh workflow run release.yml -R openmake/openmake_code --ref main` — 같은 파일을 만들어 실행 결과 `release-files` 로만 남긴다.
3. 병합 커밋에 태그를 단다: `git tag vX.Y.Z <커밋> && git push origin vX.Y.Z`. `release.yml` 이 파일을 만들고 GitHub 릴리스에 올린다.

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

## 서버에 게시하기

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

## 업데이트 서명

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

## 되돌리기

`latest.json` 의 그 블록을 이전 판으로 되돌린다. 이전 파일은 게시 폴더에 남아 있으므로, 밖으로 복사해 게시 스크립트를 한 번 더 돌리면 그 블록만 바뀐다
(게시 폴더 안의 파일을 바로 넘기면 자기 자신에 복사하려다 멈춘다). v0.9.0 다음 판부터는 그 릴리스의 `SIGNATURES.json` 도 함께 옆에 둔다 — 아래처럼 파일만 복사하면 서명 없이 게시된다.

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
