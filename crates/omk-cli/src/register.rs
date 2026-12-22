//! 등록 대기 — run·resume 은 **자기 소켓**이 `bridge_ready` 를 받았을 때만 작업을 만든다. 서버 기기 목록은 "그 id 로 누군가 붙어 있다"만
//! 말하므로 쓰지 않는다. 상태는 연결을 시작하기 전부터 받아 두고 처음 나온 결정 상태가 남는다.

use std::time::Duration;

use omk_bridge_conn::status::{Status, StatusCode};
use tokio::sync::watch;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    Ok,
    Conflict,
    /// 인증 사유로 닫힘 — 연결부의 사유 문구.
    Auth(String),
    /// 시간 안에 결정 상태가 없었다 — 마지막으로 받은 서버 오류 문구(기기 상한 등).
    Timeout(Option<String>),
}

#[derive(Default)]
struct State {
    decided: Option<Outcome>,
    server_error: Option<String>,
}

#[derive(Default)]
pub(crate) struct Registration(watch::Sender<State>);

impl Registration {
    /// 연결의 상태 알림을 그대로 넘긴다.
    pub(crate) fn note(&self, s: &Status) {
        self.0.send_modify(|st| {
            if s.code == StatusCode::ServerError
                && let Some(a) = s.arg.as_ref().filter(|a| !a.is_empty())
            {
                st.server_error = Some(a.clone());
            }
            if st.decided.is_none() {
                st.decided = match s.code {
                    StatusCode::Connected => Some(Outcome::Ok),
                    StatusCode::DeviceConflict => Some(Outcome::Conflict),
                    StatusCode::Auth(_) => Some(Outcome::Auth(s.text.clone())),
                    _ => None,
                };
            }
        });
    }

    pub(crate) async fn wait(&self, limit: Duration) -> Outcome {
        let mut rx = self.0.subscribe();
        let decided = tokio::time::timeout(limit, rx.wait_for(|s| s.decided.is_some()))
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|s| s.decided.clone());
        decided.unwrap_or_else(|| Outcome::Timeout(self.0.borrow().server_error.clone()))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use omk_bridge_conn::status::{Status, StatusCode};

    use super::{Outcome, Registration};
    use crate::pending::testing::run;

    fn st(code: StatusCode, arg: Option<&str>) -> Status {
        Status {
            text: format!("{code:?}"),
            code,
            arg: arg.map(str::to_owned),
        }
    }

    #[test]
    fn first_deciding_status_wins_even_before_the_wait() {
        let r = Registration::default();
        r.note(&st(StatusCode::Connecting, None));
        r.note(&st(StatusCode::DeviceConflict, None));
        r.note(&st(StatusCode::Connected, None));
        assert_eq!(run(r.wait(Duration::from_secs(5))), Outcome::Conflict);
    }

    #[test]
    fn undecided_statuses_time_out_with_the_last_server_error() {
        let r = Registration::default();
        r.note(&st(StatusCode::Reconnecting, None));
        assert_eq!(
            run(r.wait(Duration::from_millis(20))),
            Outcome::Timeout(None)
        );
        r.note(&st(StatusCode::ServerError, Some("처음")));
        r.note(&st(StatusCode::ServerError, Some("기기 상한")));
        r.note(&st(StatusCode::Closed, None));
        assert_eq!(
            run(r.wait(Duration::from_millis(20))),
            Outcome::Timeout(Some("기기 상한".into()))
        );
    }

    #[test]
    fn a_status_during_the_wait_ends_it() {
        let r = Registration::default();
        let got = run(async {
            let late = async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                r.note(&st(StatusCode::Connected, None));
            };
            tokio::join!(r.wait(Duration::from_secs(30)), late).0
        });
        assert_eq!(got, Outcome::Ok);
    }
}
