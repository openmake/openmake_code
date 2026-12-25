# Third-party notices — OpenMake Code

OpenMake Code 실행 파일에 정적으로 링크되는 오픈소스 중 **MPL-2.0** 크레이트의 고지다(MPL-2.0 §3.2(a) — 실행 형태로 배포할 때 소스를 얻는 방법을 알린다). **수정 없이** 그대로 쓴다. 상주 앱 `omk-app`(Tauri 2 — macOS·Windows)에 다음이 들어간다.

| 크레이트 | 판 | 라이선스 | 소스 |
|---|---|---|---|
| `option-ext` 0.2.0 | 0.2.0 | MPL-2.0 | https://crates.io/crates/option-ext/0.2.0 · https://github.com/soc/option-ext |

터미널 CLI(`omk-cli`, 실행 파일 `openmake-code`)에는 MPL-2.0 크레이트가 들어가지 않는다.

MPL-2.0 전문: https://www.mozilla.org/en-US/MPL/2.0/

이 목록은 `crates/omk-app-core/tests/shell_guard.rs` 가 `Cargo.lock` 과 대조한다 — 판을 올리면 함께 고친다. 링크 여부는
`cargo tree -p omk-app -e normal,no-proc-macro --target <대상> --prefix none` 를 두 대상(`aarch64-apple-darwin`·`x86_64-pc-windows-msvc`)에 돌려 판정한다
(`cssparser`·`selectors` 등은 화면을 묻는 빌드 시점 전용이다).
