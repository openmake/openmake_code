//! OpenMake 로컬 브리지 보안 코어.
//!
//! openmake_llm 의 TS `packages/local-bridge-core` 에 있는 판정과 파일 kind 처리를 옮긴다. 기준은 TS 의 현재 동작이며,
//! `contracts/conformance`(openmake_llm 사본) 의 fixture 를 두 구현이 함께 통과해야 한다.

pub mod base64_lenient;
// 로컬 브라우저 — 판정·파일 경계(PR-1.6a). CDP·실행은 PR-1.6b.
pub mod browser;
pub mod closed;
mod console;
pub mod constants;
pub mod core;
pub mod denylist;
pub mod exec;
pub mod exec_cache;
pub mod exec_env;
pub mod exec_path;
mod file_id;
pub mod fs_kinds;
mod git_config_guard;
pub mod git_trust;
mod held_dir;
pub mod js_text;
#[cfg(unix)]
pub mod linux_sandbox;
pub mod msg;
pub mod node_error;
pub mod node_path;
mod open_real;
pub mod pending_exec;
pub mod platform;
pub mod proc;
pub mod realpath;
pub mod request_guard;
pub mod sandbox;
pub mod sandbox_profile;
pub mod scope;
mod scoped_file;
pub mod server_sandbox;
pub mod shown;
pub mod timed_fs;
pub mod turn;
pub mod worktree;
mod worktree_diff;
pub mod worktree_status;
// 읽기 전용 도구 (PR-1.4)
pub mod code_nav;
pub mod diagnostics;
pub mod glob;
pub mod js_regex;
pub mod test_runner;
pub mod tool_env;
pub mod tool_gate;
pub mod tool_output;
mod tsc_files;
