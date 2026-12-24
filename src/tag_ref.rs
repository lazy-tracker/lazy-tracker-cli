//! Tag names are not unique within a project, so a tag can also be given by its ID.

use serde_json::Value;

use crate::error::CliError;
use crate::output::style;

struct Tag<'a> {
    id: &'a str,
    name: &'a str,
}

fn tags_of(values: &[Value]) -> Vec<Tag<'_>> {
    values
        .iter()
        .filter_map(|v| {
            Some(Tag {
                id: v.get("id")?.as_str()?,
                name: v.get("name")?.as_str()?,
            })
        })
        .collect()
}

fn joined<'a>(items: impl Iterator<Item = &'a str>) -> String {
    items
        .map(style::strip_controls)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The API does not promise a format for tag IDs.
pub fn match_tag_ids(tags: &[Value], inputs: &[String]) -> Result<Vec<String>, CliError> {
    let tags = tags_of(tags);
    let mut ids: Vec<String> = Vec::new();
    let mut unknown: Vec<&str> = Vec::new();

    for input in inputs {
        let by_name: Vec<&Tag> = tags.iter().filter(|t| t.name == input).collect();
        if by_name.len() > 1 {
            return Err(CliError::usage(format!(
                "Tag name \"{input}\" is ambiguous in this project. Specify the tag ID instead: {}",
                joined(by_name.iter().map(|t| t.id))
            )));
        }
        let by_id = tags.iter().find(|t| t.id == input);
        let id = match (by_name.first().copied(), by_id) {
            (Some(named), Some(other)) if named.id != other.id => {
                return Err(CliError::usage(format!(
                    "Ambiguous tag: {input} matches one tag by name and another by ID."
                )));
            }
            (Some(tag), _) | (None, Some(tag)) => tag.id,
            (None, None) => {
                unknown.push(input);
                continue;
            }
        };
        if !ids.iter().any(|known| known == id) {
            ids.push(id.to_owned());
        }
    }

    if unknown.is_empty() {
        return Ok(ids);
    }
    let hint = if tags.is_empty() {
        "This project has no tags.".to_owned()
    } else {
        format!("Available tags: {}", joined(tags.iter().map(|t| t.name)))
    };
    Err(CliError::usage(format!(
        "Unknown tag: {}. {hint}",
        unknown.join(", ")
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tags() -> Vec<Value> {
        vec![
            json!({"id": "id-bug", "name": "bug"}),
            json!({"id": "id-frontend", "name": "frontend"}),
            json!({"id": "id-backend", "name": "backend"}),
        ]
    }

    fn inputs(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| (*v).to_owned()).collect()
    }

    fn error(tags: &[Value], values: &[&str]) -> String {
        match_tag_ids(tags, &inputs(values))
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn names_resolve_to_ids_in_the_order_given() {
        assert_eq!(
            match_tag_ids(&tags(), &inputs(&["frontend", "bug"])).unwrap(),
            ["id-frontend", "id-bug"]
        );
    }

    #[test]
    fn an_id_is_accepted_when_no_tag_has_that_name() {
        assert_eq!(
            match_tag_ids(&tags(), &inputs(&["id-backend"])).unwrap(),
            ["id-backend"]
        );
    }

    #[test]
    fn a_name_that_is_also_its_own_id_is_not_ambiguous() {
        let tags = vec![json!({"id": "same", "name": "same"})];
        assert_eq!(match_tag_ids(&tags, &inputs(&["same"])).unwrap(), ["same"]);
    }

    #[test]
    fn input_matching_one_tag_by_name_and_another_by_id_is_rejected() {
        let tags = vec![
            json!({"id": "id-a", "name": "id-b"}),
            json!({"id": "id-b", "name": "other"}),
        ];
        assert_eq!(
            error(&tags, &["id-b"]),
            "Ambiguous tag: id-b matches one tag by name and another by ID."
        );
    }

    #[test]
    fn a_tag_given_more_than_once_is_sent_once() {
        assert_eq!(
            match_tag_ids(&tags(), &inputs(&["bug", "bug"])).unwrap(),
            ["id-bug"]
        );
        assert_eq!(
            match_tag_ids(&tags(), &inputs(&["bug", "id-bug", "frontend"])).unwrap(),
            ["id-bug", "id-frontend"]
        );
    }

    #[test]
    fn an_unknown_tag_is_rejected_with_the_available_names() {
        assert_eq!(
            error(&tags(), &["bug", "docs"]),
            "Unknown tag: docs. Available tags: bug, frontend, backend"
        );
    }

    #[test]
    fn every_unknown_tag_is_reported_in_one_error() {
        assert!(error(&tags(), &["docs", "bug", "infra"]).starts_with("Unknown tag: docs, infra."));
    }

    #[test]
    fn an_unknown_tag_in_a_project_without_tags_says_so() {
        assert_eq!(
            error(&[], &["bug"]),
            "Unknown tag: bug. This project has no tags."
        );
    }

    #[test]
    fn a_name_shared_by_several_tags_is_rejected_with_their_ids() {
        let tags = vec![
            json!({"id": "id-1", "name": "dup"}),
            json!({"id": "id-2", "name": "dup"}),
        ];
        assert_eq!(
            error(&tags, &["dup"]),
            "Tag name \"dup\" is ambiguous in this project. Specify the tag ID instead: id-1, id-2"
        );
    }

    #[test]
    fn names_match_case_sensitively() {
        assert!(error(&tags(), &["Bug"]).starts_with("Unknown tag: Bug."));
    }

    #[test]
    fn tag_names_from_the_server_are_listed_without_control_characters() {
        let tags = vec![json!({"id": "x", "name": "evil\nline"})];
        assert!(!error(&tags, &["bug"]).contains('\n'));
    }

    #[test]
    fn no_requested_tags_resolve_to_no_ids() {
        assert!(match_tag_ids(&tags(), &[]).unwrap().is_empty());
    }
}
