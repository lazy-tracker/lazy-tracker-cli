use serde_json::{Value, json};

use crate::api::endpoints;
use crate::cli::{CommentsCommand, TicketTarget};
use crate::commands::with_spinner;
use crate::config::project_file::TeamProject;
use crate::context::Context;
use crate::error::CliError;
use crate::members::{Directory, comment_annotated_with};
use crate::output::json::print_json;
use crate::output::prompt::confirm;
use crate::ticket_ref::{self, scope_fields};

pub fn run(ctx: &Context, command: CommentsCommand) -> Result<(), CliError> {
    match command {
        CommentsCommand::List(target) => list(ctx, &target),
        CommentsCommand::Add { target, message } => add(ctx, &target, &message),
        CommentsCommand::Update { chat_id, message } => update(ctx, &chat_id, &message),
        CommentsCommand::Delete { chat_id, force } => delete(ctx, &chat_id, force),
    }
}

fn resolve(
    ctx: &Context,
    target: &TicketTarget,
) -> Result<(String, Option<TeamProject>), CliError> {
    ticket_ref::resolve_ticket_id(
        ctx,
        &target.ticket,
        target.team.as_deref(),
        target.project.as_deref(),
    )
}

fn with_author(ctx: &Context, scope: Option<&TeamProject>, comment: Value) -> Value {
    let mut directory = Directory::default();
    let team = scope.map(|scope| scope.team.as_str());
    let members = directory.for_comments(ctx, team, std::slice::from_ref(&comment));
    comment_annotated_with(comment, members)
}

fn list(ctx: &Context, target: &TicketTarget) -> Result<(), CliError> {
    let (ticket_id, scope, chats) = with_spinner(
        ctx,
        "Fetching comments...",
        "Failed to fetch comments",
        || {
            let (ticket_id, scope) = resolve(ctx, target)?;
            let chats = endpoints::chats(ctx, &ticket_id)?;
            Ok((ticket_id, scope, chats))
        },
    )?;
    let mut directory = Directory::default();
    let team = scope.as_ref().map(|scope| scope.team.as_str());
    let members = directory.for_comments(ctx, team, &chats);
    let chats: Vec<Value> = chats
        .into_iter()
        .map(|chat| comment_annotated_with(chat, members))
        .collect();
    ctx.ui
        .succeed_spinner(&format!("Found {} comment(s)", chats.len()));

    let mut output = scope_fields(scope.as_ref());
    output.insert("ticketId".into(), Value::String(ticket_id));
    output.insert("count".into(), json!(chats.len()));
    output.insert("comments".into(), Value::Array(chats));
    print_json(&Value::Object(output));
    Ok(())
}

fn add(ctx: &Context, target: &TicketTarget, message: &str) -> Result<(), CliError> {
    // Resolution failures get their own failure line so a failed lookup is
    // never read as "the comment may have been posted".
    let (ticket_id, scope) = with_spinner(
        ctx,
        "Resolving ticket...",
        "Failed to resolve ticket",
        || resolve(ctx, target),
    )?;

    ctx.ui.update_spinner("Adding comment...");
    let comment = endpoints::create_chat(ctx, &ticket_id, message)
        .inspect_err(|_| ctx.ui.fail_spinner("Failed to add comment"))?;
    // Not after naming the author: interrupting a slow lookup would look like
    // a failed post, and running the command again would post it twice.
    ctx.ui.succeed_spinner("Comment added");
    let comment = with_author(ctx, scope.as_ref(), comment);

    let mut output = scope_fields(scope.as_ref());
    output.insert("ticketId".into(), Value::String(ticket_id));
    output.insert("comment".into(), comment);
    print_json(&Value::Object(output));
    Ok(())
}

fn update(ctx: &Context, chat_id: &str, message: &str) -> Result<(), CliError> {
    let comment = with_spinner(
        ctx,
        "Updating comment...",
        "Failed to update comment",
        || endpoints::update_chat(ctx, chat_id, message),
    )?;
    ctx.ui.succeed_spinner("Comment updated");
    let comment = with_author(ctx, None, comment);

    print_json(&json!({ "comment": comment }));
    Ok(())
}

fn delete(ctx: &Context, chat_id: &str, force: bool) -> Result<(), CliError> {
    if !force
        && !confirm(
            &ctx.ui,
            ctx.stdin_tty,
            "Are you sure you want to delete this comment?",
        )?
    {
        ctx.ui.line("Cancelled.");
        return Ok(());
    }

    with_spinner(
        ctx,
        "Deleting comment...",
        "Failed to delete comment",
        || endpoints::delete_chat(ctx, chat_id),
    )?;
    ctx.ui.succeed_spinner("Comment deleted");

    print_json(&json!({ "deleted": true, "chatId": chat_id }));
    Ok(())
}
