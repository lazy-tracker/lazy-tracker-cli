use serde::Serialize;
use serde_json::Value;

use crate::api::client::{Method, build_url, call};
use crate::context::Context;
use crate::error::CliError;

/// Non-list endpoints keep treating a non-JSON body as no payload; only list
/// endpoints, where it would read as "no items", turn it into an error.
fn request<B: Serialize>(
    ctx: &Context,
    method: Method,
    segments: &[&str],
    body: Option<&B>,
) -> Result<Value, CliError> {
    request_any(ctx, method, segments, body).map(|value| match value {
        Value::String(_) => Value::Null,
        other => other,
    })
}

fn request_any<B: Serialize>(
    ctx: &Context,
    method: Method,
    segments: &[&str],
    body: Option<&B>,
) -> Result<Value, CliError> {
    let mut path = vec!["api", "v1"];
    path.extend_from_slice(segments);
    let url = build_url(ctx.api_url()?, &path)?;
    let body = body
        .map(serde_json::to_value)
        .transpose()
        .map_err(|e| CliError::usage(format!("Failed to encode request: {e}")))?;
    call(ctx, method, &url, body.as_ref())
}

fn get(ctx: &Context, segments: &[&str]) -> Result<Value, CliError> {
    request::<()>(ctx, Method::Get, segments, None)
}

fn get_list(ctx: &Context, segments: &[&str]) -> Result<Vec<Value>, CliError> {
    request_any::<()>(ctx, Method::Get, segments, None).and_then(list)
}

/// `Null` is what `client::interpret` returns for an empty body.
fn list(value: Value) -> Result<Vec<Value>, CliError> {
    match value {
        Value::Array(items) => Ok(items),
        Value::Null => Ok(Vec::new()),
        other => Err(CliError::usage(format!(
            "Unexpected response from the server: expected a list, got {}",
            json_kind(&other)
        ))),
    }
}

fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Object(_) => "an object",
        Value::String(_) => "a string or a non-JSON body",
        Value::Number(_) => "a number",
        Value::Bool(_) => "a boolean",
        Value::Array(_) | Value::Null => "a list",
    }
}

pub fn my_teams(ctx: &Context) -> Result<Vec<Value>, CliError> {
    get_list(ctx, &["teams", "my"])
}

pub fn projects(ctx: &Context) -> Result<Vec<Value>, CliError> {
    get_list(ctx, &["projects"])
}

pub fn recent_projects(ctx: &Context) -> Result<Vec<Value>, CliError> {
    get_list(ctx, &["projects", "recent"])
}

pub fn team_projects(ctx: &Context, team: &str) -> Result<Vec<Value>, CliError> {
    get_list(ctx, &["projects", "team", team])
}

pub fn team_members(ctx: &Context, team: &str) -> Result<Vec<Value>, CliError> {
    get_list(ctx, &["teams", team, "members"])
}

pub fn project_members(ctx: &Context, team: &str, project: &str) -> Result<Vec<Value>, CliError> {
    get_list(ctx, &["teams", team, "projects", project, "members"])
}

pub fn userinfo(ctx: &Context) -> Result<Value, CliError> {
    get(ctx, &["userinfo"])
}

pub fn tickets(ctx: &Context) -> Result<Vec<Value>, CliError> {
    get_list(ctx, &["tickets"])
}

pub fn team_tickets(ctx: &Context, team: &str) -> Result<Vec<Value>, CliError> {
    get_list(ctx, &["teams", team, "tickets"])
}

pub fn project_tickets(ctx: &Context, team: &str, project: &str) -> Result<Vec<Value>, CliError> {
    get_list(ctx, &["teams", team, "projects", project, "tickets"])
}

pub fn ticket(ctx: &Context, ticket_id: &str) -> Result<Value, CliError> {
    get(ctx, &["tickets", ticket_id])
}

pub fn ticket_by_number(
    ctx: &Context,
    team: &str,
    project: &str,
    number: &str,
) -> Result<Value, CliError> {
    get(
        ctx,
        &[
            "teams",
            team,
            "projects",
            project,
            "tickets",
            "by-number",
            number,
        ],
    )
}

pub fn tags(ctx: &Context, team: &str, project: &str) -> Result<Vec<Value>, CliError> {
    get_list(ctx, &["teams", team, "projects", project, "tags"])
}

#[derive(Debug, Serialize)]
pub struct TagName<'a> {
    pub name: &'a str,
}

pub fn create_tag(ctx: &Context, team: &str, project: &str, name: &str) -> Result<Value, CliError> {
    request(
        ctx,
        Method::Post,
        &["teams", team, "projects", project, "tags"],
        Some(&TagName { name }),
    )
}

pub fn update_tag(
    ctx: &Context,
    team: &str,
    project: &str,
    tag_id: &str,
    name: &str,
) -> Result<Value, CliError> {
    request(
        ctx,
        Method::Put,
        &["teams", team, "projects", project, "tags", tag_id],
        Some(&TagName { name }),
    )
}

pub fn delete_tag(ctx: &Context, team: &str, project: &str, tag_id: &str) -> Result<(), CliError> {
    request::<()>(
        ctx,
        Method::Delete,
        &["teams", team, "projects", project, "tags", tag_id],
        None,
    )
    .map(drop)
}

#[derive(Debug, Serialize)]
pub struct TicketCreateRequest {
    pub title: String,
    pub description: String,
    pub ticket_type: String,
    pub state: String,
    pub list_type: String,
    pub assignee_ids: Vec<String>,
    pub tag_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub point: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,
    #[serde(flatten)]
    pub anchor: Option<Anchor>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AnchorPlacement {
    Above,
    Below,
}

#[derive(Debug, Serialize)]
pub struct Anchor {
    #[serde(rename = "anchor_ticket_id")]
    pub ticket_id: String,
    #[serde(rename = "anchor_placement")]
    pub placement: AnchorPlacement,
}

#[derive(Debug, Default, Serialize)]
pub struct TicketUpdateRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub point: Option<Option<i32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_date: Option<Option<String>>,
    /// The backend replaces the whole set; omitting the field keeps the current tags.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag_ids: Option<Vec<String>>,
}

#[derive(Debug, Serialize)]
pub struct ChatMessage<'a> {
    pub message: &'a str,
}

pub fn create_ticket(
    ctx: &Context,
    team: &str,
    project: &str,
    body: &TicketCreateRequest,
) -> Result<Value, CliError> {
    request(
        ctx,
        Method::Post,
        &["teams", team, "projects", project, "tickets"],
        Some(body),
    )
}

pub fn update_ticket(
    ctx: &Context,
    ticket_id: &str,
    body: &TicketUpdateRequest,
) -> Result<Value, CliError> {
    request(ctx, Method::Put, &["tickets", ticket_id], Some(body))
}

#[derive(Debug, Serialize)]
pub struct AssignRequest<'a> {
    pub assignee_id: &'a str,
}

pub fn add_assignee(ctx: &Context, ticket_id: &str, assignee_id: &str) -> Result<(), CliError> {
    request(
        ctx,
        Method::Post,
        &["tickets", ticket_id, "assignees"],
        Some(&AssignRequest { assignee_id }),
    )
    .map(drop)
}

pub fn delete_ticket(ctx: &Context, ticket_id: &str) -> Result<(), CliError> {
    request::<()>(ctx, Method::Delete, &["tickets", ticket_id], None).map(drop)
}

pub fn chats(ctx: &Context, ticket_id: &str) -> Result<Vec<Value>, CliError> {
    get_list(ctx, &["tickets", ticket_id, "chats"])
}

pub fn create_chat(ctx: &Context, ticket_id: &str, message: &str) -> Result<Value, CliError> {
    request(
        ctx,
        Method::Post,
        &["tickets", ticket_id, "chats"],
        Some(&ChatMessage { message }),
    )
}

pub fn update_chat(ctx: &Context, chat_id: &str, message: &str) -> Result<Value, CliError> {
    request(
        ctx,
        Method::Put,
        &["chats", chat_id],
        Some(&ChatMessage { message }),
    )
}

pub fn delete_chat(ctx: &Context, chat_id: &str) -> Result<(), CliError> {
    request::<()>(ctx, Method::Delete, &["chats", chat_id], None).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_list_endpoint_answering_with_a_non_list_is_an_error() {
        assert_eq!(list(json!([1])).unwrap(), vec![json!(1)]);
        assert!(list(Value::Null).unwrap().is_empty());
        let err = list(json!({"message": "maintenance"})).unwrap_err();
        assert!(err.to_string().contains("expected a list, got an object"));
    }

    #[test]
    fn update_request_omits_unset_fields_and_sends_null_for_cleared_ones() {
        let body = TicketUpdateRequest {
            title: Some("New".into()),
            point: Some(None),
            ..TicketUpdateRequest::default()
        };
        assert_eq!(
            serde_json::to_string(&body).unwrap(),
            r#"{"title":"New","point":null}"#
        );
    }

    #[test]
    fn create_request_uses_snake_case_field_names() {
        let body = TicketCreateRequest {
            title: "T".into(),
            description: String::new(),
            ticket_type: "normal".into(),
            state: "created".into(),
            list_type: "icebox".into(),
            assignee_ids: vec![],
            tag_ids: vec![],
            point: Some(3),
            release_date: None,
            anchor: Some(Anchor {
                ticket_id: "t-1".into(),
                placement: AnchorPlacement::Below,
            }),
        };
        assert_eq!(
            serde_json::to_string(&body).unwrap(),
            r#"{"title":"T","description":"","ticket_type":"normal","state":"created","list_type":"icebox","assignee_ids":[],"tag_ids":[],"point":3,"anchor_ticket_id":"t-1","anchor_placement":"below"}"#
        );
    }
}
