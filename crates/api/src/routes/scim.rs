//! SCIM 2.0 の最小実装（Users / Groups）。
//!
//! Bearer は `SCIM_BEARER_TOKEN`。未設定なら 404（機能を隠す）。
//! IdP からのユーザー作成・無効化、グループとロールの同期に使う。

use std::collections::{BTreeSet, HashMap};

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use serde_json::{json, Value};
use uuid::Uuid;

use contracts::ErrorCode;
use domain::{Role, UserId};

use crate::error::ApiError;
use crate::trace::TraceId;
use crate::ApiState;

const ROLE_EXTENSION: &str = "urn:systivra:params:scim:schemas:extension:role";

pub fn router() -> Router<ApiState> {
    Router::new()
        .route(
            "/scim/v2/ServiceProviderConfig",
            get(service_provider_config),
        )
        .route("/scim/v2/Users", get(list_users).post(create_user))
        .route(
            "/scim/v2/Users/{id}",
            get(get_user)
                .put(put_user)
                .patch(patch_user)
                .delete(delete_user),
        )
        .route("/scim/v2/Groups", get(list_groups).post(create_group))
        .route(
            "/scim/v2/Groups/{id}",
            get(get_group)
                .put(put_group)
                .patch(patch_group)
                .delete(delete_group),
        )
        .route("/scim/v2/Bulk", axum::routing::post(bulk))
        .route_layer(axum::middleware::from_fn(require_scim))
}

async fn require_scim(
    headers: HeaderMap,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let expected = std::env::var("SCIM_BEARER_TOKEN").unwrap_or_default();
    let trace = req
        .extensions()
        .get::<TraceId>()
        .cloned()
        .unwrap_or_else(|| TraceId(String::new()));
    if expected.is_empty() {
        return ApiError::new(ErrorCode::NotFound, &trace).into_response();
    }
    let presented = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
        .unwrap_or_default();
    if !constant_time_eq(presented.as_bytes(), expected.as_bytes()) {
        return ApiError::new(ErrorCode::AuthTokenExpired, &trace)
            .detail("SCIM bearer token is invalid")
            .into_response();
    }
    next.run(req).await
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn etag(value: &Value, revision: i64) -> String {
    format!(
        "W/\"{:016x}\"",
        fnv1a(format!("{revision}:{value}").as_bytes())
    )
}

fn if_match_ok(headers: &HeaderMap, current: &str) -> bool {
    let Some(value) = headers.get(header::IF_MATCH) else {
        return true;
    };
    value.to_str().is_ok_and(|raw| {
        let value = raw.trim();
        value == "*" || value == current
    })
}

fn not_modified(headers: &HeaderMap, current: &str) -> bool {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim() == current)
        .unwrap_or(false)
}

fn with_etag(mut response: Response, tag: &str) -> Response {
    if let Ok(value) = HeaderValue::from_str(tag) {
        response.headers_mut().insert(header::ETAG, value);
    }
    response
}

fn scim_error_value(status: u16, detail: &str) -> Value {
    json!({
        "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
        "status": status.to_string(),
        "detail": detail
    })
}

fn resource_tag(value: &Value) -> String {
    value["meta"]["version"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn scim_user(user: &app::ScimUserRow) -> Value {
    let emails = user
        .email
        .as_ref()
        .map(|email| vec![json!({"value": email, "primary": true})])
        .unwrap_or_default();
    let mut value = json!({
        "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
        "id": user.id.to_string(),
        "userName": user.login_id,
        "displayName": user.display_name,
        "name": {"formatted": user.display_name},
        "emails": emails,
        "active": user.is_active,
        "meta": {"resourceType": "User", "location": format!("/scim/v2/Users/{}", user.id)}
    });
    let version = etag(&value, user.version);
    value["meta"]["version"] = json!(version);
    value
}

fn scim_group(group: &app::ScimGroupRow) -> Value {
    let members: Vec<Value> = group
        .members
        .iter()
        .map(|member| json!({"value": member.id.to_string(), "display": member.login_id}))
        .collect();
    let mut value = json!({
        "schemas": [
            "urn:ietf:params:scim:schemas:core:2.0:Group",
            ROLE_EXTENSION
        ],
        "id": group.id.to_string(),
        "externalId": group.external_id,
        "displayName": group.display_name,
        "members": members,
        ROLE_EXTENSION: {"role": group.role.as_str()},
        "meta": {"resourceType": "Group", "location": format!("/scim/v2/Groups/{}", group.id)}
    });
    let version = etag(&value, group.version);
    value["meta"]["version"] = json!(version);
    value
}

fn member_ids(value: &Value) -> Result<BTreeSet<UserId>, &'static str> {
    value
        .as_array()
        .ok_or("members must be an array")?
        .iter()
        .map(|item| {
            item.get("value")
                .and_then(Value::as_str)
                .and_then(user_id)
                .ok_or("member value must be a user id")
        })
        .collect()
}

/// RFC 7644 の members[value eq "…"] のみ。条件を解釈できない場合に全件削除しない。
fn member_selector(path: &str) -> Option<UserId> {
    let (attr, predicate) = path.strip_suffix(']')?.split_once('[')?;
    let (field, rest) = predicate.trim().split_once(char::is_whitespace)?;
    let (op, literal) = rest.trim_start().split_once(char::is_whitespace)?;
    if !attr.trim().eq_ignore_ascii_case("members")
        || !field.eq_ignore_ascii_case("value")
        || !op.eq_ignore_ascii_case("eq")
    {
        return None;
    }
    user_id(&serde_json::from_str::<String>(literal.trim()).ok()?)
}

fn apply_group_attribute(
    current: &mut Value,
    members: &mut BTreeSet<UserId>,
    op: &str,
    path: &str,
    value: Option<&Value>,
) -> Result<(), String> {
    if path.eq_ignore_ascii_case("members") {
        match (op, value) {
            ("remove", None) => members.clear(),
            ("remove", Some(v)) => {
                for id in member_ids(v)? {
                    members.remove(&id);
                }
            }
            ("add", Some(v)) => members.extend(member_ids(v)?),
            ("replace", Some(v)) => *members = member_ids(v)?,
            _ => return Err("members value is required".into()),
        }
    } else if op == "remove" {
        let id = member_selector(path).ok_or("unsupported member selector")?;
        members.remove(&id);
    } else if path.eq_ignore_ascii_case("displayName") {
        current["displayName"] = value.cloned().ok_or("displayName value is required")?;
    } else if path.eq_ignore_ascii_case(ROLE_EXTENSION)
        || path.eq_ignore_ascii_case(&format!("{ROLE_EXTENSION}.role"))
        || path.eq_ignore_ascii_case(&format!("{ROLE_EXTENSION}:role"))
    {
        let role = value
            .and_then(|v| v.as_str().or_else(|| v.get("role")?.as_str()))
            .ok_or("role value is required")?;
        current[ROLE_EXTENSION]["role"] = json!(role);
    } else {
        return Err("unsupported or immutable group attribute".into());
    }
    Ok(())
}

fn apply_group_patch(current: &mut Value, body: &Value) -> Result<(), String> {
    let operations = body
        .get("Operations")
        .and_then(Value::as_array)
        .filter(|ops| !ops.is_empty())
        .ok_or("Operations is required")?;
    let mut members = member_ids(&current["members"])?;
    for operation in operations {
        let op = operation
            .get("op")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(op.as_str(), "add" | "replace" | "remove") {
            return Err("unsupported group operation".into());
        }
        let value = operation.get("value");
        match operation.get("path") {
            None if op != "remove" => {
                let object = value
                    .and_then(Value::as_object)
                    .filter(|obj| !obj.is_empty())
                    .ok_or("patch value must be an object")?;
                for (key, item) in object {
                    apply_group_attribute(current, &mut members, &op, key, Some(item))?;
                }
            }
            Some(Value::String(path)) => {
                apply_group_attribute(current, &mut members, &op, path.trim(), value)?;
            }
            _ => return Err("patch path is required".into()),
        }
    }
    current["members"] = Value::Array(
        members
            .into_iter()
            .map(|id| json!({"value":id.to_string()}))
            .collect(),
    );
    Ok(())
}

fn scim_error(trace: &TraceId, status: u16, detail: &str) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST),
        Json(json!({
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
            "status": status.to_string(),
            "detail": detail,
            "trace_id": trace.as_str()
        })),
    )
        .into_response()
}

fn user_id(raw: &str) -> Option<UserId> {
    raw.parse().ok().map(UserId)
}

fn group_id(raw: &str) -> Option<Uuid> {
    raw.parse().ok()
}

const MAX_RESULTS: i64 = 200;
#[derive(Debug, PartialEq)]
struct DirectoryQuery {
    name: Option<String>,
    start: i64,
    count: i64,
}

impl DirectoryQuery {
    fn parse(query: &HashMap<String, String>, key: &str) -> Result<Self, &'static str> {
        let number = |field: &str, default: i64| {
            query
                .get(field)
                .map(|v| v.parse::<i64>())
                .transpose()
                .map(|v| v.unwrap_or(default))
                .map_err(|_| "invalidValue")
        };
        let name = if let Some(filter) = query.get("filter") {
            let (attr, rest) = filter
                .trim()
                .split_once(char::is_whitespace)
                .ok_or("invalidFilter")?;
            let (op, literal) = rest
                .trim_start()
                .split_once(char::is_whitespace)
                .ok_or("invalidFilter")?;
            if !attr.eq_ignore_ascii_case(key) || !op.eq_ignore_ascii_case("eq") {
                return Err("invalidFilter");
            }
            Some(serde_json::from_str::<String>(literal.trim()).map_err(|_| "invalidFilter")?)
        } else {
            None
        };
        Ok(Self {
            name,
            start: number("startIndex", 1)?.max(1),
            count: number("count", MAX_RESULTS)?.clamp(0, MAX_RESULTS),
        })
    }

    fn response(&self, total: i64, rows: Vec<Value>) -> Value {
        json!({
            "schemas":["urn:ietf:params:scim:api:messages:2.0:ListResponse"],
            "totalResults":total,"startIndex":self.start,"itemsPerPage":rows.len(),"Resources":rows
        })
    }
}

fn invalid_query(trace: &TraceId, reason: &str, key: &str) -> Response {
    let detail = if reason == "invalidFilter" {
        format!("Only {key} eq followed by a quoted string is supported")
    } else {
        "startIndex and count must be integers".into()
    };
    let mut value = scim_error_value(400, &detail);
    value["scimType"] = json!(reason);
    value["trace_id"] = json!(trace.as_str());
    (StatusCode::BAD_REQUEST, Json(value)).into_response()
}

pub(crate) async fn service_provider_config() -> Json<Value> {
    Json(json!({
        "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ServiceProviderConfig"],
        "patch": {"supported": true},
        "bulk": {"supported": true, "maxOperations": 50, "maxPayloadSize": 1048576},
        "filter": {"supported": true, "maxResults": MAX_RESULTS},
        "changePassword": {"supported": false},
        "sort": {"supported": false},
        "etag": {"supported": true},
        "authenticationSchemes": [{"type": "oauthbearertoken", "name": "Bearer"}]
    }))
}

pub(crate) async fn list_users(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let q = match DirectoryQuery::parse(&query, "userName") {
        Ok(q) => q,
        Err(reason) => return invalid_query(&trace, reason, "userName"),
    };
    match state
        .app
        .page_scim_users(q.name.as_deref(), q.start - 1, q.count)
        .await
    {
        Ok((total, rows)) => {
            Json(q.response(total, rows.iter().map(scim_user).collect())).into_response()
        }
        Err(e) => directory_error(&trace, e),
    }
}

pub(crate) async fn create_user(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Json(body): Json<Value>,
) -> Response {
    let Some(login_id) = body.get("userName").and_then(Value::as_str) else {
        return scim_error(&trace, 400, "userName is required");
    };
    let login_id = login_id.trim();
    if login_id.is_empty() {
        return scim_error(&trace, 400, "userName is required");
    }
    let display_name = body
        .get("displayName")
        .and_then(Value::as_str)
        .or_else(|| {
            body.get("name")
                .and_then(|name| name.get("formatted"))
                .and_then(Value::as_str)
        })
        .unwrap_or(login_id);
    let email = body
        .get("emails")
        .and_then(Value::as_array)
        .and_then(|emails| emails.first())
        .and_then(|email| email.get("value"))
        .and_then(Value::as_str);
    let active = body.get("active").and_then(Value::as_bool).unwrap_or(true);

    match state
        .app
        .create_scim_user(login_id, display_name, email, active, trace.as_str())
        .await
    {
        Ok(user) => {
            let value = scim_user(&user);
            let tag = resource_tag(&value);
            with_etag((StatusCode::CREATED, Json(value)).into_response(), &tag)
        }
        Err(app::AuthError::Duplicate) => scim_error(&trace, 409, "userName already exists"),
        Err(e) => directory_error(&trace, e),
    }
}

pub(crate) async fn get_user(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(id) = user_id(&id) else {
        return scim_error(&trace, 404, "user not found");
    };
    match state.app.find_scim_user(id).await {
        Ok(Some(user)) => {
            let value = scim_user(&user);
            let tag = resource_tag(&value);
            if not_modified(&headers, &tag) {
                return StatusCode::NOT_MODIFIED.into_response();
            }
            with_etag(Json(value).into_response(), &tag)
        }
        Ok(None) => scim_error(&trace, 404, "user not found"),
        Err(e) => {
            tracing::error!(error = %e, "scim get user failed");
            scim_error(&trace, 500, "user lookup failed")
        }
    }
}

/// SCIM の真偽値。IdP によっては文字列で来るので両方受ける。
fn scim_bool(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(flag) => Some(*flag),
        Value::String(text) if text.eq_ignore_ascii_case("true") => Some(true),
        Value::String(text) if text.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    }
}

/// `emails` の先頭を 1 つだけ持つ（この配備のモデルは 1 アドレス）。
fn scim_email(value: &Value) -> Option<String> {
    value
        .as_array()
        .and_then(|items| items.first())
        .and_then(|item| item.get("value"))
        .and_then(Value::as_str)
        .or_else(|| value.as_str())
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

/// 1 つの属性に値を入れる。未知の path は**黙って無視しない**（400 で返す）。
fn set_user_attr(document: &mut Value, path: &str, value: &Value) -> Result<(), String> {
    let normalized = path.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "active" => {
            let flag =
                scim_bool(value).ok_or_else(|| "active は真偽値で指定してください".to_string())?;
            document["active"] = json!(flag);
        }
        "displayname" | "name.formatted" => {
            let text = value
                .as_str()
                .ok_or_else(|| "displayName は文字列で指定してください".to_string())?;
            document["displayName"] = json!(text);
            document["name"]["formatted"] = json!(text);
        }
        "emails"
        | "emails.value"
        | "emails[type eq \"work\"].value"
        | "emails[type eq \"primary\"].value" => {
            document["emails"] = match scim_email(value) {
                Some(email) => json!([{"value": email, "primary": true}]),
                None => json!([]),
            };
        }
        "username" | "name.givenname" | "name.familyname" => {
            // `userName` は認証の識別子なので不変。名前の分割は保持していない。
            return Err(format!("{path} はこの配備では変更できません"));
        }
        other => return Err(format!("unsupported patch path: {other}")),
    }
    Ok(())
}

fn remove_user_attr(document: &mut Value, path: &str) -> Result<(), String> {
    let normalized = path.trim().to_ascii_lowercase();
    match normalized.as_str() {
        // 既定値へ戻す（SCIM の remove は「未割当」）。
        "active" => document["active"] = json!(true),
        "displayname" | "name.formatted" => {
            let fallback = document["userName"].as_str().unwrap_or_default().to_owned();
            document["displayName"] = json!(fallback);
            document["name"]["formatted"] = json!(fallback);
        }
        "emails"
        | "emails.value"
        | "emails[type eq \"work\"].value"
        | "emails[type eq \"primary\"].value" => document["emails"] = json!([]),
        other => return Err(format!("unsupported patch path: {other}")),
    }
    Ok(())
}

/// RFC 7644 §3.5.2 の PATCH。`add` / `replace` / `remove` を受け、
/// 未知の path は 400 にする（黙って捨てると IdP 側は成功したと思う）。
fn apply_user_patch(current: &mut Value, body: &Value) -> Result<(), String> {
    let operations = body
        .get("Operations")
        .or_else(|| body.get("operations"))
        .and_then(Value::as_array)
        .ok_or_else(|| "Operations is required".to_string())?;
    if operations.is_empty() {
        return Err("Operations is empty".to_string());
    }
    for operation in operations {
        let op = operation
            .get("op")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let path = operation.get("path").and_then(Value::as_str).unwrap_or("");
        let value = operation.get("value").unwrap_or(&Value::Null);
        match op.as_str() {
            "remove" => {
                if path.trim().is_empty() {
                    return Err("remove には path が必要です".to_string());
                }
                remove_user_attr(current, path)?;
            }
            "add" | "replace" => {
                if path.trim().is_empty() {
                    let object = value.as_object().ok_or_else(|| {
                        "path 無しの値はオブジェクトで指定してください".to_string()
                    })?;
                    for (key, item) in object {
                        // `schemas` / `meta` / `id` は読み取り専用。付いていても無視する。
                        if key.eq_ignore_ascii_case("schemas")
                            || key.eq_ignore_ascii_case("meta")
                            || key.eq_ignore_ascii_case("id")
                        {
                            continue;
                        }
                        set_user_attr(current, key, item)?;
                    }
                } else {
                    set_user_attr(current, path, value)?;
                }
            }
            other => return Err(format!("unsupported op: {other}")),
        }
    }
    Ok(())
}

/// 通常リクエストと Bulk 内の操作は同じステータスを返す。
fn directory_error(trace: &TraceId, error: app::AuthError) -> Response {
    match error {
        app::AuthError::VersionChanged => scim_error(trace, 412, "resource version changed"),
        app::AuthError::DirectoryScope => {
            scim_error(trace, 409, "directory requires one active project")
        }
        app::AuthError::Duplicate => scim_error(trace, 409, "resource already exists"),
        app::AuthError::UnknownMember => scim_error(trace, 400, "member not found"),
        app::AuthError::Store(e) => {
            tracing::error!(error = %e, "directory operation failed");
            scim_error(trace, 500, "directory operation failed")
        }
    }
}

fn user_response(user: &app::ScimUserRow) -> Response {
    let value = scim_user(user);
    let tag = resource_tag(&value);
    with_etag(Json(value).into_response(), &tag)
}

async fn persist_user_patch(
    state: &ApiState,
    trace: &TraceId,
    current: &app::ScimUserRow,
    patched: &Value,
) -> Response {
    let display_name = patched["displayName"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    if display_name.trim().is_empty() {
        return scim_error(trace, 400, "displayName is empty");
    }
    let email = patched["emails"]
        .as_array()
        .and_then(|items| items.first())
        .and_then(|item| item.get("value"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let active = patched["active"].as_bool().unwrap_or(true);
    match state
        .app
        .update_scim_user(
            current,
            &display_name,
            email.as_deref(),
            active,
            trace.as_str(),
        )
        .await
    {
        Ok(user) => user_response(&user),
        Err(e) => directory_error(trace, e),
    }
}

/// `PUT /Users/{id}`。**完全置換**。省略された属性は既定値へ戻す
/// （`displayName` は `userName`、`emails` は空、`active` は true）。
pub(crate) async fn put_user(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let Some(id) = user_id(&id) else {
        return scim_error(&trace, 404, "user not found");
    };
    let current = match state.app.find_scim_user(id).await {
        Ok(Some(user)) => user,
        Ok(None) => return scim_error(&trace, 404, "user not found"),
        Err(e) => {
            tracing::error!(error = %e, "scim get user failed");
            return scim_error(&trace, 500, "user lookup failed");
        }
    };
    if !if_match_ok(&headers, &resource_tag(&scim_user(&current))) {
        return scim_error(&trace, 412, "If-Match does not match");
    }
    let Some(user_name) = body
        .get("userName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return scim_error(&trace, 400, "userName is required");
    };
    if user_name != current.login_id {
        return scim_error(
            &trace,
            400,
            "userName is immutable (認証の識別子は変更できません)",
        );
    }
    let display_name = body
        .get("displayName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            body.get("name")
                .and_then(|name| name.get("formatted"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
        })
        .unwrap_or(user_name);
    let email = body.get("emails").and_then(scim_email);
    let active = body.get("active").and_then(scim_bool).unwrap_or(true);
    match state
        .app
        .update_scim_user(
            &current,
            display_name,
            email.as_deref(),
            active,
            trace.as_str(),
        )
        .await
    {
        Ok(user) => user_response(&user),
        Err(e) => directory_error(&trace, e),
    }
}

pub(crate) async fn patch_user(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let Some(id) = user_id(&id) else {
        return scim_error(&trace, 404, "user not found");
    };
    let current = match state.app.find_scim_user(id).await {
        Ok(Some(user)) => user,
        Ok(None) => return scim_error(&trace, 404, "user not found"),
        Err(e) => {
            tracing::error!(error = %e, "scim get user failed");
            return scim_error(&trace, 500, "user lookup failed");
        }
    };
    if !if_match_ok(&headers, &resource_tag(&scim_user(&current))) {
        return scim_error(&trace, 412, "If-Match does not match");
    }
    let mut patched = scim_user(&current);
    if let Err(message) = apply_user_patch(&mut patched, &body) {
        return scim_error(&trace, 400, &message);
    }
    persist_user_patch(&state, &trace, &current, &patched).await
}

pub(crate) async fn delete_user(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(id) = user_id(&id) else {
        return scim_error(&trace, 404, "user not found");
    };
    let current = match state.app.find_scim_user(id).await {
        Ok(Some(user)) => user,
        Ok(None) => return scim_error(&trace, 404, "user not found"),
        Err(e) => return directory_error(&trace, e),
    };
    if !if_match_ok(&headers, &resource_tag(&scim_user(&current))) {
        return scim_error(&trace, 412, "If-Match does not match");
    }
    match state.app.delete_scim_user(&current, trace.as_str()).await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => directory_error(&trace, e),
    }
}

pub(crate) async fn list_groups(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let q = match DirectoryQuery::parse(&query, "displayName") {
        Ok(q) => q,
        Err(reason) => return invalid_query(&trace, reason, "displayName"),
    };
    match state
        .app
        .page_scim_groups(q.name.as_deref(), q.start - 1, q.count)
        .await
    {
        Ok((total, rows)) => {
            Json(q.response(total, rows.iter().map(scim_group).collect())).into_response()
        }
        Err(e) => directory_error(&trace, e),
    }
}

#[allow(clippy::result_large_err)]
fn group_payload(
    body: &Value,
    trace: &TraceId,
) -> Result<(String, String, Role, Vec<UserId>), Response> {
    let display_name = body
        .get("displayName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| scim_error(trace, 400, "displayName is required"))?;
    let external_id = match body.get("externalId") {
        None => display_name.to_owned(),
        Some(value) => value
            .as_str()
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| scim_error(trace, 400, "externalId is required"))?
            .to_owned(),
    };
    let role_value = body
        .get(ROLE_EXTENSION)
        .and_then(|extension| extension.get("role"))
        .and_then(Value::as_str)
        .unwrap_or("VIEWER");
    let role = Role::parse(role_value).ok_or_else(|| scim_error(trace, 400, "unknown role"))?;
    let members = body
        .get("members")
        .map(member_ids)
        .transpose()
        .map_err(|msg| scim_error(trace, 400, msg))?
        .unwrap_or_default()
        .into_iter()
        .collect();
    Ok((external_id, display_name.to_owned(), role, members))
}

pub(crate) async fn create_group(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Json(body): Json<Value>,
) -> Response {
    save_group(&state, &trace, None, &body).await
}

async fn save_group(
    state: &ApiState,
    trace: &TraceId,
    current: Option<&app::ScimGroupRow>,
    body: &Value,
) -> Response {
    let (mut external_id, display_name, role, members) = match group_payload(body, trace) {
        Ok(payload) => payload,
        Err(response) => return response,
    };
    if let Some(existing) = current {
        if body
            .get("externalId")
            .is_some_and(|key| key.as_str() != Some(existing.external_id.as_str()))
        {
            return scim_error(trace, 400, "externalId is immutable");
        }
        external_id.clone_from(&existing.external_id);
    }
    // 新規作成時に明示された外部 ID のみ、検証先 issuer にひも付ける。
    // 既存のグループや表示名だけの登録を暗黙に OIDC の権限へ転用しない。
    let provider = current
        .map(|row| row.provider.as_str())
        .or_else(|| {
            body.get("externalId")?;
            state
                .oidc
                .as_ref()
                .map(|oidc| oidc.config().issuer.as_str())
        })
        .unwrap_or("*");
    match state
        .app
        .save_scim_group(
            current,
            (provider, &external_id),
            &display_name,
            role,
            &members,
            trace.as_str(),
        )
        .await
    {
        Ok(group) => {
            let status = if current.is_some() {
                StatusCode::OK
            } else {
                StatusCode::CREATED
            };
            let value = scim_group(&group);
            let tag = resource_tag(&value);
            with_etag((status, Json(value)).into_response(), &tag)
        }
        Err(e) => directory_error(trace, e),
    }
}

pub(crate) async fn get_group(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(id) = group_id(&id) else {
        return scim_error(&trace, 404, "group not found");
    };
    match state.app.find_scim_group(id).await {
        Ok(Some(group)) => {
            let value = scim_group(&group);
            let tag = resource_tag(&value);
            if not_modified(&headers, &tag) {
                return StatusCode::NOT_MODIFIED.into_response();
            }
            with_etag(Json(value).into_response(), &tag)
        }
        Ok(None) => scim_error(&trace, 404, "group not found"),
        Err(e) => {
            tracing::error!(error = %e, "scim get group failed");
            scim_error(&trace, 500, "group lookup failed")
        }
    }
}

// ルートから返すエラー応答をそのまま運ぶ。
#[allow(clippy::result_large_err)]
async fn current_group(
    state: &ApiState,
    trace: &TraceId,
    id: &str,
    headers: &HeaderMap,
) -> Result<app::ScimGroupRow, Response> {
    let Some(id) = group_id(id) else {
        return Err(scim_error(trace, 404, "group not found"));
    };
    let row = state
        .app
        .find_scim_group(id)
        .await
        .map_err(|err| directory_error(trace, err))?
        .ok_or_else(|| scim_error(trace, 404, "group not found"))?;
    if !if_match_ok(headers, &resource_tag(&scim_group(&row))) {
        return Err(scim_error(trace, 412, "If-Match does not match"));
    }
    Ok(row)
}

pub(crate) async fn put_group(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let row = match current_group(&state, &trace, &id, &headers).await {
        Ok(row) => row,
        Err(response) => return response,
    };
    save_group(&state, &trace, Some(&row), &body).await
}

pub(crate) async fn patch_group(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let row = match current_group(&state, &trace, &id, &headers).await {
        Ok(row) => row,
        Err(response) => return response,
    };
    let mut patched = scim_group(&row);
    if let Err(message) = apply_group_patch(&mut patched, &body) {
        return scim_error(&trace, 400, &message);
    }
    save_group(&state, &trace, Some(&row), &patched).await
}

pub(crate) async fn delete_group(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let row = match current_group(&state, &trace, &id, &headers).await {
        Ok(row) => row,
        Err(response) => return response,
    };
    match state.app.delete_scim_group(&row, trace.as_str()).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => directory_error(&trace, e),
    }
}

/// Bulk も通常のルートと同じバリデーション・条件付き更新を通す。
async fn dispatch_bulk(
    state: &ApiState,
    trace: &TraceId,
    method: &str,
    path: &str,
    data: Value,
    version: Option<&Value>,
) -> (u16, Option<Value>, bool) {
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    let mut headers = HeaderMap::new();
    if let Some(version) = version {
        let Some(tag) = version.as_str().and_then(|v| HeaderValue::from_str(v).ok()) else {
            return (400, Some(scim_error_value(400, "invalid version")), false);
        };
        headers.insert(header::IF_MATCH, tag);
    }
    let state = State(state.clone());
    let trace = Extension(trace.clone());
    let response = match (method, segments.as_slice()) {
        ("POST", ["Users"]) => create_user(state, trace, Json(data)).await,
        ("POST", ["Groups"]) => create_group(state, trace, Json(data)).await,
        ("PATCH", ["Users", id]) => {
            patch_user(state, trace, Path(id.to_string()), headers, Json(data)).await
        }
        ("PATCH", ["Groups", id]) => {
            patch_group(state, trace, Path(id.to_string()), headers, Json(data)).await
        }
        ("PUT", ["Users", id]) => {
            put_user(state, trace, Path(id.to_string()), headers, Json(data)).await
        }
        ("PUT", ["Groups", id]) => {
            put_group(state, trace, Path(id.to_string()), headers, Json(data)).await
        }
        ("DELETE", ["Users", id]) => delete_user(state, trace, Path(id.to_string()), headers).await,
        ("DELETE", ["Groups", id]) => {
            delete_group(state, trace, Path(id.to_string()), headers).await
        }
        _ => {
            return (
                501,
                Some(scim_error_value(501, "unsupported bulk operation")),
                false,
            )
        }
    };
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    (status.as_u16(), body, status.is_success())
}

pub(crate) async fn bulk(
    State(state): State<ApiState>,
    Extension(trace): Extension<TraceId>,
    Json(body): Json<Value>,
) -> Response {
    let Some(operations) = body.get("Operations").and_then(Value::as_array) else {
        return scim_error(&trace, 400, "Operations is required");
    };
    if operations.len() > 50 {
        return scim_error(&trace, 413, "too many operations");
    }
    let fail_on = body
        .get("failOnErrors")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let mut results = Vec::new();
    let mut errors = 0usize;
    for operation in operations {
        if fail_on > 0 && errors >= fail_on {
            break;
        }
        let method = operation
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_uppercase();
        let path = operation.get("path").and_then(Value::as_str).unwrap_or("");
        let data = operation.get("data").cloned().unwrap_or(Value::Null);
        let (status, response, ok) = dispatch_bulk(
            &state,
            &trace,
            &method,
            path,
            data,
            operation.get("version"),
        )
        .await;
        if !ok {
            errors += 1;
        }
        let mut item = json!({"method": method, "path": path, "status": status.to_string()});
        if let Some(bulk_id) = operation.get("bulkId") {
            item["bulkId"] = bulk_id.clone();
        }
        if let Some(response) = response {
            item["response"] = response;
        }
        results.push(item);
    }
    Json(json!({
        "schemas": ["urn:ietf:params:scim:api:messages:2.0:BulkResponse"],
        "Operations": results
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_query_obeys_window_and_preserves_matching_total() {
        let q = DirectoryQuery::parse(
            &HashMap::from([
                ("startIndex".into(), "201".into()),
                ("count".into(), "300".into()),
            ]),
            "displayName",
        )
        .unwrap();
        assert_eq!(q.count, 200);
        let value = q.response(201, vec![json!({"displayName":"経理"})]);
        assert_eq!(
            value["schemas"][0],
            "urn:ietf:params:scim:api:messages:2.0:ListResponse"
        );
        assert_eq!(value["totalResults"], 201);
        assert_eq!(value["startIndex"], 201);
        assert_eq!(value["itemsPerPage"], 1);
        let count_only =
            DirectoryQuery::parse(&HashMap::from([("count".into(), "0".into())]), "userName")
                .unwrap();
        assert_eq!(count_only.count, 0);
        assert_eq!(count_only.response(201, vec![])["totalResults"], 201);
    }
    #[test]
    fn directory_query_supports_quoted_names_without_silent_fallback() {
        let query = |filter: &str| {
            DirectoryQuery::parse(
                &HashMap::from([("filter".into(), filter.into())]),
                "displayName",
            )
        };
        assert_eq!(
            query(r#"DisplayName EQ "管理 チーム""#)
                .unwrap()
                .name
                .as_deref(),
            Some("管理 チーム")
        );
        assert_eq!(query(r#"displayName co "管理""#), Err("invalidFilter"));
        assert_eq!(query(r#"userName eq "staff""#), Err("invalidFilter"));
    }
    #[test]
    fn directory_versions_identify_each_write_and_preserve_resource_identity() {
        let mut row = app::ScimUserRow {
            version: 1,
            id: UserId::new(),
            login_id: "directory-review".into(),
            display_name: "Directory review".into(),
            email: None,
            is_active: true,
        };
        let initial = scim_user(&row);
        let tag = resource_tag(&initial);
        let mut headers = HeaderMap::new();
        headers.insert(header::IF_MATCH, HeaderValue::from_str(&tag).unwrap());
        assert!(if_match_ok(&headers, &tag));
        row.version += 1;
        let updated = scim_user(&row);
        assert_eq!(initial["id"], updated["id"]);
        assert_ne!(tag, resource_tag(&updated));
        assert!(!if_match_ok(&headers, &resource_tag(&updated)));
    }
}
