//! Cloudflare Worker edge proxy for the stateless evolution-rust MCP server.

use serde_json::{json, Value};
use worker::*;

const PROTOCOL_VERSION: &str = "2026-07-28";

#[event(fetch)]
async fn fetch(mut req: Request, env: Env, _ctx: Context) -> Result<Response> {
    if req.method() == Method::Get {
        return Response::error("Method Not Allowed", 405);
    }
    if req.method() != Method::Post {
        return Response::error("Method Not Allowed", 405);
    }
    if req.path() != "/mcp" && req.path() != "/" {
        return Response::error("Not Found", 404);
    }

    let authorization = match req.headers().get("Authorization")? {
        Some(value) if value.to_ascii_lowercase().starts_with("bearer ") => value,
        _ => return json_error(401, Value::Null, -32600, "missing or invalid bearer token"),
    };
    let raw_token = authorization
        .split_once(' ')
        .map(|(_, token)| token.trim())
        .unwrap_or("");
    if raw_token.is_empty() {
        return json_error(401, Value::Null, -32600, "missing or invalid bearer token");
    }

    let upstream = env
        .var("UPSTREAM_URL")
        .map(|value| value.to_string())
        .unwrap_or_default();
    if upstream.trim().is_empty() {
        return json_error(500, Value::Null, -32603, "UPSTREAM_URL is not configured");
    }
    let service_secret = match env.secret("UPSTREAM_SERVICE_SECRET") {
        Ok(secret) => secret.to_string(),
        Err(_) => env
            .var("UPSTREAM_SERVICE_SECRET")
            .map(|value| value.to_string())
            .unwrap_or_default(),
    };
    if service_secret.trim().is_empty() {
        return json_error(
            500,
            Value::Null,
            -32603,
            "UPSTREAM_SERVICE_SECRET is not configured",
        );
    }

    match validate_token_at_edge(&upstream, &authorization).await {
        Ok(true) => {}
        Ok(false) => {
            return json_error(401, Value::Null, -32600, "missing or invalid bearer token");
        }
        Err(_) => {
            return json_error(502, Value::Null, -32603, "upstream token validation failed");
        }
    }

    let body = req.text().await?;
    let parsed: Value = match serde_json::from_str(&body) {
        Ok(value) => value,
        Err(_) => return json_error(400, Value::Null, -32700, "Parse error"),
    };
    if let Err(message) = enforce_routing_headers(&req, &parsed) {
        let id = parsed.get("id").cloned().unwrap_or(Value::Null);
        return json_error(400, id, -32020, &message);
    }

    forward_mcp(&upstream, &authorization, &service_secret, &req, body).await
}

async fn validate_token_at_edge(upstream: &str, authorization: &str) -> Result<bool> {
    let url = format!("{}/api/me", upstream.trim_end_matches('/'));
    let headers = Headers::new();
    headers.set("Authorization", authorization)?;
    let mut init = RequestInit::new();
    init.with_method(Method::Get).with_headers(headers);
    let request = Request::new_with_init(&url, &init)?;
    let response = Fetch::Request(request).send().await?;
    Ok(response.status_code() == 200)
}

fn enforce_routing_headers(req: &Request, body: &Value) -> std::result::Result<(), String> {
    let method = body.get("method").and_then(Value::as_str).unwrap_or("");
    if method.is_empty() {
        return Err("Header mismatch: JSON-RPC method is required".into());
    }

    let protocol = req
        .headers()
        .get("MCP-Protocol-Version")
        .ok()
        .flatten()
        .unwrap_or_default();
    if method != "initialize" {
        if protocol.is_empty() {
            return Err("Header mismatch: MCP-Protocol-Version is required".into());
        }
        if protocol != PROTOCOL_VERSION {
            return Err(format!(
                "Unsupported protocol version '{protocol}'; supported: {PROTOCOL_VERSION}"
            ));
        }
    }

    let mcp_method = req
        .headers()
        .get("Mcp-Method")
        .ok()
        .flatten()
        .unwrap_or_default();
    if method != "initialize" && mcp_method.is_empty() {
        return Err("Header mismatch: Mcp-Method is required".into());
    }
    if !mcp_method.is_empty() && mcp_method != method {
        return Err(format!(
            "Header mismatch: Mcp-Method header value '{mcp_method}' does not match body value '{method}'"
        ));
    }

    if method == "tools/call" {
        let body_name = body
            .pointer("/params/name")
            .and_then(Value::as_str)
            .unwrap_or("");
        let mcp_name = req
            .headers()
            .get("Mcp-Name")
            .ok()
            .flatten()
            .unwrap_or_default();
        if mcp_name.is_empty() {
            return Err("Header mismatch: Mcp-Name is required".into());
        }
        let decoded_name = decode_header_value(&mcp_name).unwrap_or(mcp_name);
        if decoded_name != body_name {
            return Err(format!(
                "Header mismatch: Mcp-Name header value '{decoded_name}' does not match body value '{body_name}'"
            ));
        }
    }
    Ok(())
}

async fn forward_mcp(
    upstream: &str,
    authorization: &str,
    service_secret: &str,
    incoming: &Request,
    body: String,
) -> Result<Response> {
    let url = format!("{}/mcp", upstream.trim_end_matches('/'));
    let headers = Headers::new();
    headers.set("Authorization", authorization)?;
    headers.set("Content-Type", "application/json")?;
    headers.set("Accept", "application/json, text/event-stream")?;
    headers.set("X-Evolution-Service-Secret", service_secret)?;
    copy_header(incoming, &headers, "MCP-Protocol-Version")?;
    copy_header(incoming, &headers, "Mcp-Method")?;
    copy_header(incoming, &headers, "Mcp-Name")?;

    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(body.into()));
    let request = Request::new_with_init(&url, &init)?;
    let mut upstream_response = Fetch::Request(request).send().await?;
    let status = upstream_response.status_code();
    let text = upstream_response.text().await?;
    let mut response = Response::ok(text)?;
    response = response.with_status(status);
    response
        .headers_mut()
        .set("Content-Type", "application/json")?;
    Ok(response)
}

fn copy_header(incoming: &Request, outgoing: &Headers, name: &str) -> Result<()> {
    if let Some(value) = incoming.headers().get(name)? {
        outgoing.set(name, &value)?;
    }
    Ok(())
}

fn decode_header_value(raw: &str) -> Option<String> {
    let encoded = raw.strip_prefix("=?base64?")?.strip_suffix("?=")?;
    let bytes = decode_base64(encoded)?;
    String::from_utf8(bytes).ok()
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes = input.as_bytes();
    if bytes.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let pad = chunk.iter().filter(|b| **b == b'=').count();
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        let c = if chunk[2] == b'=' { 0 } else { val(chunk[2])? };
        let d = if chunk[3] == b'=' { 0 } else { val(chunk[3])? };
        out.push((a << 2) | (b >> 4));
        if pad < 2 {
            out.push((b << 4) | (c >> 2));
        }
        if pad < 1 {
            out.push((c << 6) | d);
        }
    }
    Some(out)
}

fn json_error(status: u16, id: Value, code: i64, message: &str) -> Result<Response> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    });
    let mut response = Response::from_json(&body)?;
    response = response.with_status(status);
    Ok(response)
}
