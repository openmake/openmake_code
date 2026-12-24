# contracts — openmake_llm 공용 계약 사본

이 폴더의 원본은 [openmake_llm](https://github.com/openmake/openmake_llm) 이다. 여기서 직접 고치지 않는다 — fixture 를 바꿔야 하면 openmake_llm 에 PR 을 먼저 낸다.
원본은 TS 코어(CLI·Windows 앱·서버)가 계속 쓰고, 이 저장소의 Rust 코어는 사본으로 같은 적합성 fixture 를 통과해야 한다.

## 무엇을 옮기나 — `SOURCE.json`

| 키 | 뜻 |
|---|---|
| `repo` | 원본 저장소 |
| `commit` · `syncedAt` | 마지막으로 맞춘 원본 커밋과 그 시각(UTC). 동기화가 바뀐 것을 들일 때만 고친다 |
| `paths` | 원본 경로 → 사본 경로. `/` 로 끝나는 폴더는 **거울**(원본에서 없어진 파일은 사본에서도 지운다), 파일은 덮어쓴다 |
| `follow` | 원본을 따라가는 판 파일(`.node-version`·`.npm-version`, 저장소 루트). 판이 오를 때만 따르고 내려가면 경고만 낸다. `rust-toolchain.toml` 은 이 저장소가 주인이라 넣지 않는다 |

이 폴더의 `README.md`·`SOURCE.json` 은 이 저장소의 것이다. 헬퍼 하네스(`tools/helper-harness`)·`THIRD_PARTY_NOTICES.md` 는 동기화 대상이 아니다.

## 흐름

1. **원본이 주인이다** — fixture·OpenAPI·브라우저 흐름 사례는 openmake_llm 에서 바뀐다.
2. **매일 동기화** — 매일 06:17 KST 에 `.github/workflows/contracts-sync.yml` 이 `tools/contracts-sync.mjs` 로 원본 `main` 을 당겨 온다.
   바뀐 것이 없으면 아무것도 하지 않는다.
3. **동기화 PR** — 바뀌었으면 `contracts-sync/<원본 SHA 12자>` 브랜치에 커밋하고 PR 을 연다.
   이 PR 은 `GITHUB_TOKEN` 으로 열려 `pull_request` CI 가 사람의 승인을 기다리므로, 워크플로가 `ci.yml` 을 그 브랜치에서 `workflow_dispatch` 로 돌린다.
   그 실행의 검사는 PR 의 검사로 세지 않아, `ci.yml` 의 마지막 job 이 결과를 같은 이름의 커밋 상태로 PR 에 붙인다. 승인은 하지 않아도 된다.
   열려 있던 이전 동기화 PR 은 닫는다 — 동기화 커밋 밖의 커밋(사람이 올린 Rust 수정 등)이 있는 PR 은 닫지 않고 새 PR 번호를 글로 남긴다.
4. **CI 통과면 병합** — 사람이 PR 을 보고 병합한다(자동 병합 없음).
5. **CI 실패면 이 저장소에서 Rust 를 고쳐 같은 PR(같은 브랜치)에 올린다.** 사본을 원본과 다르게 고쳐 통과시키지 않는다.

`contracts-sync/` 가 아닌 브랜치의 PR 이 `contracts/`(`README.md`·`SOURCE.json` 제외)를 바꾸면 CI 의 `Contracts copy guard` 단계가 막는다.

## 새 Rust 기능에 fixture 가 먼저 필요할 때

1. openmake_llm 에 fixture PR 을 내고 병합한다(TS 구현이 먼저 그 fixture 를 통과한다).
2. 다음 날 예약 실행을 기다리지 않고 동기화를 손으로 부른다 — Actions 의 `contracts-sync` → Run workflow, 또는
   `gh workflow run contracts-sync.yml -R openmake/openmake_code` (`-f ref=<브랜치|40자 SHA>` 로 원본 ref 를 고를 수 있다. 기본 `main`).
3. 동기화 PR 을 병합한다. 새 fixture 를 Rust 가 아직 따르지 못해 CI 가 깨지면 그 동기화 PR 브랜치에 Rust 변경을 올려 함께 병합한다.
4. 그 위에 Rust 기능 PR 을 낸다.

## 손으로 돌리기

```bash
node tools/contracts-sync.mjs --check                  # 원본 main 과 견주기만 — 다르면 목록을 내고 exit 1
node tools/contracts-sync.mjs [--ref <브랜치|40자 SHA>]  # 사본을 맞추고 SOURCE.json 의 commit·syncedAt 을 고친다
node --test tools/                                     # 스크립트 시험(로컬 임시 git 저장소, 네트워크 없음)
```
