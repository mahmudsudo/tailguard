//! Model Context Protocol server over stdio, so AI agents (Claude, Cursor,
//! trading bots) can call Tailguard as a tool. Newline-delimited JSON-RPC 2.0;
//! stdout carries protocol messages only, logs go to stderr.

use crate::{redact_urls, Report, Tailguard};
use anyhow::Result;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const LATEST: &str = "2025-06-18";
const SUPPORTED: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

fn tools() -> Value {
    json!([
        {
            "name": "check_token",
            "description": "Safety check for a Solana token before trading it. Returns a GO / CAUTION / NO-GO verdict, a 0-100 score, plain-English reasons, pool depth and, if trade_usd is given, the estimated price impact of selling that much. Treat NO-GO as a reason not to trade; it is not financial advice.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mint": { "type": "string", "description": "SPL token mint address (base58, 32-44 characters)" },
                    "trade_usd": { "type": "number", "description": "Optional. Planned trade size in USD, to estimate price impact" }
                },
                "required": ["mint"]
            }
        },
        {
            "name": "check_wallet",
            "description": "Shows how much of a Solana wallet's value sits in CAUTION or NO-GO tokens. Native SOL is not included; unpriced tokens are listed separately.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "owner": { "type": "string", "description": "Wallet address" },
                    "top": { "type": "integer", "description": "How many of the most valuable tokens to check (1-25, default 10)" }
                },
                "required": ["owner"]
            }
        }
    ])
}

fn ok(id: Value, result: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
}

fn error(id: Value, code: i32, message: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }).to_string()
}

fn tool_result(texts: Vec<String>, is_error: bool) -> Value {
    json!({
        "content": texts.into_iter().map(|t| json!({ "type": "text", "text": t })).collect::<Vec<_>>(),
        "isError": is_error
    })
}

fn summary(r: &Report) -> String {
    let mut s = format!(
        "{} {}/100. {}",
        r.assessment.verdict, r.assessment.score, r.headline
    );
    let mut top: Vec<_> = r.assessment.reasons.iter().collect();
    top.sort_by(|a, b| b.penalty.cmp(&a.penalty));
    if !top.is_empty() {
        let list: Vec<&str> = top.iter().take(3).map(|x| x.message.as_str()).collect();
        s.push_str(&format!(" Main concerns: {}.", list.join("; ")));
    }
    if let Some(t) = &r.trade {
        s.push_str(&format!(" {}", t.summary));
    }
    if !r.warnings.is_empty() {
        s.push_str(" Some data could not be loaded, so the score may be less reliable.");
    }
    s
}

async fn call_tool(tg: &Tailguard, params: &Value) -> Result<Value, (i32, String)> {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
    let fail = |msg: String| Ok(tool_result(vec![redact_urls(&msg)], true));
    match name {
        "check_token" => {
            let Some(mint) = args.get("mint").and_then(Value::as_str) else {
                return fail("missing required argument: mint".into());
            };
            let trade = match args.get("trade_usd") {
                None | Some(Value::Null) => None,
                Some(v) => match v.as_f64() {
                    Some(n) => Some(n),
                    None => return fail("trade_usd must be a number".into()),
                },
            };
            match tg.check_with_trade(mint, trade).await {
                Ok(r) => {
                    let json = serde_json::to_string(&r).unwrap_or_default();
                    Ok(tool_result(vec![summary(&r), json], false))
                }
                Err(e) => fail(format!("{e:#}")),
            }
        }
        "check_wallet" => {
            let Some(owner) = args.get("owner").and_then(Value::as_str) else {
                return fail("missing required argument: owner".into());
            };
            let top = args
                .get("top")
                .and_then(Value::as_u64)
                .unwrap_or(10)
                .clamp(1, 25) as usize;
            match tg.wallet_exposure(owner, top).await {
                Ok(x) => Ok(tool_result(
                    vec![serde_json::to_string(&x).unwrap_or_default()],
                    false,
                )),
                Err(e) => fail(format!("{e:#}")),
            }
        }
        other => Err((-32602, format!("unknown tool: {other}"))),
    }
}

/// Handles one JSON-RPC message. Returns the reply line, or `None` for
/// notifications and client replies (which get no response).
pub async fn handle(tg: &Tailguard, line: &str) -> Option<String> {
    let msg: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(_) => return Some(error(Value::Null, -32700, "Parse error")),
    };
    if !msg.is_object() {
        return Some(error(Value::Null, -32600, "Invalid Request (batches are not supported)"));
    }
    let method = msg.get("method").and_then(Value::as_str)?;
    let id = msg.get("id").cloned()?; // no id: a notification, nothing to answer
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    Some(match method {
        "initialize" => {
            let wanted = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
            let version = if SUPPORTED.contains(&wanted) { wanted } else { LATEST };
            ok(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "tailguard", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": "Call check_token before buying or swapping a long-tail Solana token. NO-GO means avoid. Verdicts come from public data and simple rules and are not financial advice."
                }),
            )
        }
        "ping" => ok(id, json!({})),
        "tools/list" => ok(id, json!({ "tools": tools() })),
        "tools/call" => match call_tool(tg, &params).await {
            Ok(result) => ok(id, result),
            Err((code, message)) => error(id, code, &message),
        },
        _ => error(id, -32601, "Method not found"),
    })
}

pub async fn serve_stdio(tg: &Tailguard) -> Result<()> {
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut out = tokio::io::stdout();
    while let Some(line) = lines.next_line().await? {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(reply) = handle(tg, line).await {
            out.write_all(reply.as_bytes()).await?;
            out.write_all(b"\n").await?;
            out.flush().await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;

    fn tg() -> Tailguard {
        Tailguard::new("http://127.0.0.1:1".into(), None, crate::coingecko::Tier::Public).with_demo(true)
    }

    async fn call(line: &str) -> Value {
        serde_json::from_str(&handle(&tg(), line).await.expect("a reply")).unwrap()
    }

    #[tokio::test]
    async fn initialize_negotiates_the_version() {
        let r = call(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#).await;
        assert_eq!(r["id"], 1);
        assert_eq!(r["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(r["result"]["serverInfo"]["name"], "tailguard");
        assert!(r["result"]["capabilities"]["tools"].is_object());
        let r = call(r#"{"jsonrpc":"2.0","id":"a","method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#).await;
        assert_eq!(r["id"], "a");
        assert_eq!(r["result"]["protocolVersion"], LATEST);
    }

    #[tokio::test]
    async fn notifications_and_client_replies_get_no_response() {
        assert!(handle(&tg(), r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).await.is_none());
        assert!(handle(&tg(), r#"{"jsonrpc":"2.0","id":3,"result":{}}"#).await.is_none());
    }

    #[tokio::test]
    async fn lists_both_tools_with_schemas() {
        let r = call(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#).await;
        let names: Vec<&str> = r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["check_token", "check_wallet"]);
        assert_eq!(r["result"]["tools"][0]["inputSchema"]["required"][0], "mint");
    }

    #[tokio::test]
    async fn check_token_returns_summary_and_json() {
        let line = json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"check_token","arguments":{"mint":demo::RISKY,"trade_usd":500.0}}}).to_string();
        let r = call(&line).await;
        assert_eq!(r["result"]["isError"], false);
        let summary = r["result"]["content"][0]["text"].as_str().unwrap();
        assert!(summary.starts_with("NO-GO "), "{summary}");
        assert!(summary.contains("Selling $500"), "{summary}");
        let report: Value = serde_json::from_str(r["result"]["content"][1]["text"].as_str().unwrap()).unwrap();
        assert_eq!(report["verdict"], "no_go");
        assert!(report["trade"]["slippage_pct"].as_f64().unwrap() > 10.0);
    }

    #[tokio::test]
    async fn tool_failures_are_results_not_protocol_errors() {
        let bad = json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"check_token","arguments":{"mint":"nope"}}}).to_string();
        let r = call(&bad).await;
        assert_eq!(r["result"]["isError"], true);
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("does not look like"));
        let missing = json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"check_token","arguments":{}}}).to_string();
        assert_eq!(call(&missing).await["result"]["isError"], true);
        let neg = json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"check_token","arguments":{"mint":demo::SAFE,"trade_usd":-1}}}).to_string();
        assert_eq!(call(&neg).await["result"]["isError"], true);
        let text = json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"check_token","arguments":{"mint":demo::SAFE,"trade_usd":"lots"}}}).to_string();
        assert_eq!(call(&text).await["result"]["isError"], true);
    }

    #[tokio::test]
    async fn wallet_tool_works_and_unknown_things_are_errors() {
        let line = json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"check_wallet","arguments":{"owner":demo::WALLET,"top":3}}}).to_string();
        let r = call(&line).await;
        assert_eq!(r["result"]["isError"], false);
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("risky_pct"));
        let unknown = call(r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"nope"}}"#).await;
        assert_eq!(unknown["error"]["code"], -32602);
        let method = call(r#"{"jsonrpc":"2.0","id":11,"method":"resources/list"}"#).await;
        assert_eq!(method["error"]["code"], -32601);
        assert_eq!(call(r#"{"jsonrpc":"2.0","id":12,"method":"ping"}"#).await["result"], json!({}));
    }

    #[tokio::test]
    async fn garbage_and_batches_get_protocol_errors() {
        let r = call("not json").await;
        assert_eq!(r["error"]["code"], -32700);
        assert!(r["id"].is_null());
        assert_eq!(call("[1,2]").await["error"]["code"], -32600);
    }
}
