//! OpenMake 로컬 브리지 연결부.
//!
//! openmake_llm 의 TS `packages/local-bridge-core` 에 있는 `connection.ts`·`endpoints.ts` 와 헬퍼의 deviceId 계산을 옮긴다. 기준은 TS 의
//! 현재 동작이며, `contracts/conformance/conn-*.json`(openmake_llm 사본) 을 두 구현이 함께 통과해야 한다(`CONN.md`).

pub mod connection;
pub mod constants;
pub mod device_id;
pub mod endpoints;
pub mod find_text;
pub mod frames;
pub mod http_get;
pub mod js_string;
pub mod notice;
pub mod reconnect;
pub mod runtime;
mod session;
pub mod status;
pub mod transport;

pub use device_id::sha256_hex;
