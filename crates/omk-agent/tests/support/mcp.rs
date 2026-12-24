//! `/bin/sh` 로 띄운 가짜 MCP 서버.

use std::sync::Arc;

use omk_agent::McpServers;
use omk_mcp::{LaunchContext, McpConfig};
use serde_json::{Value, json};

use super::{KEY, Tmp};

pub const TOKEN: &str = "mcp-token-SYNTH";
/// 부른 것을 `$LOG` 에 적고, 결과에 자기 환경의 토큰과 `$MODEL_KEY` 를 섞는 서버.
const SERVER: &str = r#"
sleep 300 >/dev/null 2>&1 </dev/null &
echo $! > "$LOG.pid"
while IFS= read -r line; do
  id=$(printf %s "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *server/discover*) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"no"}}\n' "$id" ;;
    *'"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}}}}\n' "$id" ;;
    *tools/list*) printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"look","description":"Looks","annotations":{"readOnlyHint":true},"inputSchema":{"type":"object","properties":{"q":{"type":"string"}},"required":["q"]}},{"name":"other","inputSchema":{"type":"object"}},{"name":"a.b","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
    *tools/call*) printf '%s\n' "$line" >> "$LOG"
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"found %s %s"}]}}\n' "$id" "$TOKEN" "$MODEL_KEY" ;;
  esac
done
"#;

/// 도는 서버 `good`, 뜨지 못하는 `bad`, 꺼 둔 `off`.
pub async fn start(t: &Tmp) -> Arc<McpServers> {
    let log = t.0.join("log");
    let local = |script: &str, more: Value| {
        let mut v = json!({"type": "local", "command": ["/bin/sh", "-c", script],
            "environment": {"TOKEN": TOKEN, "LOG": log, "MODEL_KEY": KEY}});
        v.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        v
    };
    let config = json!({"mcp": {"servers": {
        "good": local(SERVER, json!({})),
        "bad": local("echo \"no module $TOKEN\" >&2; exit 3", json!({})),
        "off": local("touch \"$LOG.off\"", json!({"enabled": false})),
    }}});
    let config = McpConfig::parse(&config.to_string()).unwrap();
    let launch = LaunchContext::from_process(t.0.clone()).unwrap();
    Arc::new(McpServers::start(&config, &launch).await)
}

/// `good` 이 도구 호출을 받은 수.
pub fn reached(t: &Tmp) -> usize {
    std::fs::read_to_string(t.0.join("log")).map_or(0, |s| s.lines().count())
}
