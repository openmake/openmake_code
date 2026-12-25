//! 클라이언트 — 공통 요청 경로와 작업 생성·조회·실행·재개.
//!
//! 시각과 게시된 판을 묻는 것([`ApiClient::server_date`]·[`ApiClient::published_versions`])만 빼고 모든 요청에 `X-API-Key`, body 가 있을 때만 JSON Content-Type. GET·DELETE·승인 결정에는 body 를 붙이지 않는다.

use hyper::header::{DATE, HeaderName, HeaderValue};
use serde::de::DeserializeOwned;
use serde_json::Value;
use url::Url;

use crate::decode::decode;
use crate::endpoints::{Operation, Prepared, build_url, parse_base};
use crate::error::ApiError;
use crate::http::{Outgoing, RawResponse, RequestLimits, Transport};
use crate::secret::ApiKey;
use crate::submission::CreateSubmission;
use crate::types::{
    ActionResult, CreateResult, StepList, SubagentList, SubagentTrace, TaskDetail, TaskList,
};

pub(crate) const API_KEY_HEADER: &str = "x-api-key";
/// 서버의 시각을 묻는 곳 — 로그인하지 않아도 답한다.
pub(crate) const HEALTH: &str = "/api/health";
/// 서버가 게시한 앱의 새 판을 묻는 곳 — 로그인하지 않아도 답한다.
const LATEST: &str = "/api/desktop/latest";
/// 답에서 읽는 블록. `native` 는 이름이 바뀌기 전의 옛 앱이라 보지 않는다.
const PUBLISHED: [&str; 2] = ["macos", "windows"];
pub(crate) const IDEMPOTENCY_HEADER: &str = "idempotency-key";

/// `Send + Sync` — 3.2 가 `Arc<ApiClient>` 로 공유한다. TLS 설정은 생성 때 한 번 만든다.
/// 키를 담으므로 Debug 를 두지 않는다.
pub struct ApiClient {
    base: Url,
    key: ApiKey,
    transport: Transport,
}

impl ApiClient {
    pub fn new(
        server_url: &str,
        key: ApiKey,
        limits: RequestLimits,
    ) -> Result<ApiClient, ApiError> {
        let base = parse_base(server_url)?;
        let transport = Transport::new(limits)?;
        Ok(ApiClient {
            base,
            key,
            transport,
        })
    }

    pub(crate) async fn call<T: DeserializeOwned>(&self, p: Prepared) -> Result<T, ApiError> {
        let url = build_url(&self.base, &p)?;
        let mut headers = Vec::new();
        if let Some(k) = &p.idempotency_key {
            let v = HeaderValue::from_str(k)
                .map_err(|_| ApiError::InvalidInput("제출 키가 올바르지 않습니다"))?;
            headers.push((HeaderName::from_static(IDEMPOTENCY_HEADER), v));
        }
        let json_body = match &p.body {
            Some(b) => Some(
                serde_json::to_vec(b)
                    .map_err(|_| ApiError::InvalidInput("요청 본문을 만들지 못했습니다"))?,
            ),
            None => None,
        };
        decode(
            &self
                .send(p.op.method().as_str(), &url, headers, json_body)
                .await?,
        )
    }

    pub(crate) fn base(&self) -> &Url {
        &self.base
    }

    /// 키를 붙여 보낸다.
    pub(crate) async fn send(
        &self,
        method: &'static str,
        url: &Url,
        mut headers: Vec<(HeaderName, HeaderValue)>,
        json_body: Option<Vec<u8>>,
    ) -> Result<RawResponse, ApiError> {
        let key = HeaderName::from_static(API_KEY_HEADER);
        headers.insert(0, (key, self.key.header_value()));
        self.transport
            .send(Outgoing {
                method,
                url,
                headers,
                json_body,
            })
            .await
    }

    /// 서버의 시각 — 응답의 `Date` 머리말 그대로(RFC 9110, 초까지). 2xx 가 아닌 답은 서버가 아니라 그 앞의 것(프록시, 로그인 화면)이 했을 수 있어 받지
    /// 않는다.
    pub async fn server_date(&self) -> Result<String, ApiError> {
        let url = self.open_url(HEALTH);
        let ask = self.transport.open(Outgoing {
            method: "GET",
            url: &url,
            headers: Vec::new(),
            json_body: None,
        });
        let answer = tokio::time::timeout(self.transport.limits().timeout, ask).await;
        let (res, _driver) = answer.map_err(|_| ApiError::Timeout)??;
        if !res.status().is_success() {
            return Err(ApiError::Decode);
        }
        let date = res.headers().get(DATE).and_then(|v| v.to_str().ok());
        date.map(str::to_owned).ok_or(ApiError::Decode)
    }

    /// 서버가 게시한 앱의 판들 — 온 글 그대로라 꼴은 받는 쪽이 본다.
    pub async fn published_versions(&self) -> Result<Vec<String>, ApiError> {
        let ask = Outgoing {
            method: "GET",
            url: &self.open_url(LATEST),
            headers: Vec::new(),
            json_body: None,
        };
        let data: Value = decode(&self.transport.send(ask).await?)?;
        let version = |os| data.get(os)?.get("version")?.as_str().map(str::to_owned);
        Ok(PUBLISHED.into_iter().filter_map(version).collect())
    }

    /// 로그인하지 않아도 답하는 자리 — 키를 싣지 않고 묻는다.
    fn open_url(&self, path: &str) -> Url {
        let mut url = self.base.clone();
        url.set_path(&format!("{}{path}", self.base.path().trim_end_matches('/')));
        url
    }

    /// 작업 생성 — 실행하지 않는다(execute 는 소비자가 deduplicated·status 를 보고 부른다).
    pub async fn create_task(
        &self,
        submission: &CreateSubmission,
    ) -> Result<CreateResult, ApiError> {
        self.call(req_create_task(submission)).await
    }

    pub async fn get_task(&self, task_id: &str) -> Result<TaskDetail, ApiError> {
        self.call(req_get_task(task_id)).await
    }

    pub async fn execute_task(&self, task_id: &str) -> Result<ActionResult, ApiError> {
        self.call(req_execute(task_id)).await
    }

    /// 이 디바이스의 로컬 작업 목록 — executor=local 고정, deviceId·status 는 준 것만.
    pub async fn list_tasks(
        &self,
        device_id: Option<&str>,
        status: Option<&str>,
    ) -> Result<TaskList, ApiError> {
        self.call(req_list_tasks(device_id, status)).await
    }

    pub async fn list_steps(&self, task_id: &str) -> Result<StepList, ApiError> {
        self.call(req_list_steps(task_id)).await
    }

    pub async fn list_subagents(&self, task_id: &str) -> Result<Vec<SubagentTrace>, ApiError> {
        let r: SubagentList = self.call(req_list_subagents(task_id)).await?;
        Ok(r.traces)
    }

    /// checkpoint 재개 — 가능 여부는 서버가 판정한다(거절 사유는 server_message).
    pub async fn resume_task(&self, task_id: &str) -> Result<ActionResult, ApiError> {
        self.call(req_resume(task_id)).await
    }
}

pub(crate) fn req_create_task(s: &CreateSubmission) -> Prepared {
    let mut p = Prepared::new(Operation::CreateTask).body(s.body().clone());
    p.idempotency_key = Some(s.key().to_owned());
    p
}

pub(crate) fn req_get_task(task_id: &str) -> Prepared {
    Prepared::new(Operation::GetTask).param(task_id)
}

pub(crate) fn req_list_steps(task_id: &str) -> Prepared {
    Prepared::new(Operation::ListSteps).param(task_id)
}

pub(crate) fn req_list_subagents(task_id: &str) -> Prepared {
    Prepared::new(Operation::ListSubagents).param(task_id)
}

pub(crate) fn req_execute(task_id: &str) -> Prepared {
    Prepared::new(Operation::ExecuteTask)
        .param(task_id)
        .body(serde_json::json!({}))
}

pub(crate) fn req_resume(task_id: &str) -> Prepared {
    Prepared::new(Operation::ResumeTask)
        .param(task_id)
        .body(serde_json::json!({}))
}

pub(crate) fn req_list_tasks(device_id: Option<&str>, status: Option<&str>) -> Prepared {
    Prepared::new(Operation::ListTasks)
        .query("executor", Some("local"))
        .query("deviceId", device_id)
        .query("status", status)
}
