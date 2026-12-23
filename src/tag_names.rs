//! Tickets carry tag IDs only; tag names come from each project's tag list.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::api::endpoints;
use crate::context::Context;
use crate::error::CliError;
use crate::output::style;

fn tag_name<'a>(tags: &'a [Value], id: &str) -> Option<&'a str> {
    tags.iter()
        .find(|tag| tag.get("id").and_then(Value::as_str) == Some(id))?
        .get("name")?
        .as_str()
        .filter(|name| !name.is_empty())
}

/// Like the member names, tag names are added next to the IDs, and IDs
/// without a known tag are passed through as they are.
fn annotated_with(mut ticket: Value, tags: &[Value]) -> Value {
    let Some(fields) = ticket.as_object_mut() else {
        return ticket;
    };
    let Some(ids_at) = fields.keys().position(|key| key == "tagIds") else {
        return ticket;
    };
    let Some(ids) = fields["tagIds"].as_array() else {
        return ticket;
    };
    let names = ids
        .iter()
        .map(|id| {
            id.as_str()
                .and_then(|id| tag_name(tags, id))
                .map_or_else(|| id.clone(), Value::from)
        })
        .collect();
    fields.shift_insert(ids_at + 1, "tags".to_owned(), Value::Array(names));
    ticket
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ProjectKey {
    team: String,
    project: String,
}

fn project_to_look_up(ticket: &Value) -> Option<ProjectKey> {
    let key = |name: &str| ticket.get(name)?.as_str().map(str::to_owned);
    ticket
        .get("tagIds")?
        .as_array()
        .filter(|ids| !ids.is_empty())?;
    Some(ProjectKey {
        team: key("teamKey")?,
        project: key("projectKey")?,
    })
}

/// Projects whose list could not be fetched are remembered so that a listing
/// across many tickets warns once per project.
#[derive(Default)]
pub struct TagDirectory {
    projects: HashMap<ProjectKey, Vec<Value>>,
    unavailable: HashSet<ProjectKey>,
}

impl TagDirectory {
    pub fn project(
        &mut self,
        ctx: &Context,
        team: &str,
        project: &str,
    ) -> Result<&[Value], CliError> {
        let key = ProjectKey {
            team: team.to_owned(),
            project: project.to_owned(),
        };
        if !self.projects.contains_key(&key) {
            let tags = endpoints::tags(ctx, team, project)?;
            self.projects.insert(key.clone(), tags);
        }
        Ok(&self.projects[&key])
    }

    fn project_or_warn(&mut self, ctx: &Context, key: &ProjectKey) -> Option<&[Value]> {
        if self.unavailable.contains(key) {
            return None;
        }
        match self.project(ctx, &key.team, &key.project) {
            Ok(_) => self.projects.get(key).map(Vec::as_slice),
            Err(err) => {
                ctx.ui.warn(&style::strip_controls(&format!(
                    "Could not fetch the tags of project {}/{} ({err}). Tag IDs are shown unresolved.",
                    key.team, key.project
                )));
                self.unavailable.insert(key.clone());
                None
            }
        }
    }

    /// Annotation never fails the command: without a tag list the IDs
    /// themselves are shown.
    pub fn annotated(&mut self, ctx: &Context, ticket: Value) -> Value {
        let tags = project_to_look_up(&ticket)
            .and_then(|key| self.project_or_warn(ctx, &key))
            .unwrap_or_default();
        annotated_with(ticket, tags)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tags() -> Vec<Value> {
        vec![
            json!({"id": "id-bug", "name": "bug"}),
            json!({"id": "id-ui", "name": "frontend"}),
        ]
    }

    #[test]
    fn names_go_right_after_the_ids_in_the_order_of_the_ids() {
        let ticket = json!({"id": "t", "tagIds": ["id-ui", "id-bug"], "newField": 1});
        assert_eq!(
            annotated_with(ticket, &tags()).to_string(),
            r#"{"id":"t","tagIds":["id-ui","id-bug"],"tags":["frontend","bug"],"newField":1}"#
        );
    }

    #[test]
    fn an_id_without_a_usable_name_is_shown_as_it_is() {
        let tags = [
            json!({"id": "blank", "name": ""}),
            json!({"id": "nameless"}),
        ];
        let ticket = json!({"tagIds": ["gone", "blank", "nameless"]});
        assert_eq!(
            annotated_with(ticket, &tags)["tags"],
            json!(["gone", "blank", "nameless"])
        );
    }

    #[test]
    fn a_ticket_without_tags_gets_an_empty_list() {
        assert_eq!(
            annotated_with(json!({"tagIds": []}), &[]),
            json!({"tagIds": [], "tags": []})
        );
    }

    #[test]
    fn nothing_is_added_when_the_server_sent_no_list_of_ids() {
        for ticket in [json!({"id": "t"}), json!({"tagIds": null}), json!("t")] {
            assert_eq!(annotated_with(ticket.clone(), &tags()), ticket);
        }
    }
}
