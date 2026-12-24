use serde_json::{Map, Value, json};

use crate::api::endpoints::{
    self, Anchor, AnchorPlacement, TicketCreateRequest, TicketUpdateRequest,
};
use crate::cli::{
    TicketTarget, TicketsCommand, TicketsCreateArgs, TicketsListArgs, TicketsUpdateArgs,
};
use crate::commands::teams::text;
use crate::commands::with_spinner;
use crate::config::project_file::{TeamProject, resolve_team_project};
use crate::context::Context;
use crate::error::CliError;
use crate::members::{Directory, resolve_assignees};
use crate::output::json::{print_json, print_stdout};
use crate::output::prompt::{confirm, ensure_can_confirm};
use crate::output::style;
use crate::output::table::{Header, render};
use crate::tag_names::TagDirectory;
use crate::tag_ref;
use crate::ticket_ref::{self, is_ticket_number, scope_fields};

const DEFAULT_COLUMNS: [&str; 6] = [
    "ticketNumber",
    "title",
    "state",
    "projectKey",
    "teamKey",
    "assignees",
];
const CREATE_TYPES: [&str; 2] = ["normal", "release"];
const CREATE_STATES: [&str; 3] = ["unscheduled", "created", "started"];
const UPDATE_STATES: [&str; 6] = [
    "created",
    "started",
    "finished",
    "delivered",
    "accepted",
    "rejected",
];

#[derive(Default)]
struct Names {
    members: Directory,
    tags: TagDirectory,
}

impl Names {
    fn annotated(&mut self, ctx: &Context, ticket: Value) -> Value {
        let ticket = self.members.annotated(ctx, ticket);
        self.tags.annotated(ctx, ticket)
    }
}

pub fn run(ctx: &Context, command: TicketsCommand) -> Result<(), CliError> {
    match command {
        TicketsCommand::List(args) => list(ctx, &args),
        TicketsCommand::Show(target) => show(ctx, &target),
        TicketsCommand::Create(args) => create(ctx, args),
        TicketsCommand::Update(args) => update(ctx, args),
        TicketsCommand::Delete { target, force } => delete(ctx, &target, force),
    }
}

fn list(ctx: &Context, args: &TicketsListArgs) -> Result<(), CliError> {
    let resolved = resolve_team_project(
        args.team.as_deref(),
        args.project.as_deref(),
        &ctx.project_file_search(),
        &ctx.settings,
    )?;
    if resolved.is_none() && args.project.is_some() && args.team.is_none() {
        ctx.ui
            .warn("--project requires --team. Ignoring --project option.");
    }

    let (tickets, scope) = with_spinner(
        ctx,
        "Fetching tickets...",
        "Failed to fetch tickets",
        || {
            Ok(match (&resolved, args.team.as_deref()) {
                (Some(tp), _) => (
                    endpoints::project_tickets(ctx, &tp.team, &tp.project)?,
                    scope_fields(Some(tp)),
                ),
                (None, Some(team)) => (
                    endpoints::team_tickets(ctx, team)?,
                    Map::from_iter([("team".to_owned(), Value::String(team.to_owned()))]),
                ),
                (None, None) => (endpoints::tickets(ctx)?, Map::new()),
            })
        },
    )?;

    let matches = |ticket: &Value, key: &str, wanted: &Option<String>| {
        wanted
            .as_deref()
            .is_none_or(|w| ticket.get(key).and_then(Value::as_str) == Some(w))
    };
    let mut tickets: Vec<Value> = tickets
        .into_iter()
        .filter(|t| matches(t, "state", &args.state) && matches(t, "listType", &args.list_type))
        .collect();

    let mut names = Names::default();
    if let Some(raw) = &args.assignee {
        let teams = match (&resolved, args.team.as_deref()) {
            (Some(tp), _) => vec![tp.team.clone()],
            (None, Some(team)) => vec![team.to_owned()],
            (None, None) => {
                let mut keys: Vec<String> = tickets.iter().map(|t| text(t, "teamKey")).collect();
                keys.sort();
                keys.dedup();
                keys.retain(|k| !k.is_empty());
                keys
            }
        };
        let wanted = with_spinner(
            ctx,
            "Resolving assignees...",
            "Failed to resolve assignees",
            || names.members.filter_ids(ctx, raw, &teams),
        )?;
        tickets.retain(|t| {
            t.get("assigneeIds")
                .and_then(Value::as_array)
                .is_some_and(|ids| {
                    ids.iter()
                        .filter_map(Value::as_str)
                        .any(|id| wanted.contains(id))
                })
        });
    }
    let columns: Option<Vec<String>> = args.table.then(|| match &args.columns {
        Some(cols) => cols.split(',').map(|c| c.trim().to_owned()).collect(),
        None => DEFAULT_COLUMNS.map(str::to_owned).to_vec(),
    });
    let shows = |wanted: &[&str]| {
        columns
            .as_ref()
            .is_none_or(|cols| cols.iter().any(|c| wanted.contains(&c.as_str())))
    };
    if shows(&["assignees", "owner"]) {
        tickets = tickets
            .into_iter()
            .map(|ticket| names.members.annotated(ctx, ticket))
            .collect();
    }
    if shows(&["tags"]) {
        tickets = tickets
            .into_iter()
            .map(|ticket| names.tags.annotated(ctx, ticket))
            .collect();
    }
    ctx.ui
        .succeed_spinner(&format!("Found {} ticket(s)", tickets.len()));

    if let Some(columns) = columns {
        print_stdout(&ticket_table(&tickets, &columns), ctx.ui.color());
        return Ok(());
    }

    let mut output = scope;
    output.insert("count".into(), json!(tickets.len()));
    output.insert("tickets".into(), Value::Array(tickets));
    print_json(&Value::Object(output));
    Ok(())
}

fn column_label(column: &str) -> &str {
    match column {
        "id" => "ID",
        "ticketNumber" => "#",
        "title" => "Title",
        "state" => "State",
        "listType" => "List Type",
        "point" => "Points",
        "projectKey" => "Project",
        "teamKey" => "Team",
        "ticketType" => "Type",
        "assignees" => "Assignees",
        "owner" => "Owner",
        "tags" => "Tags",
        other => other,
    }
}

fn column_value(ticket: &Value, column: &str) -> String {
    match column {
        "title" => {
            let title = text(ticket, "title");
            if title.chars().count() > 50 {
                format!("{}...", title.chars().take(47).collect::<String>())
            } else {
                title
            }
        }
        "point" => match ticket.get("point") {
            None | Some(Value::Null) => "-".to_owned(),
            Some(_) => text(ticket, "point"),
        },
        "assignees" | "tags" => match ticket.get(column).and_then(Value::as_array) {
            Some(names) if !names.is_empty() => names
                .iter()
                .map(|n| n.as_str().map_or_else(|| n.to_string(), str::to_owned))
                .collect::<Vec<_>>()
                .join(", "),
            _ => "-".to_owned(),
        },
        "owner" => match ticket.get("owner").and_then(Value::as_str) {
            Some(owner) => owner.to_owned(),
            None => "-".to_owned(),
        },
        "id" | "ticketNumber" | "state" | "listType" | "projectKey" | "teamKey" | "ticketType" => {
            text(ticket, column)
        }
        _ => "-".to_owned(),
    }
}

fn ticket_table(tickets: &[Value], columns: &[String]) -> String {
    if tickets.is_empty() {
        return "No tickets found.".to_owned();
    }
    let headers: Vec<&str> = columns.iter().map(|c| column_label(c)).collect();
    let rows: Vec<Vec<String>> = tickets
        .iter()
        .map(|t| columns.iter().map(|c| column_value(t, c)).collect())
        .collect();
    render(&headers, &rows, Header::Plain)
}

fn show(ctx: &Context, target: &TicketTarget) -> Result<(), CliError> {
    let (ticket, scope) =
        with_spinner(ctx, "Fetching ticket...", "Failed to fetch ticket", || {
            ticket_ref::fetch_ticket(
                ctx,
                &target.ticket,
                target.team.as_deref(),
                target.project.as_deref(),
            )
        })?;
    let ticket = Names::default().annotated(ctx, ticket);
    ctx.ui.succeed_spinner("Ticket loaded");

    let mut output = scope_fields(scope.as_ref());
    output.insert("ticket".into(), ticket);
    print_json(&Value::Object(output));
    Ok(())
}

fn one_of(value: &str, allowed: &[&str], what: &str) -> Result<(), CliError> {
    if allowed.contains(&value) {
        return Ok(());
    }
    Err(CliError::usage(format!(
        "{what}: {value}. Must be one of: {}",
        allowed.join(", ")
    )))
}

fn parse_point(raw: &str) -> Option<i32> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok()
}

fn is_release_date(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() == 10
        && bytes.iter().enumerate().all(|(i, b)| match i {
            4 | 7 => *b == b'-',
            _ => b.is_ascii_digit(),
        })
}

// The backend stores list_type as sent and defaults to current_backlog when it is omitted.
fn list_type_for_state(state: &str) -> &'static str {
    match state {
        "unscheduled" => "icebox",
        _ => "current_backlog",
    }
}

fn create(ctx: &Context, args: TicketsCreateArgs) -> Result<(), CliError> {
    let scope = resolve_team_project(
        args.team.as_deref(),
        args.project.as_deref(),
        &ctx.project_file_search(),
        &ctx.settings,
    )?
    .ok_or_else(|| {
        CliError::usage(
            "Team and project are required. Create .lazy-tracker.json or specify --team and --project options.",
        )
    })?;
    ticket_ref::announce_file_scope(ctx, &scope);

    let mut names = Names::default();
    let ticket = with_spinner(ctx, "Creating ticket...", "Failed to create ticket", || {
        one_of(&args.ticket_type, &CREATE_TYPES, "Invalid ticket type")?;
        one_of(&args.state, &CREATE_STATES, "Invalid initial state")?;
        let anchor_target = parse_anchor_target(&args)?;

        let point = match args.point.as_deref().filter(|p| !p.is_empty()) {
            Some(raw) => Some(
                parse_point(raw)
                    .ok_or_else(|| CliError::usage("Points must be a non-negative integer"))?,
            ),
            None => None,
        };
        let release_date = match args.release_date.as_deref().filter(|d| !d.is_empty()) {
            Some(date) if is_release_date(date) => Some(date.to_owned()),
            Some(_) => {
                return Err(CliError::usage("Release date must be in YYYY-MM-DD format"));
            }
            None => None,
        };
        let tag_ids = if args.tags.is_empty() {
            Vec::new()
        } else {
            tag_ref::match_tag_ids(
                names.tags.project(ctx, &scope.team, &scope.project)?,
                &args.tags,
            )?
        };

        let assignee_ids = match &args.assignee {
            Some(raw) => resolve_assignees(ctx, raw, &scope.team, &scope.project)?,
            None => Vec::new(),
        };

        let anchor = anchor_target
            .map(|(target, placement)| {
                ticket_ref::resolve_ticket_id_in(ctx, target, &scope)
                    .map_err(|err| name_missing_anchor(err, target, &placement, &scope))
                    .map(|ticket_id| Anchor {
                        ticket_id,
                        placement,
                    })
            })
            .transpose()?;

        let request = TicketCreateRequest {
            title: args.title.clone(),
            description: args.description.clone().unwrap_or_default(),
            ticket_type: args.ticket_type.clone(),
            state: args.state.clone(),
            list_type: list_type_for_state(&args.state).to_owned(),
            assignee_ids,
            tag_ids,
            point,
            release_date,
            anchor,
        };
        let ticket = endpoints::create_ticket(ctx, &scope.team, &scope.project, &request)?;
        Ok(names.annotated(ctx, ticket))
    })?;
    ctx.ui.succeed_spinner("Ticket created");

    print_json(&json!({
        "team": scope.team,
        "project": scope.project,
        "ticket": ticket,
    }));
    Ok(())
}

fn parse_anchor_target(
    args: &TicketsCreateArgs,
) -> Result<Option<(&str, AnchorPlacement)>, CliError> {
    let (flag, raw, placement) = match (args.above.as_deref(), args.below.as_deref()) {
        (Some(raw), _) => ("--above", raw, AnchorPlacement::Above),
        (_, Some(raw)) => ("--below", raw, AnchorPlacement::Below),
        _ => return Ok(None),
    };
    match raw.trim() {
        "" => Err(CliError::usage(format!(
            "{flag} requires a ticket number or ID"
        ))),
        target => Ok(Some((target, placement))),
    }
}

fn name_missing_anchor(
    err: CliError,
    target: &str,
    placement: &AnchorPlacement,
    scope: &TeamProject,
) -> CliError {
    let flag = match placement {
        AnchorPlacement::Above => "--above",
        AnchorPlacement::Below => "--below",
    };
    match err {
        CliError::Api {
            status: 404, body, ..
        } => CliError::Api {
            message: format!(
                "{flag}: ticket {target} was not found in team {} / project {}",
                scope.team, scope.project
            ),
            status: 404,
            body,
        },
        other => other,
    }
}

fn build_update(args: &TicketsUpdateArgs) -> Result<Option<TicketUpdateRequest>, CliError> {
    let mut request = TicketUpdateRequest {
        title: args.title.clone(),
        description: args.description.clone(),
        ..TicketUpdateRequest::default()
    };

    if let Some(state) = &args.state {
        one_of(state, &UPDATE_STATES, "Invalid state")?;
        request.state = Some(state.clone());
    }
    if let Some(raw) = &args.point {
        request.point = Some(match raw.as_str() {
            "null" => None,
            _ => Some(parse_point(raw).ok_or_else(|| {
                CliError::usage("Points must be a non-negative integer or \"null\"")
            })?),
        });
    }
    if let Some(raw) = &args.release_date {
        request.release_date = Some(match raw.as_str() {
            "null" => None,
            date if is_release_date(date) => Some(date.to_owned()),
            _ => {
                return Err(CliError::usage(
                    "Release date must be in YYYY-MM-DD format or \"null\"",
                ));
            }
        });
    }

    let changed = request.title.is_some()
        || request.description.is_some()
        || request.state.is_some()
        || request.point.is_some()
        || request.release_date.is_some();
    Ok(changed.then_some(request))
}

fn lookup_number(ctx: &Context, target: &TicketTarget) -> Result<(Value, TeamProject), CliError> {
    let scope = ticket_ref::resolve_scope(ctx, target.team.as_deref(), target.project.as_deref())?;
    let ticket = with_spinner(ctx, "Looking up ticket...", "Ticket not found", || {
        endpoints::ticket_by_number(ctx, &scope.team, &scope.project, &target.ticket)
    })?;
    ctx.ui
        .succeed_spinner(&format!("Found ticket #{}", target.ticket));
    Ok((ticket, scope))
}

fn ticket_scope(ticket: &Value) -> Result<(String, String), CliError> {
    let (team, project) = (text(ticket, "teamKey"), text(ticket, "projectKey"));
    if team.is_empty() || project.is_empty() {
        return Err(CliError::usage(
            "The server returned a ticket without its team or project",
        ));
    }
    Ok((team, project))
}

/// Names are looked up in the ticket's own project: a UUID may point outside
/// the project the options or project file would pick.
fn ticket_assignees(ctx: &Context, ticket: &Value, raw: &str) -> Result<Vec<String>, CliError> {
    let (team, project) = ticket_scope(ticket)?;
    resolve_assignees(ctx, raw, &team, &project)
}

fn reject_tag_in_both_flags(args: &TicketsUpdateArgs) -> Result<(), CliError> {
    match args.tags.iter().find(|t| args.remove_tags.contains(t)) {
        Some(tag) => Err(CliError::usage(format!(
            "Tag {} is given to both --tag and --remove-tag",
            style::strip_controls(tag)
        ))),
        None => Ok(()),
    }
}

fn apply_tag_changes(current: &[String], add: &[String], remove: &[String]) -> Option<Vec<String>> {
    let mut next: Vec<String> = current
        .iter()
        .filter(|id| !remove.contains(id))
        .cloned()
        .collect();
    for id in add {
        if !next.contains(id) {
            next.push(id.clone());
        }
    }
    (next != current).then_some(next)
}

/// Tags are looked up in the ticket's own project for the same reason as assignees.
fn ticket_tag_ids(
    ctx: &Context,
    directory: &mut TagDirectory,
    ticket: &Value,
    args: &TicketsUpdateArgs,
) -> Result<Option<Vec<String>>, CliError> {
    let (team, project) = ticket_scope(ticket)?;
    let current: Vec<String> = ticket
        .get("tagIds")
        .and_then(Value::as_array)
        .and_then(|ids| {
            ids.iter()
                .map(|id| id.as_str().map(str::to_owned))
                .collect()
        })
        .ok_or_else(|| CliError::usage("The server returned a ticket without its tags"))?;

    let tags = directory.project(ctx, &team, &project)?;
    let add = tag_ref::match_tag_ids(tags, &args.tags)?;
    let remove = tag_ref::match_tag_ids(tags, &args.remove_tags)?;
    if let Some(id) = add.iter().find(|id| remove.contains(id)) {
        return Err(CliError::usage(format!(
            "--tag and --remove-tag both resolve to the tag {}",
            style::strip_controls(id)
        )));
    }
    Ok(apply_tag_changes(&current, &add, &remove))
}

fn update(ctx: &Context, args: TicketsUpdateArgs) -> Result<(), CliError> {
    let mut request = build_update(&args)?;
    let changes_tags = !args.tags.is_empty() || !args.remove_tags.is_empty();
    if request.is_none() && args.assignee.is_none() && !changes_tags {
        return Err(CliError::usage(
            "No changes specified. Use --help to see available options.",
        ));
    }
    reject_tag_in_both_flags(&args)?;

    let (ticket_id, found) = if is_ticket_number(&args.target.ticket) {
        let ticket = lookup_number(ctx, &args.target)?.0;
        (ticket_ref::ticket_id(&ticket)?, Some(ticket))
    } else {
        (args.target.ticket.clone(), None)
    };

    let current = match found {
        Some(ticket) => Some(ticket),
        None if args.assignee.is_some() || changes_tags => Some(with_spinner(
            ctx,
            "Fetching ticket...",
            "Failed to fetch ticket",
            || endpoints::ticket(ctx, &ticket_id),
        )?),
        None => None,
    };

    let assignee_ids = match (&args.assignee, &current) {
        (Some(raw), Some(ticket)) => with_spinner(
            ctx,
            "Resolving assignees...",
            "Failed to resolve assignees",
            || ticket_assignees(ctx, ticket, raw),
        )?,
        _ => Vec::new(),
    };
    let mut names = Names::default();
    if changes_tags && let Some(ticket) = &current {
        let tag_ids = with_spinner(ctx, "Resolving tags...", "Failed to resolve tags", || {
            ticket_tag_ids(ctx, &mut names.tags, ticket, &args)
        })?;
        if let Some(tag_ids) = tag_ids {
            request.get_or_insert_default().tag_ids = Some(tag_ids);
        }
    }

    if request.is_none()
        && assignee_ids.is_empty()
        && let Some(ticket) = current
    {
        ctx.ui.succeed_spinner("Ticket already up to date");
        print_json(&json!({ "ticket": names.annotated(ctx, ticket) }));
        return Ok(());
    }

    let ticket = with_spinner(ctx, "Updating ticket...", "Failed to update ticket", || {
        let updated = request
            .map(|request| endpoints::update_ticket(ctx, &ticket_id, &request))
            .transpose()?;
        // The server has no way to apply the fields and several assignees at
        // once, so a failure midway leaves the earlier changes in place.
        let fields_updated = updated.is_some();
        let fields = if fields_updated {
            "fields updated, "
        } else {
            ""
        };
        let total = assignee_ids.len();
        for (added, assignee_id) in assignee_ids.iter().enumerate() {
            endpoints::add_assignee(ctx, &ticket_id, assignee_id).inspect_err(|_| {
                if fields_updated || added > 0 {
                    ctx.ui.warn(&format!(
                        "The ticket was partly changed before the failure ({fields}{added} of {total} assignee(s) added). Check it with `lt tickets show`."
                    ));
                }
            })?;
        }
        match updated {
            Some(ticket) if assignee_ids.is_empty() => Ok(ticket),
            _ => endpoints::ticket(ctx, &ticket_id).inspect_err(|_| {
                ctx.ui.warn(&format!(
                    "The ticket was changed ({fields}{total} assignee(s) added), but reading it back failed. Check it with `lt tickets show`."
                ));
            }),
        }
    })?;
    let ticket = names.annotated(ctx, ticket);
    ctx.ui.succeed_spinner("Ticket updated");

    print_json(&json!({ "ticket": ticket }));
    Ok(())
}

fn delete(ctx: &Context, target: &TicketTarget, force: bool) -> Result<(), CliError> {
    if !force {
        ensure_can_confirm(ctx.stdin_tty)?;
    }

    let (ticket_id, title, scope) = if is_ticket_number(&target.ticket) {
        let (ticket, scope) = lookup_number(ctx, target)?;
        (
            ticket_ref::ticket_id(&ticket)?,
            text(&ticket, "title"),
            Some(scope),
        )
    } else {
        // The lookup is kept for UUIDs too: the title in the confirmation
        // prompt is what lets the user catch a wrong ID.
        let ticket = with_spinner(
            ctx,
            "Fetching ticket details...",
            "Failed to fetch ticket",
            || endpoints::ticket(ctx, &target.ticket),
        )?;
        ctx.ui.succeed_spinner("Ticket found");
        (target.ticket.clone(), text(&ticket, "title"), None)
    };

    if !force {
        let shown = if title.is_empty() {
            String::new()
        } else {
            format!(" \"{}\"", style::strip_controls(&title))
        };
        let place = scope
            .map(|s| style::strip_controls(&format!(" from {}/{}", s.team, s.project)))
            .unwrap_or_default();
        let message = format!("Are you sure you want to delete ticket{shown}{place}?");
        if !confirm(&ctx.ui, ctx.stdin_tty, &message)? {
            ctx.ui.line("Cancelled.");
            return Ok(());
        }
    }

    with_spinner(ctx, "Deleting ticket...", "Failed to delete ticket", || {
        endpoints::delete_ticket(ctx, &ticket_id)
    })?;
    ctx.ui.succeed_spinner("Ticket deleted");

    print_json(&json!({ "deleted": true, "ticketId": ticket_id }));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update_args(point: Option<&str>, release_date: Option<&str>) -> TicketsUpdateArgs {
        TicketsUpdateArgs {
            target: TicketTarget {
                ticket: "1".into(),
                team: None,
                project: None,
            },
            title: None,
            description: None,
            state: None,
            point: point.map(str::to_owned),
            release_date: release_date.map(str::to_owned),
            assignee: None,
            tags: Vec::new(),
            remove_tags: Vec::new(),
        }
    }

    #[test]
    fn points_must_be_plain_non_negative_integers() {
        assert_eq!(parse_point("3"), Some(3));
        assert_eq!(parse_point("0"), Some(0));
        assert_eq!(parse_point("3abc"), None);
        assert_eq!(parse_point("-1"), None);
        assert_eq!(parse_point("1.5"), None);
        assert_eq!(parse_point("99999999999"), None);
    }

    #[test]
    fn created_tickets_go_to_the_icebox_only_when_unscheduled() {
        assert_eq!(list_type_for_state("unscheduled"), "icebox");
        assert_eq!(list_type_for_state("created"), "current_backlog");
        assert_eq!(list_type_for_state("started"), "current_backlog");
    }

    #[test]
    fn release_dates_must_look_like_yyyy_mm_dd() {
        assert!(is_release_date("2026-11-25"));
        assert!(!is_release_date("2026-1-25"));
        assert!(!is_release_date("2026/11/25"));
    }

    #[test]
    fn update_with_null_clears_point_and_release_date() {
        let request = build_update(&update_args(Some("null"), Some("null")))
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::to_string(&request).unwrap(),
            r#"{"point":null,"release_date":null}"#
        );
    }

    #[test]
    fn update_without_any_change_is_rejected() {
        assert!(build_update(&update_args(None, None)).unwrap().is_none());
    }

    #[test]
    fn tag_changes_keep_order_and_ignore_no_ops() {
        let ids = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let current = ids(&["a", "b"]);

        assert_eq!(
            apply_tag_changes(&current, &ids(&["c", "a"]), &ids(&["b"])),
            Some(ids(&["a", "c"]))
        );
        assert_eq!(
            apply_tag_changes(&current, &ids(&["a"]), &ids(&["z"])),
            None
        );
        assert_eq!(
            apply_tag_changes(&current, &[], &ids(&["a", "b"])),
            Some(Vec::new())
        );
    }

    #[test]
    fn update_rejects_a_malformed_point() {
        assert!(build_update(&update_args(Some("3abc"), None)).is_err());
    }

    #[test]
    fn table_truncates_long_titles_and_shows_missing_points_as_a_dash() {
        let tickets = vec![json!({
            "ticketNumber": 7,
            "title": "x".repeat(60),
            "point": null,
        })];
        let columns = ["ticketNumber", "title", "point", "unknown"].map(str::to_owned);
        let table = ticket_table(&tickets, &columns);
        let row = table.lines().nth(2).unwrap();

        assert!(row.starts_with("7  "));
        assert!(row.contains(&format!("{}...", "x".repeat(47))));
        assert!(row.trim_end().ends_with("-       -"));
    }
}
