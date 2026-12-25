# 라이선스 글 — 패키지에 파일이 없는 크레이트

`tools/licenses.mjs` 는 배포물에 링크되는 크레이트의 라이선스 파일을 그 크레이트의 패키지에서 모은다. crates.io 패키지에 파일을 넣지 않은 크레이트는
그 저장소의 파일을 여기 `<소유자>/<저장소>/` 에 **글자 그대로** 둔다(폴더 이름 = `Cargo.toml` 의 `repository`). 없으면 릴리스가 멈춘다. Linux 판이 정적으로 링크하는 C 쪽도 여기 둔다(`licenses.mjs` 의 `C_PARTS`).

| 폴더 | 가져온 곳 |
|---|---|
| `llvm/llvm-project` | 태그 `llvmorg-23.1.1` 의 `libunwind/LICENSE.TXT`·`compiler-rt/LICENSE.TXT` — Rust 툴체인이 musl 실행 파일에 넣는 `libunwind.a` 와 `crtbegin*.o`·`crtend*.o` |
| `musl` | musl 1.2.5 의 `COPYRIGHT` — Rust 툴체인의 `libc.a` |
| `dropbox/rust-alloc-no-stdlib` | 커밋 `0a81fd6` — `alloc-stdlib` 0.3.0 을 낸 커밋 |
| `hoodie/mac-usernotifications` | 커밋 `5f63a95` — 0.3.1 을 낸 커밋 |
| `madsmtm/objc2` | 커밋 `ee9a7ad` — 저장소에 라이선스 글이 처음 들어간 커밋(`objc2-*`·`block2`·`dispatch2`) |
| `wravery/webview2-rs` | `LICENSE` 는 커밋 `edc2caf`(0.39.1). `WebView2-SDK-*` 는 NuGet `Microsoft.Web.WebView2` 1.0.3800.47 — `webview2-com-sys` 가 그 SDK 의 `WebView2LoaderStatic.lib` 을 실행 파일에 넣는다 |
