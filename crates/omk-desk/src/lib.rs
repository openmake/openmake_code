//! 로컬 에이전트를 붙이는 코드 가운데 터미널도 화면도 모르는 부분 — CLI(`omk-cli`)와 상주 앱이 함께 쓴다.

pub mod agent_config;
pub mod api;
pub mod commands;
pub mod config;
pub mod context;
pub mod desk;
pub mod extensions;
pub mod front;
pub mod insecure_http;
pub mod json_help;
pub mod kits;
pub mod link;
pub mod open_url;
pub mod private_file;
pub mod probe;
pub mod providers;
pub mod received;
pub mod received_mcp;
pub mod server_log;
pub mod sessions;
pub mod text;
pub mod trust;
pub mod unconfined;
pub mod undo_store;
pub mod window;
