//! 폰 화면을 이 PC 의 대화에 잇는 층.
//!
//! - [`relay`]: 서버의 중계에 붙은 소켓 하나. 묶음을 나르기만 하고 읽지 않는다.
//! - [`pair`]: QR 을 띄운 때부터 짝을 저장할 때까지.
//! - [`serve`]: 짝지은 폰을 기다리고, 맺고, 허락의 상태([`omk_remote::Approvals`])와 앱의 이음매([`omk_app_core::controller::Handle`])를 잇는다.
//!
//! 폰에 보이는 것은 이음매가 내주는 것뿐이다. 무엇을 가리고 무엇을 책상에서만 답하게 할지는 여기서 다시 정하지 않는다.
//! 상대의 묶음이 하나라도 어긋나거나, 밀리거나, 떠나면 그 연결의 비밀과 낸 물음을 모두 버린다. 이어 쓰거나 되살리지 않는다.
//!
//! 방의 값, 열쇠, 받은 바이트는 상태에도 오류에도 싣지 않는다.

mod board;
mod net;
mod pair;
mod relay;
mod serve;
mod talk;

pub use net::{Ended, Net, RELAY_PATH, Times};
pub use pair::{Failed, Pairing, Step};
pub use serve::{Paired, Serve, State, Told};
