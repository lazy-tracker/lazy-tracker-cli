//! Tickets and comments carry user IDs only; display names come from the
//! member lists.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

use crate::api::endpoints;
use crate::context::Context;
use crate::error::CliError;
use crate::output::style;

pub const ME: &str = "me";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub user_id: String,
    pub display_name: String,
}

pub fn parse_members(values: &[Value]) -> Vec<Member> {
    values
        .iter()
        .filter_map(|value| {
            Some(Member {
                user_id: value.get("userId")?.as_str()?.to_owned(),
                display_name: value
                    .get("displayName")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            })
        })
        .collect()
}

fn display_name<'a>(members: &'a [Member], user_id: &str) -> Option<&'a str> {
    members
        .iter()
        .find(|m| m.user_id == user_id)
        .map(|m| m.display_name.as_str())
        .filter(|name| !name.is_empty())
}

/// IDs without a known member are passed through as they are.
fn name_or_id(members: &[Member], id: &Value) -> Value {
    id.as_str()
        .and_then(|id| display_name(members, id))
        .map_or_else(|| id.clone(), Value::from)
}

/// The IDs are kept next to the names for scripts that already read them.
pub fn annotated_with(ticket: Value, members: &[Member]) -> Value {
    let Value::Object(fields) = ticket else {
        return ticket;
    };
    let name = |id: &Value| name_or_id(members, id);
    let mut assignees = fields
        .get("assigneeIds")
        .and_then(Value::as_array)
        .map(|ids| Value::Array(ids.iter().map(name).collect()));
    let mut owner = fields.get("ownerId").map(name);

    let mut annotated = Map::with_capacity(fields.len() + 2);
    for (key, value) in fields {
        let added = match key.as_str() {
            "assigneeIds" => assignees.take().map(|v| ("assignees", v)),
            "ownerId" => owner.take().map(|v| ("owner", v)),
            _ => None,
        };
        annotated.insert(key, value);
        if let Some((key, value)) = added {
            annotated.insert(key.to_owned(), value);
        }
    }
    Value::Object(annotated)
}

pub fn comment_annotated_with(mut comment: Value, members: &[Member]) -> Value {
    let Some(fields) = comment.as_object_mut() else {
        return comment;
    };
    let Some(user) = fields.get("userId").map(|id| name_or_id(members, id)) else {
        return comment;
    };
    fields.shift_remove("user");
    let after_id = fields.keys().take_while(|key| *key != "userId").count() + 1;
    fields.shift_insert(after_id, "user".to_owned(), user);
    comment
}

fn has_author(comment: &Value) -> bool {
    comment.get("userId").is_some_and(Value::is_string)
}

fn team_of_commented_ticket(ctx: &Context, comment: &Value) -> Result<String, CliError> {
    let ticket_id = comment
        .get("ticketId")
        .and_then(Value::as_str)
        .ok_or_else(|| CliError::usage("The server returned a comment without its ticket"))?;
    endpoints::ticket(ctx, ticket_id)?
        .get("teamKey")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| CliError::usage("The server returned a ticket without its team"))
}

fn has_user_ids(ticket: &Value) -> bool {
    let assigned = ticket
        .get("assigneeIds")
        .and_then(Value::as_array)
        .is_some_and(|ids| !ids.is_empty());
    assigned || ticket.get("ownerId").and_then(Value::as_str).is_some()
}

/// Teams whose list could not be fetched are remembered so that a listing
/// across many tickets warns once per team.
#[derive(Default)]
pub struct Directory {
    teams: HashMap<String, Vec<Member>>,
    unavailable: HashSet<String>,
}

impl Directory {
    pub fn team(&mut self, ctx: &Context, team: &str) -> Result<&[Member], CliError> {
        if !self.teams.contains_key(team) {
            let members = parse_members(&endpoints::team_members(ctx, team)?);
            self.teams.insert(team.to_owned(), members);
        }
        Ok(&self.teams[team])
    }

    fn team_or_warn(&mut self, ctx: &Context, team: &str) -> Option<&[Member]> {
        if self.unavailable.contains(team) {
            return None;
        }
        match self.team(ctx, team) {
            Ok(_) => self.teams.get(team).map(Vec::as_slice),
            Err(err) => {
                ctx.ui.warn(&style::strip_controls(&format!(
                    "Could not fetch the members of team {team} ({err}). User IDs are shown unresolved."
                )));
                self.unavailable.insert(team.to_owned());
                None
            }
        }
    }

    /// Annotation never fails the command: without a member list the IDs
    /// themselves are shown.
    pub fn annotated(&mut self, ctx: &Context, ticket: Value) -> Value {
        let team = ticket
            .get("teamKey")
            .and_then(Value::as_str)
            .filter(|_| has_user_ids(&ticket))
            .map(str::to_owned);
        let members = team
            .and_then(|team| self.team_or_warn(ctx, &team))
            .unwrap_or_default();
        annotated_with(ticket, members)
    }

    /// The members to name the authors of one ticket's comments with. Like
    /// `annotated`, this never fails the command.
    pub fn for_comments(
        &mut self,
        ctx: &Context,
        team: Option<&str>,
        comments: &[Value],
    ) -> &[Member] {
        let Some(comment) = comments.iter().find(|comment| has_author(comment)) else {
            return &[];
        };
        let team = match team {
            Some(team) => team.to_owned(),
            None => match team_of_commented_ticket(ctx, comment) {
                Ok(team) => team,
                Err(err) => {
                    ctx.ui.warn(&style::strip_controls(&format!(
                        "Could not determine the team of the commented ticket ({err}). User IDs are shown unresolved."
                    )));
                    return &[];
                }
            },
        };
        self.team_or_warn(ctx, &team).unwrap_or_default()
    }

    pub fn filter_ids(
        &mut self,
        ctx: &Context,
        raw: &str,
        teams: &[String],
    ) -> Result<HashSet<String>, CliError> {
        let names = parse_names(raw)?;
        if teams.is_empty() {
            return Ok(HashSet::new());
        }
        let mut members = Vec::new();
        if names.iter().any(|name| name != ME) {
            for team in teams {
                members.extend_from_slice(self.team(ctx, team)?);
            }
        }
        let me = current_user_if_named(ctx, &names)?;
        let scope = match teams {
            [team] => format!("team {team}"),
            _ => "the teams of the listed tickets".to_owned(),
        };
        matching_ids(&names, &members, me.as_deref(), &scope)
    }
}

pub fn parse_names(raw: &str) -> Result<Vec<String>, CliError> {
    let names: Vec<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect();
    if names.is_empty() {
        return Err(CliError::usage(
            "--assignee requires a display name, a user ID or \"me\"",
        ));
    }
    Ok(names)
}

fn current_user_if_named(ctx: &Context, names: &[String]) -> Result<Option<String>, CliError> {
    if !names.iter().any(|name| name == ME) {
        return Ok(None);
    }
    endpoints::userinfo(ctx)?
        .get("id")
        .and_then(Value::as_str)
        .map(|id| Some(id.to_owned()))
        .ok_or_else(|| CliError::usage("The server returned user info without an id"))
}

/// A user ID wins over display names: anyone can set a display name that
/// equals someone else's ID, which would otherwise make that ID ambiguous.
fn named<'a>(members: &'a [Member], name: &str) -> Vec<&'a Member> {
    if let Some(member) = members.iter().find(|m| m.user_id == name) {
        return vec![member];
    }
    members.iter().filter(|m| m.display_name == name).collect()
}

fn not_found(name: &str, scope: &str) -> CliError {
    CliError::usage(format!(
        "No member named \"{name}\" in {scope}. Run `lt teams members <team>` to see the members."
    ))
}

/// Every member a name matches, since a filter that shows too much is
/// harmless.
pub fn matching_ids(
    names: &[String],
    members: &[Member],
    me: Option<&str>,
    scope: &str,
) -> Result<HashSet<String>, CliError> {
    let scope = &style::strip_controls(scope);
    let mut ids = HashSet::new();
    for name in names {
        if name == ME {
            ids.extend(me.map(str::to_owned));
            continue;
        }
        let found = named(members, name);
        if found.is_empty() {
            return Err(not_found(name, scope));
        }
        ids.extend(found.into_iter().map(|m| m.user_id.clone()));
    }
    Ok(ids)
}

/// Each name must pick exactly one member: assigning everyone who shares a
/// display name would hand the ticket to people nobody meant.
pub fn assignable_ids(
    names: &[String],
    members: &[Member],
    me: Option<&str>,
    scope: &str,
) -> Result<Vec<String>, CliError> {
    let scope = &style::strip_controls(scope);
    let mut ids: Vec<String> = Vec::new();
    for name in names {
        let id = if name == ME {
            let Some(me) = me else {
                return Err(CliError::usage("Could not determine the current user"));
            };
            if !members.iter().any(|m| m.user_id == me) {
                return Err(CliError::usage(format!("You are not a member of {scope}")));
            }
            me.to_owned()
        } else {
            match named(members, name).as_slice() {
                [] => return Err(not_found(name, scope)),
                [member] => member.user_id.clone(),
                found => {
                    return Err(CliError::usage(format!(
                        "\"{name}\" matches {} members in {scope}. Specify the user ID instead (see `lt teams members <team>`).",
                        found.len()
                    )));
                }
            }
        };
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(ids)
}

/// Assignees are resolved against the project's members, which is exactly
/// who the server lets a ticket be assigned to.
pub fn resolve_assignees(
    ctx: &Context,
    raw: &str,
    team: &str,
    project: &str,
) -> Result<Vec<String>, CliError> {
    let names = parse_names(raw)?;
    let members = parse_members(&endpoints::project_members(ctx, team, project)?);
    let me = current_user_if_named(ctx, &names)?;
    assignable_ids(
        &names,
        &members,
        me.as_deref(),
        &format!("{team}/{project}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn member(user_id: &str, display_name: &str) -> Member {
        Member {
            user_id: user_id.into(),
            display_name: display_name.into(),
        }
    }

    fn names(raw: &str) -> Vec<String> {
        parse_names(raw).unwrap()
    }

    fn keys(value: &Value) -> Vec<String> {
        value.as_object().unwrap().keys().cloned().collect()
    }

    #[test]
    fn annotation_places_names_next_to_the_ids_and_keeps_the_ids() {
        let ticket = json!({
            "id": "t", "ownerId": "u1", "title": "T", "assigneeIds": ["u1", "u2"], "tagIds": []
        });
        let ticket = annotated_with(ticket, &[member("u1", "Alice"), member("u2", "Bob")]);

        assert_eq!(
            keys(&ticket),
            [
                "id",
                "ownerId",
                "owner",
                "title",
                "assigneeIds",
                "assignees",
                "tagIds"
            ]
        );
        assert_eq!(ticket["owner"], "Alice");
        assert_eq!(ticket["assignees"], json!(["Alice", "Bob"]));
        assert_eq!(ticket["assigneeIds"], json!(["u1", "u2"]));
    }

    #[test]
    fn annotation_shows_unknown_ids_as_they_are_and_a_missing_owner_as_null() {
        let ticket = json!({"ownerId": null, "assigneeIds": ["gone"]});
        let ticket = annotated_with(ticket, &[]);
        assert_eq!(ticket["owner"], Value::Null);
        assert_eq!(ticket["assignees"], json!(["gone"]));
    }

    #[test]
    fn annotation_shows_the_id_of_a_member_without_a_display_name() {
        let ticket = json!({"assigneeIds": ["u1"]});
        let ticket = annotated_with(ticket, &parse_members(&[json!({"userId": "u1"})]));
        assert_eq!(ticket["assignees"], json!(["u1"]));
    }

    #[test]
    fn annotation_adds_nothing_the_server_did_not_send_ids_for() {
        let ticket = json!({"id": "t"});
        let ticket = annotated_with(ticket, &[member("u1", "Alice")]);
        assert_eq!(ticket, json!({"id": "t"}));
    }

    #[test]
    fn a_comment_gets_the_author_name_right_after_the_id_and_keeps_the_id() {
        let comment = json!({"id": "c", "userId": "u1", "message": "hi"});
        assert_eq!(
            comment_annotated_with(comment, &[member("u1", "Alice")]).to_string(),
            r#"{"id":"c","userId":"u1","user":"Alice","message":"hi"}"#
        );
    }

    #[test]
    fn a_comment_without_a_known_author_shows_the_id_or_null() {
        let members = [member("blank", "")];
        for id in [json!("gone"), json!("blank"), Value::Null] {
            let comment = comment_annotated_with(json!({"userId": id}), &members);
            assert_eq!(comment, json!({"userId": id, "user": id}));
        }
    }

    #[test]
    fn the_author_name_replaces_a_user_sent_by_the_server_wherever_it_is() {
        for comment in [
            json!({"user": 1, "userId": "u1", "z": 1}),
            json!({"userId": "u1", "z": 1, "user": 1}),
        ] {
            assert_eq!(
                comment_annotated_with(comment, &[member("u1", "Alice")]).to_string(),
                r#"{"userId":"u1","user":"Alice","z":1}"#
            );
        }
    }

    #[test]
    fn a_comment_without_a_user_id_field_is_left_as_it_is() {
        for comment in [json!({"id": "c"}), json!("c")] {
            assert_eq!(comment_annotated_with(comment.clone(), &[]), comment);
        }
    }

    #[test]
    fn members_without_a_user_id_are_skipped() {
        let members = parse_members(&[
            json!({"userId": "u1", "displayName": "Alice"}),
            json!({"displayName": "Nobody"}),
        ]);
        assert_eq!(members, [member("u1", "Alice")]);
    }

    #[test]
    fn names_are_comma_separated_and_trimmed() {
        assert_eq!(names(" Alice , me,,"), ["Alice", "me"]);
        assert!(parse_names(" , ").is_err());
    }

    #[test]
    fn a_filter_keeps_every_member_sharing_a_display_name() {
        let members = [
            member("u1", "Sam"),
            member("u2", "Sam"),
            member("u3", "Kim"),
        ];
        let ids = matching_ids(&names("Sam,me"), &members, Some("u9"), "team t").unwrap();
        assert_eq!(ids, HashSet::from(["u1", "u2", "u9"].map(str::to_owned)));
    }

    #[test]
    fn a_filter_rejects_a_name_nobody_has() {
        let err = matching_ids(&names("Zed"), &[], None, "team t").unwrap_err();
        assert!(
            err.to_string()
                .contains("No member named \"Zed\" in team t")
        );
    }

    #[test]
    fn a_filter_error_shows_the_scope_without_control_characters() {
        let err = matching_ids(&names("Zed"), &[], None, "team t\n\u{202e}x").unwrap_err();
        assert!(err.to_string().contains("in team t??x."));
    }

    #[test]
    fn assigning_errors_show_the_scope_without_control_characters() {
        let scope = "t/p\r\n✓ Ticket deleted";
        let shared = [member("u1", "Sam"), member("u2", "Sam")];
        let errors = [
            assignable_ids(&names("Zed"), &[], None, scope).unwrap_err(),
            assignable_ids(&names("Sam"), &shared, None, scope).unwrap_err(),
            assignable_ids(&names("me"), &[], Some("u9"), scope).unwrap_err(),
        ];
        for err in errors {
            let message = err.to_string();
            assert!(!message.contains(['\n', '\r']), "{message:?}");
            assert!(message.contains("t/p??✓ Ticket deleted"), "{message:?}");
        }
    }

    #[test]
    fn assigning_refuses_a_display_name_shared_by_several_members() {
        let members = [member("u1", "Sam"), member("u2", "Sam")];
        let err = assignable_ids(&names("Sam"), &members, None, "t/p").unwrap_err();
        assert!(err.to_string().contains("\"Sam\" matches 2 members in t/p"));
        assert_eq!(
            assignable_ids(&names("u2"), &members, None, "t/p").unwrap(),
            ["u2"]
        );
    }

    #[test]
    fn a_user_id_wins_over_a_display_name_that_copies_it() {
        let members = [member("u1", "Alice"), member("u2", "u1")];
        assert_eq!(
            assignable_ids(&names("u1"), &members, None, "t/p").unwrap(),
            ["u1"]
        );
        let ids = matching_ids(&names("u1"), &members, None, "team t").unwrap();
        assert_eq!(ids, HashSet::from(["u1".to_owned()]));
    }

    #[test]
    fn assigning_me_without_a_known_current_user_is_an_error_about_the_user() {
        let err = assignable_ids(&names("me"), &[member("u1", "Alice")], None, "t/p").unwrap_err();
        assert!(
            err.to_string()
                .contains("Could not determine the current user")
        );
    }

    #[test]
    fn assigning_resolves_me_only_for_a_project_member_and_drops_duplicates() {
        let members = [member("u1", "Alice")];
        assert_eq!(
            assignable_ids(&names("me,Alice"), &members, Some("u1"), "t/p").unwrap(),
            ["u1"]
        );
        let err = assignable_ids(&names("me"), &members, Some("u9"), "t/p").unwrap_err();
        assert!(err.to_string().contains("You are not a member of t/p"));
    }
}
