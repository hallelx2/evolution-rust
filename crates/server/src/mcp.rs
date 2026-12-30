//! Stateless MCP `2026-07-28` JSON-RPC over HTTP POST at `/mcp`.

use std::collections::HashSet;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use evolution_core::{
    AuthContext, CalendarSlotId, CampaignId, CoreError, InboundFilter, InstanceId, Message,
    MessageKey, Outgoing, Presence, SendTextRequest, StagedSendStatus, TenantId,
};
use serde_json::{json, Map, Value};

use crate::actions;
use crate::error::ApiError;
use crate::outreach_routes::{
    self, AddRecipientsInput, CreateCampaignInput, DraftCalendarInput, DraftSequenceInput,
    PlanCalendarInput, RescheduleInput,
};
use crate::AppState;

const PROTOCOL_VERSION: &str = "2026-07-28";
const SERVER_NAME: &str = "evolution-rust";
const SERVER_VERSION: &str = "0.1.0";
const HEADER_MISMATCH: i64 = -32020;
const UNSUPPORTED_PROTOCOL: i64 = -32022;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/mcp", post(handle_mcp))
        .route("/mcp/", post(handle_mcp))
}

async fn handle_mcp(
    State(state): State<AppState>,
    headers: HeaderMap,
    auth: AuthContext,
    body: Bytes,
) -> Response {
    if let Err(response) = enforce_service_secret(&state, &headers) {
        return response;
    }
    if let Err(response) = validate_origin(&headers) {
        return response;
    }

    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => {
            return json_rpc_http(
                StatusCode::BAD_REQUEST,
                rpc_error(Value::Null, -32700, "Parse error"),
            );
        }
    };

    if parsed.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return json_rpc_http(
            StatusCode::BAD_REQUEST,
            rpc_error(
                parsed.get("id").cloned().unwrap_or(Value::Null),
                -32600,
                "Invalid Request",
            ),
        );
    }

    let id = parsed.get("id").cloned();
    let method = parsed.get("method").and_then(Value::as_str).unwrap_or("");
    if method.is_empty() {
        return json_rpc_http(
            StatusCode::BAD_REQUEST,
            rpc_error(id.unwrap_or(Value::Null), -32600, "Invalid Request"),
        );
    }

    // Notifications have no id; accept and return 202 with an empty body.
    if id.is_none() {
        return StatusCode::ACCEPTED.into_response();
    }
    let id = id.unwrap_or(Value::Null);

    if let Err(error) = validate_protocol_and_headers(&headers, &parsed, method) {
        let status = if error.code == -32601 {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::BAD_REQUEST
        };
        return json_rpc_http(status, rpc_error(id, error.code, &error.message));
    }

    match dispatch(&state, &auth, method, parsed.get("params")).await {
        Ok(result) => json_rpc_http(StatusCode::OK, rpc_result(id, result)),
        Err(RpcFail::Http { status, body }) => json_rpc_http(status, with_id(body, id)),
        Err(RpcFail::Rpc { code, message }) => {
            let status = if code == -32601 {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::OK
            };
            json_rpc_http(status, rpc_error(id, code, &message))
        }
    }
}

fn enforce_service_secret(state: &AppState, headers: &HeaderMap) -> Result<(), Response> {
    let Some(expected) = state.mcp_service_secret.as_deref() else {
        return Ok(());
    };
    let presented = header_value(headers, "x-evolution-service-secret").unwrap_or("");
    if presented != expected {
        return Err(ApiError::unauthorized().into_response());
    }
    Ok(())
}

fn validate_origin(headers: &HeaderMap) -> Result<(), Response> {
    let Some(origin) = header_value(headers, "origin") else {
        return Ok(());
    };
    if origin_allowed(origin, header_value(headers, "host")) {
        Ok(())
    } else {
        Err(json_rpc_http(
            StatusCode::FORBIDDEN,
            rpc_error(Value::Null, -32600, "invalid Origin"),
        ))
    }
}

fn origin_allowed(origin: &str, host: Option<&str>) -> bool {
    let lowered = origin.to_ascii_lowercase();
    if lowered.starts_with("http://127.0.0.1")
        || lowered.starts_with("https://127.0.0.1")
        || lowered.starts_with("http://localhost")
        || lowered.starts_with("https://localhost")
        || lowered.starts_with("http://[::1]")
        || lowered.starts_with("https://[::1]")
    {
        return true;
    }
    if let Some(host) = host {
        let host = host.to_ascii_lowercase();
        return lowered == format!("http://{host}") || lowered == format!("https://{host}");
    }
    false
}

struct HeaderError {
    code: i64,
    message: String,
}

fn validate_protocol_and_headers(
    headers: &HeaderMap,
    body: &Value,
    method: &str,
) -> Result<(), HeaderError> {
    let protocol_header = header_value(headers, "mcp-protocol-version");
    let meta_version = body
        .pointer("/params/_meta/io.modelcontextprotocol~1protocolVersion")
        .and_then(Value::as_str);

    if method == "initialize" && protocol_header.is_none() {
        return Ok(());
    }

    let Some(protocol_header) = protocol_header else {
        return Err(HeaderError {
            code: HEADER_MISMATCH,
            message: "Header mismatch: MCP-Protocol-Version is required".into(),
        });
    };

    if let Some(meta_version) = meta_version {
        if meta_version != protocol_header {
            return Err(HeaderError {
                code: HEADER_MISMATCH,
                message: format!(
                    "Header mismatch: MCP-Protocol-Version header value '{protocol_header}' does not match body value '{meta_version}'"
                ),
            });
        }
    }

    if protocol_header != PROTOCOL_VERSION && method != "initialize" {
        return Err(HeaderError {
            code: UNSUPPORTED_PROTOCOL,
            message: format!(
                "Unsupported protocol version '{protocol_header}'; supported: {PROTOCOL_VERSION}"
            ),
        });
    }

    let Some(mcp_method) = header_value(headers, "mcp-method") else {
        return Err(HeaderError {
            code: HEADER_MISMATCH,
            message: "Header mismatch: Mcp-Method is required".into(),
        });
    };
    if mcp_method != method {
        return Err(HeaderError {
            code: HEADER_MISMATCH,
            message: format!(
                "Header mismatch: Mcp-Method header value '{mcp_method}' does not match body value '{method}'"
            ),
        });
    }

    if method == "tools/call" {
        let body_name = body
            .pointer("/params/name")
            .and_then(Value::as_str)
            .unwrap_or("");
        let Some(mcp_name_raw) = header_value(headers, "mcp-name") else {
            return Err(HeaderError {
                code: HEADER_MISMATCH,
                message: "Header mismatch: Mcp-Name is required".into(),
            });
        };
        let mcp_name = decode_header_value(mcp_name_raw).map_err(|_| HeaderError {
            code: HEADER_MISMATCH,
            message: "Header mismatch: Mcp-Name is malformed".into(),
        })?;
        if mcp_name != body_name {
            return Err(HeaderError {
                code: HEADER_MISMATCH,
                message: format!(
                    "Header mismatch: Mcp-Name header value '{mcp_name}' does not match body value '{body_name}'"
                ),
            });
        }
    }

    Ok(())
}

async fn dispatch(
    state: &AppState,
    auth: &AuthContext,
    method: &str,
    params: Option<&Value>,
) -> Result<Value, RpcFail> {
    match method {
        "server/discover" => Ok(discover_result()),
        "initialize" => Ok(initialize_result(params)),
        "tools/list" => Ok(tools_list_result()),
        "tools/call" => tools_call(state, auth, params).await,
        _ => Err(RpcFail::Rpc {
            code: -32601,
            message: format!("Method not found: {method}"),
        }),
    }
}

fn discover_result() -> Value {
    json!({
        "resultType": "complete",
        "supportedVersions": [PROTOCOL_VERSION],
        "capabilities": { "tools": {} },
        "_meta": {
            "io.modelcontextprotocol/serverInfo": {
                "name": SERVER_NAME,
                "version": SERVER_VERSION
            }
        },
        "instructions": "Tenant-scoped WhatsApp fleet and inbox tools. Outbound sends are draft-gated unless the instance has an explicit auto-send policy.",
        "ttlMs": 3_600_000,
        "cacheScope": "private"
    })
}

fn initialize_result(params: Option<&Value>) -> Value {
    let _ = params;
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION },
        "instructions": "Tenant-scoped WhatsApp fleet and inbox tools. Prefer server/discover on protocol 2026-07-28."
    })
}

fn tools_list_result() -> Value {
    json!({
        "resultType": "complete",
        "tools": tool_definitions(),
        "ttlMs": 300_000,
        "cacheScope": "private"
    })
}

fn tool_definitions() -> Vec<Value> {
    let mut tools = vec![
        tool(
            "get_thread_context",
            "Return recent messages and contact notes for a thread on an owned instance.",
            json!({
                "type": "object",
                "properties": {
                    "instance_id": { "type": "string", "description": "WhatsApp instance UUID" },
                    "chat_id": { "type": "string", "description": "Thread remote JID" },
                    "limit": { "type": "integer", "description": "Max messages to return", "minimum": 1 }
                },
                "required": ["instance_id", "chat_id"],
                "additionalProperties": false
            }),
        ),
        tool(
            "instance_health",
            "Return connection health for an owned WhatsApp instance.",
            json!({
                "type": "object",
                "properties": {
                    "instance_id": { "type": "string", "description": "WhatsApp instance UUID" }
                },
                "required": ["instance_id"],
                "additionalProperties": false
            }),
        ),
        tool(
            "list_instances",
            "List WhatsApp instances visible to the authenticated tenant or overseer scope.",
            json!({
                "type": "object",
                "properties": {
                    "tenant_id": { "type": "string", "description": "Optional tenant filter for overseer tokens" }
                },
                "additionalProperties": false
            }),
        ),
        tool(
            "list_threads",
            "List inbox threads for an owned WhatsApp instance.",
            json!({
                "type": "object",
                "properties": {
                    "instance_id": { "type": "string", "description": "WhatsApp instance UUID" }
                },
                "required": ["instance_id"],
                "additionalProperties": false
            }),
        ),
        tool(
            "search_messages",
            "Search message text on an owned WhatsApp instance.",
            json!({
                "type": "object",
                "properties": {
                    "instance_id": { "type": "string", "description": "WhatsApp instance UUID" },
                    "query": { "type": "string", "description": "Case-insensitive substring to match" },
                    "chat_id": { "type": "string", "description": "Optional thread remote JID" }
                },
                "required": ["instance_id", "query"],
                "additionalProperties": false
            }),
        ),
        tool(
            "stage_send",
            "Stage an outbound WhatsApp text. Default behavior writes a draft for human approval and never fires a live send unless the instance has an explicit auto-send policy.",
            json!({
                "type": "object",
                "properties": {
                    "instance_id": { "type": "string", "description": "WhatsApp instance UUID" },
                    "to": { "type": "string", "description": "Recipient phone number or JID" },
                    "text": { "type": "string", "description": "Message body" }
                },
                "required": ["instance_id", "to", "text"],
                "additionalProperties": false
            }),
        ),
        tool(
            "send_message",
            "Send or change something in a chat at once. Administrators only, and only on an instance with an explicit auto-send policy; otherwise use stage_send. `action.type` is text, reply, media, location, contact, poll, reaction, edit or delete.",
            json!({
                "type": "object",
                "properties": {
                    "instance_id": { "type": "string", "description": "WhatsApp instance UUID" },
                    "to": { "type": "string", "description": "Recipient phone number or chat id" },
                    "action": {
                        "type": "object",
                        "description": "text: {text}. reply: {text, to:{id,from_me,participant}, quoted_text}. media: {kind: image|video|audio|voice|document|sticker, mimetype, data (base64), caption, file_name}. location: {latitude, longitude, name, address}. contact: {name, phone}. poll: {question, options, choices}. reaction: {message:{id,from_me,participant}, emoji}. edit: {message_id, text}. delete: {message:{id,from_me,participant}}.",
                        "properties": {
                            "type": {
                                "type": "string",
                                "enum": ["text", "reply", "media", "location", "contact", "poll", "reaction", "edit", "delete"]
                            }
                        },
                        "required": ["type"]
                    }
                },
                "required": ["instance_id", "to", "action"],
                "additionalProperties": false
            }),
        ),
        tool(
            "mark_read",
            "Mark messages in a chat as read. Administrators only.",
            json!({
                "type": "object",
                "properties": {
                    "instance_id": { "type": "string", "description": "WhatsApp instance UUID" },
                    "chat_id": { "type": "string", "description": "Phone number or chat id" },
                    "messages": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 100,
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "from_me": { "type": "boolean" },
                                "participant": { "type": "string", "description": "Author, needed in groups" }
                            },
                            "required": ["id"]
                        }
                    }
                },
                "required": ["instance_id", "chat_id", "messages"],
                "additionalProperties": false
            }),
        ),
        tool(
            "set_presence",
            "Show or stop the typing or recording indicator in a chat. Administrators only.",
            json!({
                "type": "object",
                "properties": {
                    "instance_id": { "type": "string", "description": "WhatsApp instance UUID" },
                    "chat_id": { "type": "string", "description": "Phone number or chat id" },
                    "presence": { "type": "string", "enum": ["typing", "recording", "paused"] }
                },
                "required": ["instance_id", "chat_id", "presence"],
                "additionalProperties": false
            }),
        ),
        tool(
            "check_numbers",
            "Check which phone numbers are on WhatsApp. Administrators only.",
            json!({
                "type": "object",
                "properties": {
                    "instance_id": { "type": "string", "description": "WhatsApp instance UUID" },
                    "numbers": { "type": "array", "minItems": 1, "maxItems": 50, "items": { "type": "string" } }
                },
                "required": ["instance_id", "numbers"],
                "additionalProperties": false
            }),
        ),
        tool(
            "list_groups",
            "List the WhatsApp groups an owned instance is in.",
            json!({
                "type": "object",
                "properties": {
                    "instance_id": { "type": "string", "description": "WhatsApp instance UUID" }
                },
                "required": ["instance_id"],
                "additionalProperties": false
            }),
        ),
        tool(
            "upsert_contact_notes",
            "Create or replace operator notes for a contact on an owned instance.",
            json!({
                "type": "object",
                "properties": {
                    "instance_id": { "type": "string", "description": "WhatsApp instance UUID" },
                    "contact_jid": { "type": "string", "description": "Contact remote JID" },
                    "notes": { "type": "string", "description": "Note body" }
                },
                "required": ["instance_id", "contact_jid", "notes"],
                "additionalProperties": false
            }),
        ),
        tool(
            "add_recipients",
            "Add recipient phone numbers or JIDs to a draft campaign in the authenticated tenant scope.",
            json!({
                "type": "object",
                "properties": {
                    "campaign_id": { "type": "string", "description": "Campaign UUID" },
                    "recipients": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Recipient phone numbers or JIDs"
                    }
                },
                "required": ["campaign_id", "recipients"],
                "additionalProperties": false
            }),
        ),
        tool(
            "create_campaign",
            "Create a draft outreach campaign bound to an owned WhatsApp instance.",
            json!({
                "type": "object",
                "properties": {
                    "instance_id": { "type": "string", "description": "WhatsApp instance UUID" },
                    "name": { "type": "string", "description": "Campaign name" },
                    "tenant_id": { "type": "string", "description": "Required for overseer tokens" }
                },
                "required": ["instance_id", "name"],
                "additionalProperties": false
            }),
        ),
        tool(
            "draft_calendar_item",
            "Draft the outbound body for a planned calendar slot.",
            json!({
                "type": "object",
                "properties": {
                    "slot_id": { "type": "string", "description": "Calendar slot UUID" },
                    "body": { "type": "string", "description": "Draft message body" }
                },
                "required": ["slot_id", "body"],
                "additionalProperties": false
            }),
        ),
        tool(
            "draft_sequence",
            "Replace the draft message sequence for a campaign that is still in draft.",
            json!({
                "type": "object",
                "properties": {
                    "campaign_id": { "type": "string", "description": "Campaign UUID" },
                    "steps": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "body": { "type": "string" },
                                "delay_secs": { "type": "integer" }
                            },
                            "required": ["body"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["campaign_id", "steps"],
                "additionalProperties": false
            }),
        ),
        tool(
            "get_calendar",
            "List content-calendar slots visible to the authenticated tenant or overseer scope.",
            json!({
                "type": "object",
                "properties": {
                    "tenant_id": { "type": "string", "description": "Optional tenant filter for overseer tokens" },
                    "from": { "type": "string", "description": "Inclusive RFC3339 lower bound" },
                    "to": { "type": "string", "description": "Inclusive RFC3339 upper bound" }
                },
                "additionalProperties": false
            }),
        ),
        tool(
            "pause_campaign",
            "Pause a sending campaign in the authenticated tenant scope.",
            json!({
                "type": "object",
                "properties": {
                    "campaign_id": { "type": "string", "description": "Campaign UUID" }
                },
                "required": ["campaign_id"],
                "additionalProperties": false
            }),
        ),
        tool(
            "plan_calendar_slots",
            "Plan one or more content-calendar slots for an owned instance.",
            json!({
                "type": "object",
                "properties": {
                    "tenant_id": { "type": "string", "description": "Required for overseer tokens" },
                    "slots": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "instance_id": { "type": "string" },
                                "recipient": { "type": "string" },
                                "title": { "type": "string" },
                                "scheduled_at": { "type": "string" }
                            },
                            "required": ["instance_id", "recipient", "title", "scheduled_at"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["slots"],
                "additionalProperties": false
            }),
        ),
        tool(
            "reschedule_slot",
            "Move a calendar slot that has not been queued or sent.",
            json!({
                "type": "object",
                "properties": {
                    "slot_id": { "type": "string", "description": "Calendar slot UUID" },
                    "scheduled_at": { "type": "string", "description": "New RFC3339 send time" }
                },
                "required": ["slot_id", "scheduled_at"],
                "additionalProperties": false
            }),
        ),
        tool(
            "submit_campaign_for_approval",
            "Submit a draft campaign for human approval after recipients and a sequence exist.",
            json!({
                "type": "object",
                "properties": {
                    "campaign_id": { "type": "string", "description": "Campaign UUID" }
                },
                "required": ["campaign_id"],
                "additionalProperties": false
            }),
        ),
    ];
    tools.sort_by(|a, b| {
        a.get("name")
            .and_then(Value::as_str)
            .cmp(&b.get("name").and_then(Value::as_str))
    });
    tools
}

fn tool(name: &str, description: &str, input_schema: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": input_schema
    })
}

async fn tools_call(
    state: &AppState,
    auth: &AuthContext,
    params: Option<&Value>,
) -> Result<Value, RpcFail> {
    let params = params.ok_or_else(|| RpcFail::Rpc {
        code: -32602,
        message: "Invalid params: tools/call requires params".into(),
    })?;
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcFail::Rpc {
            code: -32602,
            message: "Invalid params: tool name is required".into(),
        })?;
    let empty_arguments = Value::Object(Map::new());
    let arguments = params.get("arguments").unwrap_or(&empty_arguments);

    match name {
        "list_instances" => tool_list_instances(state, auth, arguments).await,
        "instance_health" => tool_instance_health(state, auth, arguments).await,
        "list_threads" => tool_list_threads(state, auth, arguments).await,
        "get_thread_context" => tool_get_thread_context(state, auth, arguments).await,
        "search_messages" => tool_search_messages(state, auth, arguments).await,
        "upsert_contact_notes" => tool_upsert_contact_notes(state, auth, arguments).await,
        "stage_send" => tool_stage_send(state, auth, arguments).await,
        "send_message" => tool_send_message(state, auth, arguments).await,
        "mark_read" => tool_mark_read(state, auth, arguments).await,
        "set_presence" => tool_set_presence(state, auth, arguments).await,
        "check_numbers" => tool_check_numbers(state, auth, arguments).await,
        "list_groups" => tool_list_groups(state, auth, arguments).await,
        "create_campaign" => tool_create_campaign(state, auth, arguments).await,
        "add_recipients" => tool_add_recipients(state, auth, arguments).await,
        "draft_sequence" => tool_draft_sequence(state, auth, arguments).await,
        "submit_campaign_for_approval" => {
            tool_submit_campaign_for_approval(state, auth, arguments).await
        }
        "pause_campaign" => tool_pause_campaign(state, auth, arguments).await,
        "plan_calendar_slots" => tool_plan_calendar_slots(state, auth, arguments).await,
        "draft_calendar_item" => tool_draft_calendar_item(state, auth, arguments).await,
        "reschedule_slot" => tool_reschedule_slot(state, auth, arguments).await,
        "get_calendar" => tool_get_calendar(state, auth, arguments).await,
        other => Err(RpcFail::Rpc {
            code: -32602,
            message: format!("Unknown tool: {other}"),
        }),
    }
}

async fn tool_list_instances(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<Value, RpcFail> {
    let tenant_id = optional_tenant_id(arguments)?;
    match state.store.list_instances(auth.scope, tenant_id).await {
        Ok(instances) => Ok(tool_ok(json!({ "instances": instances }))),
        Err(err) => core_to_tool(err),
    }
}

async fn tool_instance_health(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<Value, RpcFail> {
    let instance = resolve_owned_instance(state, auth, arguments).await?;
    match state.engine.instance_status(&instance.engine_name).await {
        Ok(status) => Ok(tool_ok(json!({
            "instance_id": instance.id,
            "name": instance.name,
            "engine_name": instance.engine_name,
            "status": status
        }))),
        Err(err) => Ok(tool_err(format!("engine error: {err}"))),
    }
}

async fn tool_list_threads(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<Value, RpcFail> {
    let instance = resolve_owned_instance(state, auth, arguments).await?;
    match state.engine.list_chats(&instance.engine_name).await {
        Ok(threads) => Ok(tool_ok(json!({
            "instance_id": instance.id,
            "threads": threads
        }))),
        Err(err) => Ok(tool_err(format!("engine error: {err}"))),
    }
}

async fn tool_get_thread_context(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<Value, RpcFail> {
    let instance = resolve_owned_instance(state, auth, arguments).await?;
    let chat_id = required_str(arguments, "chat_id")?;
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 200) as usize;
    let messages = match state
        .engine
        .get_messages(&instance.engine_name, chat_id)
        .await
    {
        Ok(messages) => messages,
        Err(err) => return Ok(tool_err(format!("engine error: {err}"))),
    };
    let notes = match state
        .store
        .get_contact_notes(auth.scope, instance.id, chat_id)
        .await
    {
        Ok(notes) => notes,
        Err(err) => return core_to_tool(err),
    };
    let start = messages.len().saturating_sub(limit);
    Ok(tool_ok(json!({
        "instance_id": instance.id,
        "chat_id": chat_id,
        "messages": &messages[start..],
        "notes": notes
    })))
}

async fn tool_search_messages(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<Value, RpcFail> {
    let instance = resolve_owned_instance(state, auth, arguments).await?;
    let query = required_str(arguments, "query")?.trim();
    if query.is_empty() {
        return Ok(tool_err("query is required"));
    }
    let chat_filter = arguments.get("chat_id").and_then(Value::as_str);
    // The engine forgets on a restart, the store does not, and only the engine
    // knows what was sent from here.
    let stored = state
        .store
        .list_inbound_messages(
            auth.scope,
            &InboundFilter {
                instance_id: Some(instance.id),
                chat_id: chat_filter.map(str::to_string),
                search: Some(query.to_string()),
                ..InboundFilter::default()
            },
        )
        .await;
    let stored = match stored {
        Ok(stored) => stored,
        Err(err) => return core_to_tool(err),
    };
    let mut hits: Vec<Message> = stored
        .into_iter()
        .map(|message| Message {
            id: message.provider_message_id,
            chat_id: message.chat_id,
            from_me: message.from_me,
            text: message.text,
            timestamp: message.message_timestamp,
        })
        .collect();
    let known: HashSet<String> = hits.iter().map(|hit| hit.id.clone()).collect();
    let chats = if let Some(chat_id) = chat_filter {
        vec![chat_id.to_string()]
    } else {
        match state.engine.list_chats(&instance.engine_name).await {
            Ok(chats) => chats.into_iter().map(|chat| chat.remote_jid).collect(),
            Err(err) => return Ok(tool_err(format!("engine error: {err}"))),
        }
    };
    let query = query.to_ascii_lowercase();
    for chat_id in chats {
        let messages = match state
            .engine
            .get_messages(&instance.engine_name, &chat_id)
            .await
        {
            Ok(messages) => messages,
            Err(err) => return Ok(tool_err(format!("engine error: {err}"))),
        };
        hits.extend(messages.into_iter().filter(|message| {
            let text = message.text.as_deref().unwrap_or_default();
            !known.contains(&message.id) && text.to_ascii_lowercase().contains(&query)
        }));
    }
    hits.sort_by_key(|hit| std::cmp::Reverse(hit.timestamp));
    Ok(tool_ok(json!({
        "instance_id": instance.id,
        "query": arguments.get("query"),
        "messages": hits
    })))
}

async fn tool_upsert_contact_notes(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<Value, RpcFail> {
    let instance = resolve_owned_instance(state, auth, arguments).await?;
    let contact_jid = required_str(arguments, "contact_jid")?;
    let notes = required_str(arguments, "notes")?;
    let note = match state
        .store
        .upsert_contact_notes(auth.scope, instance.id, contact_jid, notes)
        .await
    {
        Ok(note) => note,
        Err(err) => return core_to_tool(err),
    };
    if let Err(err) = state
        .store
        .append_audit(
            auth,
            "mcp.contact_notes.upsert",
            "contact_note",
            Some(note.id.to_string()),
            Some(note.tenant_id),
            json!({
                "instance_id": note.instance_id,
                "contact_jid": note.contact_jid
            }),
        )
        .await
    {
        return core_to_tool(err);
    }
    Ok(tool_ok(json!({ "note": note })))
}

async fn tool_stage_send(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<Value, RpcFail> {
    let instance = resolve_owned_instance(state, auth, arguments).await?;
    let to = required_str(arguments, "to")?;
    let text = required_str(arguments, "text")?;
    if to.trim().is_empty() || text.trim().is_empty() {
        return Ok(tool_err("to and text are required"));
    }

    // An agent's message always waits for a person, whatever the policy.
    let auto_send = match state.store.auto_send_policy(auth.scope, instance.id).await {
        Ok(flag) => flag && auth.scope.can_administer(),
        Err(err) => return core_to_tool(err),
    };

    if !auto_send {
        let staged = match state
            .store
            .insert_staged_send(auth, instance.id, to, text, StagedSendStatus::Draft)
            .await
        {
            Ok(staged) => staged,
            Err(err) => return core_to_tool(err),
        };
        if let Err(err) = state
            .store
            .append_audit(
                auth,
                "mcp.stage_send.draft",
                "staged_send",
                Some(staged.id.to_string()),
                Some(staged.tenant_id),
                json!({
                    "instance_id": staged.instance_id,
                    "status": staged.status.as_str(),
                    "live_send": false
                }),
            )
            .await
        {
            return core_to_tool(err);
        }
        return Ok(tool_ok(json!({
            "staged": true,
            "live_send": false,
            "status": "draft",
            "draft_id": staged.id,
            "instance_id": instance.id,
            "message": "Outbound send staged as a draft pending human approval."
        })));
    }

    let request = SendTextRequest {
        to: to.to_string(),
        text: text.to_string(),
    };
    let send = state.engine.send_text(&instance.engine_name, request);
    let sent = match actions::send_counted(state, &instance, to, send).await {
        Ok(sent) => sent,
        Err(err) => return action_to_tool(err),
    };
    let staged = match state
        .store
        .insert_staged_send(auth, instance.id, to, text, StagedSendStatus::Sent)
        .await
    {
        Ok(staged) => staged,
        Err(err) => return core_to_tool(err),
    };
    if let Err(err) = state
        .store
        .append_audit(
            auth,
            "mcp.stage_send.auto",
            "staged_send",
            Some(staged.id.to_string()),
            Some(staged.tenant_id),
            json!({
                "instance_id": instance.id,
                "status": "sent",
                "live_send": true,
                "message_id": sent.id
            }),
        )
        .await
    {
        return core_to_tool(err);
    }
    Ok(tool_ok(json!({
        "staged": false,
        "live_send": true,
        "status": "sent",
        "draft_id": staged.id,
        "instance_id": instance.id,
        "sent": sent
    })))
}

/// One field of the arguments, read into its type.
fn field<T: serde::de::DeserializeOwned>(arguments: &Value, name: &str) -> Result<T, RpcFail> {
    let value = arguments.get(name).cloned().unwrap_or(Value::Null);
    serde_json::from_value(value).map_err(|err| RpcFail::Rpc {
        code: -32602,
        message: format!("Invalid `{name}`: {err}"),
    })
}

async fn tool_send_message(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<Value, RpcFail> {
    let instance = resolve_owned_instance(state, auth, arguments).await?;
    let to = required_str(arguments, "to")?;
    let action: Outgoing = field(arguments, "action")?;
    match state.store.auto_send_policy(auth.scope, instance.id).await {
        Ok(true) => {}
        Ok(false) => {
            return Ok(tool_err(
                "this number has no auto-send policy; use stage_send so that a person approves it",
            ));
        }
        Err(err) => return core_to_tool(err),
    }
    match actions::perform(state, auth, &instance, to, &action).await {
        Ok(done) => Ok(tool_ok(json!({ "live_send": true, "sent": done }))),
        Err(err) => action_to_tool(err),
    }
}

async fn tool_mark_read(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<Value, RpcFail> {
    let instance = resolve_owned_instance(state, auth, arguments).await?;
    let chat_id = required_str(arguments, "chat_id")?;
    let messages: Vec<MessageKey> = field(arguments, "messages")?;
    match actions::mark_read(state, auth, &instance, chat_id, &messages).await {
        Ok(()) => Ok(tool_ok(json!({ "read": messages.len() }))),
        Err(err) => action_to_tool(err),
    }
}

async fn tool_set_presence(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<Value, RpcFail> {
    let instance = resolve_owned_instance(state, auth, arguments).await?;
    let chat_id = required_str(arguments, "chat_id")?;
    let presence: Presence = field(arguments, "presence")?;
    match actions::set_presence(state, auth, &instance, chat_id, presence).await {
        Ok(()) => Ok(tool_ok(json!({ "presence": presence }))),
        Err(err) => action_to_tool(err),
    }
}

async fn tool_check_numbers(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<Value, RpcFail> {
    let instance = resolve_owned_instance(state, auth, arguments).await?;
    let numbers: Vec<String> = field(arguments, "numbers")?;
    match actions::check_numbers(state, auth, &instance, &numbers).await {
        Ok(checked) => Ok(tool_ok(json!({ "numbers": checked }))),
        Err(err) => action_to_tool(err),
    }
}

async fn tool_list_groups(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<Value, RpcFail> {
    let instance = resolve_owned_instance(state, auth, arguments).await?;
    match state.engine.list_groups(&instance.engine_name).await {
        Ok(groups) => Ok(tool_ok(json!({ "groups": groups }))),
        Err(err) => Ok(tool_err(format!("engine error: {err}"))),
    }
}

/// An engine failure is an answer for the model, not a protocol error.
fn action_to_tool(err: ApiError) -> Result<Value, RpcFail> {
    match err.status {
        StatusCode::BAD_GATEWAY | StatusCode::NOT_IMPLEMENTED => Ok(tool_err(err.message)),
        _ => api_to_tool(err),
    }
}

async fn tool_create_campaign(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<Value, RpcFail> {
    let input: CreateCampaignInput = parse_tool_args(arguments)?;
    match outreach_routes::create_campaign(state, auth, input).await {
        Ok(campaign) => Ok(tool_ok(json!({ "campaign": campaign }))),
        Err(err) => api_to_tool(err),
    }
}

async fn tool_add_recipients(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<Value, RpcFail> {
    let campaign_id = parse_campaign_id(required_str(arguments, "campaign_id")?)?;
    let input: AddRecipientsInput = parse_tool_args(arguments)?;
    match outreach_routes::add_recipients(state, auth, campaign_id, input.recipients).await {
        Ok(recipients) => Ok(tool_ok(json!({ "recipients": recipients }))),
        Err(err) => api_to_tool(err),
    }
}

async fn tool_draft_sequence(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<Value, RpcFail> {
    let campaign_id = parse_campaign_id(required_str(arguments, "campaign_id")?)?;
    let input: DraftSequenceInput = parse_tool_args(arguments)?;
    match outreach_routes::draft_sequence(state, auth, campaign_id, input.steps).await {
        Ok(steps) => Ok(tool_ok(json!({ "steps": steps }))),
        Err(err) => api_to_tool(err),
    }
}

async fn tool_submit_campaign_for_approval(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<Value, RpcFail> {
    let campaign_id = parse_campaign_id(required_str(arguments, "campaign_id")?)?;
    match outreach_routes::submit_campaign_for_approval(state, auth, campaign_id).await {
        Ok(campaign) => Ok(tool_ok(json!({ "campaign": campaign }))),
        Err(err) => api_to_tool(err),
    }
}

async fn tool_pause_campaign(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<Value, RpcFail> {
    let campaign_id = parse_campaign_id(required_str(arguments, "campaign_id")?)?;
    match outreach_routes::pause_campaign(state, auth, campaign_id).await {
        Ok(campaign) => Ok(tool_ok(json!({ "campaign": campaign }))),
        Err(err) => api_to_tool(err),
    }
}

async fn tool_plan_calendar_slots(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<Value, RpcFail> {
    let input: PlanCalendarInput = parse_tool_args(arguments)?;
    match outreach_routes::plan_calendar_slots(state, auth, input).await {
        Ok(slots) => Ok(tool_ok(json!({ "slots": slots }))),
        Err(err) => api_to_tool(err),
    }
}

async fn tool_draft_calendar_item(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<Value, RpcFail> {
    let slot_id = parse_slot_id(required_str(arguments, "slot_id")?)?;
    let input: DraftCalendarInput = parse_tool_args(arguments)?;
    match outreach_routes::draft_calendar_item(state, auth, slot_id, &input.body).await {
        Ok(slot) => Ok(tool_ok(json!({ "slot": slot }))),
        Err(err) => api_to_tool(err),
    }
}

async fn tool_reschedule_slot(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<Value, RpcFail> {
    let slot_id = parse_slot_id(required_str(arguments, "slot_id")?)?;
    let input: RescheduleInput = parse_tool_args(arguments)?;
    match outreach_routes::reschedule_slot(state, auth, slot_id, input.scheduled_at).await {
        Ok(slot) => Ok(tool_ok(json!({ "slot": slot }))),
        Err(err) => api_to_tool(err),
    }
}

async fn tool_get_calendar(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<Value, RpcFail> {
    let tenant_id = optional_tenant_id(arguments)?;
    let from = optional_rfc3339(arguments, "from")?;
    let to = optional_rfc3339(arguments, "to")?;
    match outreach_routes::get_calendar(state, auth, tenant_id, from, to).await {
        Ok(slots) => Ok(tool_ok(json!({ "slots": slots }))),
        Err(err) => api_to_tool(err),
    }
}

fn parse_tool_args<T: serde::de::DeserializeOwned>(arguments: &Value) -> Result<T, RpcFail> {
    T::deserialize(arguments).map_err(|err| RpcFail::Rpc {
        code: -32602,
        message: format!("Invalid params: {err}"),
    })
}

fn parse_campaign_id(raw: &str) -> Result<CampaignId, RpcFail> {
    raw.parse().map_err(|_| RpcFail::Rpc {
        code: -32602,
        message: "campaign_id must be a UUID".into(),
    })
}

fn parse_slot_id(raw: &str) -> Result<CalendarSlotId, RpcFail> {
    raw.parse().map_err(|_| RpcFail::Rpc {
        code: -32602,
        message: "slot_id must be a UUID".into(),
    })
}

fn optional_rfc3339(
    arguments: &Value,
    key: &str,
) -> Result<Option<chrono::DateTime<chrono::Utc>>, RpcFail> {
    match arguments.get(key).and_then(Value::as_str) {
        Some(raw) if !raw.trim().is_empty() => raw.parse().map(Some).map_err(|_| RpcFail::Rpc {
            code: -32602,
            message: format!("{key} must be an RFC3339 timestamp"),
        }),
        _ => Ok(None),
    }
}

fn api_to_tool(err: ApiError) -> Result<Value, RpcFail> {
    match err.status {
        StatusCode::UNAUTHORIZED => Err(RpcFail::Http {
            status: StatusCode::UNAUTHORIZED,
            body: rpc_error(Value::Null, -32600, "unauthorized"),
        }),
        StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => Err(RpcFail::Rpc {
            code: -32602,
            message: "resource is not available in the authenticated tenant scope".into(),
        }),
        StatusCode::BAD_REQUEST | StatusCode::CONFLICT => Ok(tool_err(err.message)),
        _ => Err(RpcFail::Rpc {
            code: -32603,
            message: "internal persistence error".into(),
        }),
    }
}

async fn resolve_owned_instance(
    state: &AppState,
    auth: &AuthContext,
    arguments: &Value,
) -> Result<evolution_core::WhatsAppInstance, RpcFail> {
    // Tenant scope comes only from AuthScope. Ignore any tenant_id argument.
    let raw = required_str(arguments, "instance_id")?;
    let instance_id: InstanceId = raw.parse().map_err(|_| RpcFail::Rpc {
        code: -32602,
        message: "instance_id must be a UUID".into(),
    })?;
    match state.store.get_instance(auth.scope, instance_id).await {
        Ok(instance) => Ok(instance),
        Err(CoreError::Forbidden | CoreError::NotFound) => Err(RpcFail::Rpc {
            code: -32602,
            message: "instance_id is not available in the authenticated tenant scope".into(),
        }),
        Err(_) => Err(RpcFail::Rpc {
            code: -32603,
            message: "internal persistence error".into(),
        }),
    }
}

fn optional_tenant_id(arguments: &Value) -> Result<Option<TenantId>, RpcFail> {
    match arguments.get("tenant_id").and_then(Value::as_str) {
        Some(raw) if !raw.trim().is_empty() => raw.parse().map(Some).map_err(|_| RpcFail::Rpc {
            code: -32602,
            message: "tenant_id must be a UUID".into(),
        }),
        _ => Ok(None),
    }
}

fn required_str<'a>(arguments: &'a Value, key: &str) -> Result<&'a str, RpcFail> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| RpcFail::Rpc {
            code: -32602,
            message: format!("Invalid params: {key} is required"),
        })
}

fn tool_ok(structured: Value) -> Value {
    json!({
        "resultType": "complete",
        "content": [{ "type": "text", "text": structured.to_string() }],
        "structuredContent": structured,
        "isError": false
    })
}

fn tool_err(message: impl Into<String>) -> Value {
    let message = message.into();
    json!({
        "resultType": "complete",
        "content": [{ "type": "text", "text": message }],
        "isError": true
    })
}

fn core_to_tool(err: CoreError) -> Result<Value, RpcFail> {
    match err {
        CoreError::Forbidden | CoreError::NotFound => Err(RpcFail::Rpc {
            code: -32602,
            message: "resource is not available in the authenticated tenant scope".into(),
        }),
        CoreError::Invalid(message) => Ok(tool_err(message)),
        CoreError::Unauthorized => Err(RpcFail::Http {
            status: StatusCode::UNAUTHORIZED,
            body: rpc_error(Value::Null, -32600, "unauthorized"),
        }),
        CoreError::Conflict(message) => Ok(tool_err(message)),
        CoreError::Engine(_) | CoreError::Database(_) | CoreError::Migrate(_) => {
            Err(RpcFail::Rpc {
                code: -32603,
                message: "internal persistence error".into(),
            })
        }
    }
}

enum RpcFail {
    Rpc { code: i64, message: String },
    Http { status: StatusCode, body: Value },
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
}

fn with_id(mut body: Value, id: Value) -> Value {
    if let Some(obj) = body.as_object_mut() {
        obj.insert("id".into(), id);
    }
    body
}

fn json_rpc_http(status: StatusCode, body: Value) -> Response {
    (status, Json(body)).into_response()
}

fn header_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn decode_header_value(raw: &str) -> Result<String, ()> {
    if let Some(encoded) = raw
        .strip_prefix("=?base64?")
        .and_then(|rest| rest.strip_suffix("?="))
    {
        let bytes = decode_base64(encoded)?;
        String::from_utf8(bytes).map_err(|_| ())
    } else {
        Ok(raw.to_string())
    }
}

fn decode_base64(input: &str) -> Result<Vec<u8>, ()> {
    fn val(c: u8) -> Result<u8, ()> {
        match c {
            b'A'..=b'Z' => Ok(c - b'A'),
            b'a'..=b'z' => Ok(c - b'a' + 26),
            b'0'..=b'9' => Ok(c - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err(()),
        }
    }
    let bytes = input.as_bytes();
    if bytes.len() % 4 != 0 {
        return Err(());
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
    Ok(out)
}
