//! 상주 앱의 화면 없는 부분(4-C). Tauri 에 기대지 않아 두 OS 의 `cargo test` 로 다 돈다. 화면 껍데기(`omk-app`)는 [`controller::Shell`] 을
//! 구현하고 [`controller::Handle`] 로 일을 넣기만 한다 — 허용·거부, 다시 연결, 업데이트 같은 판단은 여기서 한다.
//!
//! - [`model`] 상태기계(호스트 세대·폴더·확인 대기), [`controller`] 그것을 돌리는 스레드 하나.
//! - [`host`] 브리지 호스트(`omk-bridge-host`)를 같은 프로세스의 스레드에서 돌린다. [`spawn`] 자식에게 fd 를 넘기지 않는다.
//! - [`dialog`] 확인 창·안내 창 차례와 답의 판정, [`menu`] 트레이 메뉴 모양, [`tasks`] 작업 창, [`notice`] 알림 글.
//! - [`chat`] 대화 창의 상태와 글의 조각, [`code`] 코드의 색.
//! - [`settings`]·[`keys`] 0.7.2(macOS)·Electron 앱(Windows)과 같은 자리의 설정과 OS 보관함, [`migrate`]·[`handoff`] macOS 첫 실행 이전과
//!   업데이트 때의 키 넘겨받기, [`update`]·[`download`] 자체 업데이트, [`l10n`] 화면의 문구.

pub mod agent;
pub mod changed;
pub mod chat;
pub mod code;
#[cfg(windows)]
pub mod com;
pub mod connect;
pub mod controller;
pub mod dialog;
pub mod download;
pub mod files;
#[cfg(target_os = "macos")]
pub mod handoff;
pub mod host;
pub mod identity;
pub mod keys;
pub mod l10n;
pub mod look;
pub mod menu;
#[cfg(target_os = "macos")]
pub mod migrate;
pub mod model;
pub mod notice;
pub mod said;
pub mod sessions;
pub mod settings;
mod signature;
pub mod spawn;
pub mod staging;
pub mod status;
pub mod tasks;
pub mod update;
