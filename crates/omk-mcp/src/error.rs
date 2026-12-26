//! 오류 — 헤더 값·환경 값·주소의 경로는 싣지 않는다. 서버가 준 글이 든 것은 [`McpError::Rpc`]·[`McpError::VersionMismatch`] 뿐이다.

use std::fmt;
use std::io;

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum McpError {
    /// 설정에서 꺼 둔 서버.
    Disabled,
    /// 자식을 띄우지 못했다.
    Spawn(io::ErrorKind),
    /// 설정의 현재 폴더가 폴더가 아니다. 경로 값이다.
    Cwd(String),
    /// 가두지 못해 띄우지 않았다. 까닭에는 설정의 `allow_paths` 가 들어갈 수 있다.
    Sandbox(String),
    /// 접속·TLS·HTTP 연결 실패.
    Network,
    Timeout,
    /// 서버가 연결을 닫았거나 끝났다.
    Closed,
    MessageTooLarge,
    /// 규격에 맞지 않는 응답.
    Protocol(&'static str),
    /// 함께 쓸 수 있는 판이 없다. 서버가 댄 판(신뢰하지 않는 글).
    VersionMismatch(Vec<String>),
    HttpStatus(u16),
    /// 리디렉션은 따르지 않는다.
    Redirect(u16),
    /// 서버가 돌려준 JSON-RPC 오류. `message` 는 신뢰하지 않는 글이다.
    Rpc {
        code: i64,
        message: String,
    },
    /// 서버가 사용자 입력·모델 호출을 되물었다(elicitation·sampling·roots — 지원하지 않는다).
    InputRequired,
    InvalidArguments(&'static str),
    /// 다른 서버의 도구를 넘겼다.
    WrongServer,
}

impl fmt::Display for McpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            McpError::Disabled => f.write_str("설정에서 꺼 둔 MCP 서버입니다"),
            McpError::Spawn(io::ErrorKind::NotFound) => f.write_str(
                "MCP 서버의 프로그램을 찾지 못했습니다 — 설정의 command 와 PATH 를 확인하세요",
            ),
            McpError::Spawn(k) => write!(f, "MCP 서버를 실행하지 못했습니다: {k}"),
            McpError::Cwd(p) => write!(f, "현재 폴더로 쓸 수 없습니다: {p}"),
            McpError::Sandbox(why) => {
                write!(f, "MCP 서버를 격리하지 못해 띄우지 않았습니다: {why}")
            }
            McpError::Network => f.write_str("MCP 서버에 연결하지 못했습니다"),
            McpError::Timeout => f.write_str("MCP 서버가 시간 안에 답하지 않았습니다"),
            McpError::Closed => f.write_str("MCP 서버가 연결을 닫았습니다"),
            McpError::MessageTooLarge => f.write_str("MCP 메시지가 크기 상한을 넘었습니다"),
            McpError::Protocol(what) => write!(f, "MCP 규격에 맞지 않는 응답입니다: {what}"),
            McpError::VersionMismatch(v) => {
                write!(
                    f,
                    "지원하는 MCP 프로토콜 판이 아닙니다(서버: {})",
                    v.join(", ")
                )
            }
            McpError::HttpStatus(s) => write!(f, "MCP 서버가 HTTP {s} 로 답했습니다"),
            McpError::Redirect(s) => {
                write!(
                    f,
                    "MCP 서버가 다른 주소로 보냈습니다(HTTP {s}) — 따르지 않습니다"
                )
            }
            McpError::Rpc { code, message } => write!(f, "MCP 서버 오류 {code}: {message}"),
            McpError::InputRequired => {
                f.write_str("MCP 서버가 추가 입력을 요구했습니다 — 지원하지 않습니다")
            }
            McpError::InvalidArguments(what) => write!(f, "도구 인자가 올바르지 않습니다: {what}"),
            McpError::WrongServer => f.write_str("이 MCP 서버의 도구가 아닙니다"),
        }
    }
}

impl std::error::Error for McpError {}

/// 붙지 못한 까닭.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectError {
    pub error: McpError,
    /// 서버가 표준 오류에 남긴 끝부분 — 설정의 비밀은 가렸다. 신뢰하지 않는 글이고 비어 있을 수 있다. 설정에 없는 비밀은 가리지 못하므로
    /// 사용자에게만 보이고 모델에는 주지 않는다.
    pub stderr: String,
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for ConnectError {}
