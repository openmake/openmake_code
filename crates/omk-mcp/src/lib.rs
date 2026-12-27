//! MCP(Model Context Protocol) 클라이언트 — 설정에 적힌 외부 도구 서버에 붙어 도구 목록을 읽고 부른다. 범위와 보안 경계는 README.
//!
//! - 띄울 명령·붙을 주소는 [`McpConfig::parse`] 가 만든 [`ServerConfig`] 로만 들어온다. 다른 생성자가 없다.
//! - 부를 도구는 그 서버의 [`Client::list_tools`] 가 검증해 만든 [`Tool`] 로만 들어온다. 모델이 정하는 것은 인자뿐이다.
//! - 서버가 준 글은 신뢰하지 않는 입력이다. 화면에 낼 때는 `omk_bridge_host::visible` 을 거친다.
//!
//! 설정을 거치지 않고 명령을 만들 수 없다:
//! ```compile_fail
//! let s = omk_mcp::LocalServer { command: vec!["sh".to_owned()], environment: Default::default() };
//! ```

mod client;
mod config;
mod error;
mod http;
mod limits;
mod process;
mod protocol;
mod received;
mod rpc;
mod sse;
mod stream;
mod tool;

pub use client::{Client, connect};
pub use config::{
    Broken, ConfigError, LocalServer, McpConfig, RemoteServer, ServerConfig, ServerKind, Timeouts,
};
pub use error::{ConnectError, McpError};
pub use limits::Limits;
pub use process::{Isolation, LaunchContext};
pub use received::{Place, Untrusted, UntrustedServer};
pub use tool::{CallResult, RejectedTool, Tool, ToolList, UntrustedAnnotations};
