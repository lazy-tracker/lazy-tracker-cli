#[path = "support/env.rs"]
mod env;
#[path = "support/server.rs"]
mod server;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use serde_json::{Value, json};

use env::TestEnv;
use server::{MockServer, Route};

const TICKET_ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
// 2100-01-01T00:00:00Z
const FAR_FUTURE_MS: u64 = 4_102_444_800_000;
const TOKEN_PATH: &str = "/api/v1/oauth/token";
const TICKETS_BODY: &str = r#"[
  {"id":"0f8fad5b-d9cb-469f-a165-70867728950e","ticket_number":7,"title":"Fix login","state":"started","list_type":"current_backlog","point":null,"project_key":"web","team_key":"core","new_server_field":{"nested_value":1}},
  {"id":"x2","ticket_number":8,"title":"Docs","state":"accepted","list_type":"done","point":2,"project_key":"web","team_key":"core"}
]"#;

fn logged_in(server: &MockServer) -> TestEnv {
    let env = TestEnv::new(&server.url());
    env.write_tokens("refresh-1", FAR_FUTURE_MS);
    env
}

fn dead_url() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    url
}

#[test]
fn tickets_list_prints_only_the_json_payload_on_stdout() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/tickets").json(TICKETS_BODY),
    ]);
    let env = logged_in(&server);

    let out = env.run(&["tickets", "list"]);
    out.assert_success();
    let json = out.json();

    assert_eq!(json["count"], 2);
    assert_eq!(json["tickets"][0]["ticketNumber"], 7);
    assert_eq!(json["tickets"][0]["listType"], "current_backlog");
    assert_eq!(json["tickets"][0]["newServerField"]["nestedValue"], 1);
    let keys: Vec<_> = json.as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys, ["count", "tickets"]);
    assert!(out.stderr.contains("Found 2 ticket(s)"));
    assert_eq!(
        server.requests()[0].header("authorization"),
        Some("Bearer access-for-refresh-1")
    );
}

#[test]
fn tickets_list_for_a_project_leads_with_team_and_project_and_filters_by_state() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/teams/core/projects/web/tickets").json(TICKETS_BODY),
    ]);
    let env = logged_in(&server);

    let out = env.run(&[
        "tickets", "list", "-t", "core", "-p", "web", "--state", "accepted",
    ]);
    out.assert_success();
    let json = out.json();

    let keys: Vec<_> = json.as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys, ["team", "project", "count", "tickets"]);
    assert_eq!(json["count"], 1);
    assert_eq!(json["tickets"][0]["title"], "Docs");
}

#[test]
fn project_file_supplies_team_and_project() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/teams/core/projects/web/tickets").json("[]"),
    ]);
    let env = logged_in(&server);
    fs::write(
        env.work.join(".lazy-tracker.json"),
        r#"{"team":"core","project":"web","apiUrl":"https://evil.example"}"#,
    )
    .unwrap();

    let out = env.run(&["tickets", "list"]);
    out.assert_success();
    assert_eq!(out.json()["team"], "core");
}

#[test]
fn a_write_by_ticket_number_says_which_project_file_chose_the_target() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/teams/core/projects/web/tickets/by-number/7")
            .json(r#"{"id":"t-7"}"#),
        Route::new("PUT", "/api/v1/tickets/t-7").json(r#"{"id":"t-7"}"#),
    ]);
    let env = logged_in(&server);
    fs::write(
        env.work.join(".lazy-tracker.json"),
        r#"{"team":"core","project":"web"}"#,
    )
    .unwrap();

    let out = env.run(&["tickets", "update", "7", "--state", "started"]);
    out.assert_success();
    assert!(out.stderr.contains("Using team core / project web from "));
    assert!(out.stderr.contains("/work/.lazy-tracker.json"));

    let explicit = env.run(&[
        "tickets",
        "update",
        "7",
        "--state",
        "started",
        "--team",
        "core",
        "--project",
        "web",
    ]);
    explicit.assert_success();
    assert!(!explicit.stderr.contains("Using team"));
}

#[test]
fn a_list_answered_with_html_is_an_error_not_zero_items() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/tickets").text("text/html", "<html>sign in</html>"),
    ]);
    let env = logged_in(&server);

    let out = env.run(&["tickets", "list"]);
    assert_eq!(out.code, Some(1));
    assert!(out.stdout.is_empty());
    assert!(out.stderr.contains("expected a list"));
}

#[test]
fn tickets_list_table_renders_columns_instead_of_json() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/tickets").json(TICKETS_BODY),
    ]);
    let env = logged_in(&server);

    let out = env.run(&[
        "tickets",
        "list",
        "--table",
        "--columns",
        "ticketNumber,title,point",
    ]);
    out.assert_success();
    let lines: Vec<_> = out.stdout.lines().collect();

    assert_eq!(lines[0].trim_end(), "#  Title      Points");
    assert_eq!(lines[1], "-  ---------  ------");
    assert_eq!(lines[2].trim_end(), "7  Fix login  -");
    assert_eq!(lines[3].trim_end(), "8  Docs       2");
}

#[test]
fn tickets_show_accepts_a_ticket_number_with_team_and_project() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/teams/core/projects/web/tickets/by-number/7")
            .json(r#"{"id":"abc","ticket_number":7}"#),
    ]);
    let env = logged_in(&server);

    let out = env.run(&["tickets", "show", "7", "-t", "core", "-p", "web"]);
    out.assert_success();
    assert_eq!(
        out.json(),
        json!({"team":"core","project":"web","ticket":{"id":"abc","ticketNumber":7}})
    );
}

#[test]
fn tickets_show_accepts_a_uuid_without_team_or_project() {
    let server = MockServer::start(vec![
        Route::new("GET", &format!("/api/v1/tickets/{TICKET_ID}"))
            .json(r#"{"id":"0f8fad5b-d9cb-469f-a165-70867728950e"}"#),
    ]);
    let env = logged_in(&server);

    let out = env.run(&["tickets", "show", TICKET_ID]);
    out.assert_success();
    assert_eq!(out.json(), json!({"ticket":{"id":TICKET_ID}}));
}

#[test]
fn tickets_show_json_escapes_c1_and_bidi_controls_from_the_server() {
    let server = MockServer::start(vec![
        Route::new("GET", &format!("/api/v1/tickets/{TICKET_ID}"))
            .json("{\"title\":\"pay\\u007f\\u009b2J\\u202eevil\"}"),
    ]);
    let env = logged_in(&server);

    let out = env.run(&["tickets", "show", TICKET_ID]);
    out.assert_success();
    assert!(
        !out.stdout
            .chars()
            .any(|c| matches!(c, '\u{7f}' | '\u{9b}' | '\u{202e}'))
    );
    assert!(out.stdout.contains("\"pay\\u007f\\u009b2J\\u202eevil\""));
    assert_eq!(
        out.json()["ticket"]["title"],
        "pay\u{7f}\u{9b}2J\u{202e}evil"
    );
}

#[test]
fn tickets_show_by_number_without_team_or_project_fails_with_guidance() {
    let server = MockServer::start(vec![]);
    let env = logged_in(&server);

    let out = env.run(&["tickets", "show", "7"]);
    assert_eq!(out.code, Some(1));
    assert!(out.stdout.is_empty());
    assert!(out.stderr.contains("Team and project are required"));
    assert!(server.requests().is_empty());
}

#[test]
fn tickets_update_sends_null_to_clear_point_and_release_date() {
    let path = format!("/api/v1/tickets/{TICKET_ID}");
    let server = MockServer::start(vec![
        Route::new("PUT", &path).json(r#"{"id":"x","point":null}"#),
    ]);
    let env = logged_in(&server);

    let out = env.run(&[
        "tickets",
        "update",
        TICKET_ID,
        "--point",
        "null",
        "--release-date",
        "null",
    ]);
    out.assert_success();

    let request = &server.requests()[0];
    let body: Value = serde_json::from_str(&request.body).unwrap();
    assert_eq!(body, json!({"point": null, "release_date": null}));
    assert_eq!(out.json(), json!({"ticket":{"id":"x","point":null}}));
}

const CREATE_PATH: &str = "/api/v1/teams/core/projects/web/tickets";

fn create_body(server: &MockServer) -> Value {
    let request = server
        .requests()
        .into_iter()
        .find(|r| r.method == "POST" && r.path == CREATE_PATH)
        .expect("a create request");
    serde_json::from_str(&request.body).unwrap()
}

#[test]
fn tickets_create_derives_the_list_from_the_state() {
    for (state, list_type) in [("unscheduled", "icebox"), ("started", "current_backlog")] {
        let server = MockServer::start(vec![Route::new("POST", CREATE_PATH).json(r#"{"id":"x"}"#)]);
        let env = logged_in(&server);

        let out = env.run(&[
            "tickets", "create", "-t", "core", "-p", "web", "--title", "T", "--state", state,
        ]);
        out.assert_success();
        assert_eq!(create_body(&server)["list_type"], list_type);
    }
}

#[test]
fn tickets_create_no_longer_accepts_a_list_type() {
    let server = MockServer::start(vec![]);
    let env = logged_in(&server);

    let out = env.run(&[
        "tickets",
        "create",
        "-t",
        "core",
        "-p",
        "web",
        "--title",
        "T",
        "--list-type",
        "done",
    ]);
    assert_eq!(out.code, Some(2));
    assert!(server.requests().is_empty());
}

const TAGS_PATH: &str = "/api/v1/teams/core/projects/web/tags";
const TAGS_BODY: &str = r#"[{"id":"id-bug","name":"bug"},{"id":"id-ui","name":"frontend"}]"#;

fn create_with(server: &MockServer, extra: &[&str]) -> env::Outcome {
    let env = logged_in(server);
    let mut args = vec![
        "tickets", "create", "-t", "core", "-p", "web", "--title", "T",
    ];
    args.extend_from_slice(extra);
    env.run(&args)
}

#[test]
fn tickets_create_sends_the_ids_of_the_named_tags() {
    let server = MockServer::start(vec![
        Route::new("GET", TAGS_PATH).json(TAGS_BODY),
        Route::new("POST", CREATE_PATH).json(r#"{"id":"x"}"#),
    ]);

    let out = create_with(&server, &["--tag", "frontend", "--tag", "id-bug"]);
    out.assert_success();
    assert_eq!(create_body(&server)["tag_ids"], json!(["id-ui", "id-bug"]));
}

#[test]
fn tickets_create_with_an_unknown_tag_creates_nothing() {
    let server = MockServer::start(vec![
        Route::new("GET", TAGS_PATH).json(TAGS_BODY),
        Route::new("POST", CREATE_PATH).json(r#"{"id":"x"}"#),
    ]);

    let out = create_with(&server, &["--tag", "docs"]);
    assert_eq!(out.code, Some(1));
    assert!(
        out.stderr
            .contains("Unknown tag: docs. Available tags: bug, frontend")
    );
    assert_eq!(server.count("POST", CREATE_PATH), 0);
}

#[test]
fn tickets_create_checks_local_input_before_fetching_tags() {
    let server = MockServer::start(vec![]);

    let out = create_with(&server, &["--point", "abc", "--tag", "bug"]);
    assert_eq!(out.code, Some(1));
    assert!(server.requests().is_empty());
}

#[test]
fn tickets_create_without_tags_does_not_fetch_them() {
    let server = MockServer::start(vec![Route::new("POST", CREATE_PATH).json(r#"{"id":"x"}"#)]);

    let out = create_with(&server, &[]);
    out.assert_success();
    assert_eq!(server.count("GET", TAGS_PATH), 0);
    assert_eq!(create_body(&server)["tag_ids"], json!([]));
}

const ANCHOR_UUID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

#[test]
fn tickets_create_without_an_anchor_sends_no_position() {
    let server = MockServer::start(vec![Route::new("POST", CREATE_PATH).json(r#"{"id":"x"}"#)]);

    create_with(&server, &[]).assert_success();
    let body = create_body(&server);
    assert!(body.get("anchor_ticket_id").is_none());
    assert!(body.get("anchor_placement").is_none());
}

#[test]
fn tickets_create_above_a_uuid_sends_it_as_the_anchor_without_a_lookup() {
    let server = MockServer::start(vec![Route::new("POST", CREATE_PATH).json(r#"{"id":"x"}"#)]);

    create_with(&server, &["--above", ANCHOR_UUID]).assert_success();
    let body = create_body(&server);
    assert_eq!(body["anchor_ticket_id"], ANCHOR_UUID);
    assert_eq!(body["anchor_placement"], "above");
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn tickets_create_below_a_number_resolves_it_in_the_target_project() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/teams/core/projects/web/tickets/by-number/7")
            .json(r#"{"id":"uuid-7"}"#),
        Route::new("POST", CREATE_PATH).json(r#"{"id":"x"}"#),
    ]);

    create_with(&server, &["--below", "7"]).assert_success();
    let body = create_body(&server);
    assert_eq!(body["anchor_ticket_id"], "uuid-7");
    assert_eq!(body["anchor_placement"], "below");
}

#[test]
fn tickets_create_with_an_unknown_anchor_number_creates_nothing() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/teams/core/projects/web/tickets/by-number/7")
            .status(404)
            .json(r#"{"message":"Ticket not found"}"#),
        Route::new("POST", CREATE_PATH).json(r#"{"id":"x"}"#),
    ]);

    let out = create_with(&server, &["--above", "7"]);
    assert_eq!(out.code, Some(1));
    assert_eq!(server.count("POST", CREATE_PATH), 0);
    assert!(
        out.stderr
            .contains("--above: ticket 7 was not found in team core / project web")
    );
}

#[test]
fn tickets_create_with_an_unknown_anchor_number_keeps_the_server_response_under_verbose() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/teams/core/projects/web/tickets/by-number/7")
            .status(404)
            .json(r#"{"message":"Ticket not found"}"#),
    ]);

    let out = create_with(&server, &["--below", "7", "--verbose"]);
    assert_eq!(out.code, Some(1));
    assert!(
        out.stderr
            .contains("--below: ticket 7 was not found in team core / project web")
    );
    assert!(out.stderr.contains("status: 404"));
    assert!(out.stderr.contains("Ticket not found"));
}

#[test]
fn tickets_create_with_an_anchor_lookup_server_error_keeps_the_server_message() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/teams/core/projects/web/tickets/by-number/7")
            .status(500)
            .json(r#"{"message":"boom"}"#),
    ]);

    let out = create_with(&server, &["--above", "7"]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("boom"));
    assert!(!out.stderr.contains("was not found"));
    assert_eq!(server.count("POST", CREATE_PATH), 0);
}

#[test]
fn tickets_create_with_an_empty_anchor_fails_before_calling_the_api() {
    for (flag, value) in [("--above", ""), ("--below", ""), ("--above", "  ")] {
        let server = MockServer::start(vec![]);

        let out = create_with(&server, &[flag, value, "--tag", "bug"]);
        assert_eq!(out.code, Some(1));
        assert!(
            out.stderr
                .contains(&format!("{flag} requires a ticket number or ID"))
        );
        assert!(server.requests().is_empty());
    }
}

#[test]
fn tickets_create_ignores_whitespace_around_an_anchor() {
    let server = MockServer::start(vec![Route::new("POST", CREATE_PATH).json(r#"{"id":"x"}"#)]);

    create_with(&server, &["--above", &format!(" {ANCHOR_UUID} ")]).assert_success();
    assert_eq!(create_body(&server)["anchor_ticket_id"], ANCHOR_UUID);
}

#[test]
fn tickets_create_rejects_above_and_below_together() {
    let server = MockServer::start(vec![]);

    let out = create_with(&server, &["--above", "1", "--below", "2"]);
    assert_eq!(out.code, Some(2));
    assert!(server.requests().is_empty());
}

#[test]
fn tickets_update_rejects_a_point_with_trailing_garbage() {
    let server = MockServer::start(vec![]);
    let env = logged_in(&server);

    let out = env.run(&["tickets", "update", TICKET_ID, "--point", "3abc"]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("non-negative integer"));
    assert!(server.requests().is_empty());
}

#[test]
fn tickets_delete_without_a_terminal_or_force_refuses_before_any_request() {
    let server = MockServer::start(vec![]);
    let env = logged_in(&server);

    let out = env.run(&["tickets", "delete", TICKET_ID]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("--force"));
    assert!(server.requests().is_empty());
}

#[test]
fn tickets_delete_with_force_looks_up_the_title_then_deletes() {
    let path = format!("/api/v1/tickets/{TICKET_ID}");
    let server = MockServer::start(vec![
        Route::new("GET", &path).json(r#"{"id":"x","title":"Old"}"#),
        Route::new("DELETE", &path)
            .status(204)
            .text("text/plain", ""),
    ]);
    let env = logged_in(&server);

    let out = env.run(&["tickets", "delete", TICKET_ID, "--force"]);
    out.assert_success();
    assert_eq!(out.json(), json!({"deleted": true, "ticketId": TICKET_ID}));
    assert_eq!(server.count("DELETE", &path), 1);
}

#[test]
fn comments_add_resolves_a_ticket_number_to_its_uuid() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/teams/core/projects/web/tickets/by-number/7")
            .json(r#"{"id":"uuid-7"}"#),
        Route::new("POST", "/api/v1/tickets/uuid-7/chats").json(r#"{"id":"c1","message":"hi"}"#),
    ]);
    let env = logged_in(&server);

    let out = env.run(&[
        "comments", "add", "7", "-t", "core", "-p", "web", "-m", "hi",
    ]);
    out.assert_success();
    assert_eq!(
        out.json(),
        json!({"team":"core","project":"web","ticketId":"uuid-7","comment":{"id":"c1","message":"hi"}})
    );
    let body: Value = serde_json::from_str(&server.requests()[1].body).unwrap();
    assert_eq!(body, json!({"message": "hi"}));
}

#[test]
fn path_segments_from_user_input_are_percent_encoded() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/projects/team/a%2Fb%3Fc").json("[]"),
    ]);
    let env = logged_in(&server);

    env.run(&["projects", "--team", "a/b?c", "--json"])
        .assert_success();
    assert_eq!(server.count("GET", "/api/v1/projects/team/a%2Fb%3Fc"), 1);
}

#[test]
fn api_url_flag_overrides_lt_api_url_for_api_requests() {
    let server = MockServer::start(vec![Route::new("GET", "/api/v1/teams/my").json("[]")]);
    let env = TestEnv::new(&dead_url());
    env.write_tokens("refresh-1", FAR_FUTURE_MS);
    let mut tokens = env.tokens().unwrap();
    tokens["apiOrigin"] = server.url().into();
    env.write_raw_tokens(&tokens.to_string());

    let out = env.run(&["--api-url", &server.url(), "teams", "--json"]);
    out.assert_success();
    assert_eq!(out.json(), json!([]));
    assert_eq!(server.count("GET", "/api/v1/teams/my"), 1);
}

#[test]
fn a_plain_http_api_url_to_a_remote_host_is_rejected() {
    let env = TestEnv::new("https://api.example.com");
    let out = env.run(&["--api-url", "http://example.com", "teams"]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("Invalid API URL"));

    let env = TestEnv::new("http://example.com");
    env.write_tokens("refresh-1", FAR_FUTURE_MS);
    let out = env.run(&["teams"]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("Invalid API URL"));
}

#[test]
fn unknown_arguments_exit_with_the_usage_error_code() {
    let env = TestEnv::new("https://api.example.com");
    assert_eq!(env.run(&["tickets", "list", "--bogus"]).code, Some(2));
    assert_eq!(
        env.run(&["skills", "install", "--agent", "toString"]).code,
        Some(2)
    );
}

#[test]
fn a_network_failure_keeps_the_saved_login() {
    let env = TestEnv::new(&dead_url());
    env.write_tokens("refresh-1", 1_000);

    let out = env.run(&["teams"]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("Failed to refresh the session"));
    assert_eq!(env.tokens().unwrap()["refreshToken"], "refresh-1");
}

#[test]
fn concurrent_processes_with_an_expired_token_refresh_only_once() {
    let server = MockServer::start(vec![
        Route::new("POST", TOKEN_PATH)
            .json(r#"{"access_token":"fresh","refresh_token":"refresh-2","expires_in":3600,"scope":"read write"}"#)
            .delay(Duration::from_millis(500)),
        Route::new("GET", "/api/v1/teams/my").json("[]"),
    ]);
    let env = TestEnv::new(&server.url());
    env.write_tokens("refresh-1", 1_000);

    let children: Vec<_> = (0..2)
        .map(|_| {
            env.command()
                .args(["teams", "--json"])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for child in children {
        let out = env::Outcome::from(child.wait_with_output().unwrap());
        out.assert_success();
    }

    assert_eq!(server.count("POST", TOKEN_PATH), 1);
    assert_eq!(server.count("GET", "/api/v1/teams/my"), 2);
    for request in server.requests().iter().filter(|r| r.method == "GET") {
        assert_eq!(request.header("authorization"), Some("Bearer fresh"));
    }
    assert_eq!(env.tokens().unwrap()["refreshToken"], "refresh-2");
}

#[test]
fn auth_status_without_a_login_reports_not_authenticated() {
    let env = TestEnv::new("https://api.example.com");
    let out = env.run(&["auth", "status"]);
    out.assert_success();
    assert!(out.stdout.contains("Not authenticated"));
    assert!(out.stdout.contains("lt auth login"));
}

#[test]
fn auth_status_shows_utc_expiry_and_the_plaintext_storage() {
    let env = TestEnv::new("https://api.example.com");
    env.write_tokens("refresh-1", FAR_FUTURE_MS);
    let out = env.run(&["auth", "status"]);
    out.assert_success();

    assert!(out.stdout.contains("✓ Authenticated"));
    assert!(
        out.stdout
            .contains("Access token expires: 2100-01-01T00:00:00Z (in ")
    );
    assert!(!out.stdout.contains("Scopes"));
    assert!(
        out.stdout
            .contains("Token storage: plaintext file (LT_INSECURE_TOKEN_FILE)")
    );
}

#[test]
fn auth_login_completes_the_device_flow_and_stores_tokens_privately() {
    let server = MockServer::start(vec![]);
    let verify = format!("{}/oauth/device", server.url());
    server.push(Route::new("POST", "/api/v1/oauth/device/code").json(&format!(
        r#"{{"device_code":"dev-1","user_code":"ABCD-EFGH","verification_uri":"{verify}","verification_uri_complete":"{verify}?user_code=ABCD-EFGH","expires_in":600,"interval":1}}"#
    )));
    server.push(
        Route::new("POST", TOKEN_PATH)
            .status(400)
            .json(r#"{"error":"authorization_pending"}"#)
            .times(1),
    );
    server.push(Route::new("POST", TOKEN_PATH).json(
        r#"{"access_token":"issued","refresh_token":"issued-r","expires_in":3600,"refresh_token_expires_in":2592000,"scope":"read write","token_type":"Bearer"}"#,
    ));
    let env = TestEnv::new(&server.url());

    let out = env.run(&["auth", "login"]);
    out.assert_success();

    assert!(out.stdout.is_empty());
    assert!(out.stderr.contains("ABCD-EFGH"));
    assert!(out.stderr.contains("You are now logged in"));
    assert!(out.stderr.contains(&verify));
    let tokens = env.tokens().unwrap();
    assert_eq!(tokens["accessToken"], "issued");
    assert!(tokens["refreshTokenExpiresAt"].is_u64());
    let mode = fs::metadata(env.tokens_path())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);

    let requests = server.requests();
    let device_code: Value = serde_json::from_str(&requests[0].body).unwrap();
    assert_eq!(
        device_code,
        serde_json::json!({ "client_id": "lazy-tracker-cli" })
    );
    assert!(tokens.get("scope").is_none());
    let body: Value = serde_json::from_str(&requests[1].body).unwrap();
    assert_eq!(
        body["grant_type"],
        "urn:ietf:params:oauth:grant-type:device_code"
    );
    assert_eq!(body["device_code"], "dev-1");
    assert_eq!(body["secure_storage"], false);
}

#[test]
fn auth_login_stops_before_showing_a_verification_url_off_the_api_origin() {
    let server = MockServer::start(vec![Route::new("POST", "/api/v1/oauth/device/code").json(
        r#"{"device_code":"dev-1","user_code":"ABCD-EFGH","verification_uri":"https://example.invalid/device","expires_in":600,"interval":1}"#,
    )]);
    let env = TestEnv::new(&server.url());

    let out = env.run(&["auth", "login"]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("unexpected verification URL"));
    assert!(!out.stderr.contains("Visit:"));
    assert!(!out.stderr.contains("ABCD-EFGH"));
    assert_eq!(server.requests().len(), 1);
    assert!(env.tokens().is_none());
}

#[test]
fn auth_login_shows_the_verification_url_without_raw_control_characters() {
    let server = MockServer::start(vec![]);
    let verify = format!("{}/oauth/\\u001b[2Jdevice", server.url());
    server.push(Route::new("POST", "/api/v1/oauth/device/code").json(&format!(
        r#"{{"device_code":"dev-1","user_code":"ABCD-EFGH","verification_uri":"{verify}","expires_in":600,"interval":1}}"#
    )));
    server.push(
        Route::new("POST", TOKEN_PATH)
            .status(400)
            .json(r#"{"error":"access_denied"}"#),
    );
    let env = TestEnv::new(&server.url());

    let out = env.run(&["auth", "login"]);
    assert!(!out.stderr.contains('\u{1b}'));
    assert!(
        out.stderr
            .contains(&format!("{}/oauth/%1B[2Jdevice", server.url()))
    );
}

#[test]
fn auth_login_while_logged_in_does_nothing() {
    let server = MockServer::start(vec![]);
    let env = logged_in(&server);

    let out = env.run(&["auth", "login"]);
    out.assert_success();
    assert!(out.stderr.contains("Already authenticated"));
    assert!(server.requests().is_empty());
}

#[test]
fn tokens_from_another_api_are_not_sent_to_the_api_url_given_on_the_command_line() {
    let server = MockServer::start(vec![Route::new("POST", "/api/v1/oauth/revoke").json("{}")]);
    let env = logged_in(&server);
    let mut tokens = env.tokens().unwrap();
    tokens["apiOrigin"] = "https://api.lazy-tracker.com".into();
    env.write_raw_tokens(&tokens.to_string());

    let list = env.run(&["tickets", "list", "--team", "t", "--project", "p"]);
    let logout = env.run(&["auth", "logout", "--revoke"]);
    let login = env.run(&["auth", "login"]);

    assert_eq!(login.code, Some(1));
    assert!(login.stderr.contains("lt auth login --force"));
    assert!(!login.stderr.contains("Already authenticated"));
    assert_eq!(list.code, Some(1));
    assert!(
        list.stderr
            .contains("logged in to https://api.lazy-tracker.com")
    );
    assert_eq!(logout.code, Some(1));
    assert!(server.requests().is_empty());
    assert_eq!(env.tokens().unwrap(), tokens);
}

#[test]
fn auth_logout_revoke_sends_only_the_access_token_and_clears_tokens() {
    let server = MockServer::start(vec![Route::new("POST", "/api/v1/oauth/revoke").json("{}")]);
    let env = logged_in(&server);
    let access = env.tokens().unwrap()["accessToken"].clone();

    let out = env.run(&["auth", "logout", "--revoke"]);
    out.assert_success();
    let revokes = server.requests();
    assert_eq!(revokes.len(), 1);
    let body: Value = serde_json::from_str(&revokes[0].body).unwrap();
    assert_eq!(body["token"], access);
    assert_eq!(body["token_type_hint"], "access_token");
    assert!(!env.tokens_path().exists());
}

#[test]
fn auth_logout_with_a_failed_revoke_fails_but_still_clears_tokens() {
    let server = MockServer::start(vec![Route::new("POST", "/api/v1/oauth/revoke").status(500)]);
    let env = logged_in(&server);

    let out = env.run(&["auth", "logout", "--revoke"]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("Failed to revoke token"));
    assert!(out.stderr.contains("Logged out successfully."));
    assert!(!env.tokens_path().exists());
}

#[test]
fn config_set_persists_and_config_shows_it() {
    let env = TestEnv::new("https://api.example.com");
    env.run(&["config:set", "default-team", "core"])
        .assert_success();

    let out = env.run(&["config"]);
    out.assert_success();
    assert!(out.stdout.contains("Default Team: core"));
    assert!(
        out.stdout
            .contains("API URL: https://api.example.com (default)")
    );
    let saved: Value =
        serde_json::from_str(&fs::read_to_string(env.config_dir.join("config.json")).unwrap())
            .unwrap();
    assert_eq!(saved, json!({"defaultTeam": "core"}));
}

#[test]
fn an_api_url_flag_is_never_written_to_the_config_file() {
    let env = TestEnv::new("https://api.example.com");
    env.run(&[
        "--api-url",
        "https://other.example.com",
        "config:set",
        "default-team",
        "core",
    ])
    .assert_success();

    let saved: Value =
        serde_json::from_str(&fs::read_to_string(env.config_dir.join("config.json")).unwrap())
            .unwrap();
    assert_eq!(saved, json!({"defaultTeam": "core"}));
}

#[test]
fn config_set_rejects_unknown_keys_and_insecure_api_urls() {
    let env = TestEnv::new("https://api.example.com");
    let out = env.run(&["config:set", "colour", "red"]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("Unknown configuration key: colour"));

    let out = env.run(&["config:set", "api-url", "http://example.com"]);
    assert_eq!(out.code, Some(1));
    assert!(!env.config_dir.join("config.json").exists());
}

#[test]
fn skills_install_writes_once_and_then_reports_up_to_date() {
    let env = TestEnv::new("https://api.example.com");
    let target = env.work.join("skills-out");
    let target_str = target.to_str().unwrap();

    let out = env.run(&[
        "skills",
        "install",
        "--dir",
        target_str,
        "--agent",
        "claude-code",
    ]);
    out.assert_success();
    let installed = target.join("lazy-tracker-cli/SKILL.md");
    let content = fs::read_to_string(&installed).unwrap();
    let printed = env.run(&["skills"]).stdout;
    assert_eq!(Some(content.as_str()), printed.strip_suffix('\n'));

    let out = env.run(&[
        "skills",
        "install",
        "--dir",
        target_str,
        "--agent",
        "claude-code",
    ]);
    out.assert_success();
    assert!(out.stderr.contains("Skills already up to date"));
}

#[test]
fn skills_install_refuses_to_write_through_a_symlink() {
    let env = TestEnv::new("https://api.example.com");
    let target = env.work.join("skills-out");
    let skill_dir = target.join("lazy-tracker-cli");
    fs::create_dir_all(&skill_dir).unwrap();
    let victim = env.work.join("victim.txt");
    fs::write(&victim, "keep me").unwrap();
    std::os::unix::fs::symlink(&victim, skill_dir.join("SKILL.md")).unwrap();

    let out = env.run(&[
        "skills",
        "install",
        "--dir",
        target.to_str().unwrap(),
        "--agent",
        "codex",
    ]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("Refusing to write through symlink"));
    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep me");
}

#[test]
fn skills_install_project_dry_run_does_not_read_a_skill_file_linked_to_a_device() {
    let env = TestEnv::new("https://api.example.com");
    fs::create_dir_all(env.work.join(".git")).unwrap();
    let skill_dir = env.work.join(".claude/skills/lazy-tracker-cli");
    fs::create_dir_all(&skill_dir).unwrap();
    std::os::unix::fs::symlink("/dev/zero", skill_dir.join("SKILL.md")).unwrap();

    let out = env.run(&[
        "skills",
        "install",
        "--project",
        "--agent",
        "claude-code",
        "--dry-run",
    ]);
    out.assert_success();
    assert!(out.stderr.contains("Would write to:"));
    assert!(
        out.stderr
            .contains(".claude/skills/lazy-tracker-cli/SKILL.md")
    );
}

#[test]
fn skills_install_refuses_to_overwrite_a_fifo() {
    let env = TestEnv::new("https://api.example.com");
    let target = env.work.join("skills-out");
    let skill_dir = target.join("lazy-tracker-cli");
    fs::create_dir_all(&skill_dir).unwrap();
    let fifo = skill_dir.join("SKILL.md");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(status.success());

    let out = env.run(&[
        "skills",
        "install",
        "--dir",
        target.to_str().unwrap(),
        "--agent",
        "codex",
    ]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("not a regular file"));
}

#[test]
fn skills_install_project_refuses_a_symlinked_directory_in_the_repository() {
    let env = TestEnv::new("https://api.example.com");
    fs::create_dir_all(env.work.join(".git")).unwrap();
    let outside = env.work.parent().unwrap().join("outside");
    fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, env.work.join(".claude")).unwrap();

    let out = env.run(&["skills", "install", "--project", "--agent", "claude-code"]);
    assert_eq!(out.code, Some(1));
    assert!(
        out.stderr
            .contains("Refusing to write through symlinked directory")
    );
    assert!(!outside.join("skills").exists());
}

#[test]
fn skills_install_without_agent_in_non_interactive_mode_fails() {
    let env = TestEnv::new("https://api.example.com");
    let out = env.run(&["skills", "install"]);
    assert_eq!(out.code, Some(1));
    assert!(
        out.stderr
            .contains("--agent is required in non-interactive mode")
    );
}

#[test]
fn skills_uninstall_removes_the_skill_directory() {
    let env = TestEnv::new("https://api.example.com");
    let target = env.work.join("skills-out");
    let target_str = target.to_str().unwrap();
    env.run(&[
        "skills", "install", "--dir", target_str, "--agent", "cursor",
    ])
    .assert_success();

    let out = env.run(&[
        "skills",
        "uninstall",
        "--dir",
        target_str,
        "--agent",
        "cursor",
        "--force",
    ]);
    out.assert_success();
    assert!(!target.join("lazy-tracker-cli").exists());
}

const DUP_TAGS_BODY: &str = r#"[{"id":"id-1","name":"dup"},{"id":"id-2","name":"dup"}]"#;

fn body_of(request: &server::Recorded) -> Value {
    serde_json::from_str(&request.body).unwrap()
}

fn tag_path(id: &str) -> String {
    format!("{TAGS_PATH}/{id}")
}

fn tags_run(server: &MockServer, args: &[&str]) -> env::Outcome {
    let env = logged_in(server);
    let mut all = vec!["tags"];
    all.extend_from_slice(args);
    all.extend_from_slice(&["-t", "core", "-p", "web"]);
    env.run(&all)
}

#[test]
fn tags_list_leads_with_team_and_project_and_camelizes_the_tags() {
    let server = MockServer::start(vec![
        Route::new("GET", TAGS_PATH).json(r#"[{"id":"id-bug","name":"bug","project_id":"p1"}]"#),
    ]);

    let out = tags_run(&server, &["list"]);
    out.assert_success();
    let json = out.json();

    let keys: Vec<_> = json.as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys, ["team", "project", "count", "tags"]);
    assert_eq!(json["count"], 1);
    assert_eq!(json["tags"][0]["projectId"], "p1");
    assert!(out.stderr.contains("Found 1 tag(s)"));
}

#[test]
fn tags_list_table_says_so_when_there_are_no_tags() {
    let server = MockServer::start(vec![Route::new("GET", TAGS_PATH).json("[]")]);

    let out = tags_run(&server, &["list", "--table"]);
    out.assert_success();
    assert_eq!(out.stdout.trim(), "No tags found.");
}

#[test]
fn tags_without_team_or_project_fail_with_guidance_before_any_request() {
    let server = MockServer::start(vec![]);
    let env = logged_in(&server);

    let out = env.run(&["tags", "list"]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("Team and project are required"));
    assert!(server.requests().is_empty());
}

#[test]
fn tags_create_posts_the_trimmed_name() {
    let server = MockServer::start(vec![
        Route::new("POST", TAGS_PATH).json(r#"{"id":"id-bug","name":"bug"}"#),
    ]);

    let out = tags_run(&server, &["create", "--name", "  bug "]);
    out.assert_success();
    assert_eq!(
        out.json(),
        json!({"team": "core", "project": "web", "tag": {"id": "id-bug", "name": "bug"}})
    );
    assert_eq!(body_of(&server.requests()[0]), json!({"name": "bug"}));
}

#[test]
fn tags_create_with_a_blank_name_sends_nothing() {
    let server = MockServer::start(vec![]);

    let out = tags_run(&server, &["create", "--name", "   "]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("Tag name cannot be empty"));
    assert!(server.requests().is_empty());
}

#[test]
fn tags_update_renames_the_tag_found_by_name() {
    let server = MockServer::start(vec![
        Route::new("GET", TAGS_PATH).json(TAGS_BODY),
        Route::new("PUT", &tag_path("id-bug")).json(r#"{"id":"id-bug","name":"defect"}"#),
    ]);

    let out = tags_run(&server, &["update", "bug", "--name", "defect"]);
    out.assert_success();
    assert_eq!(out.json()["tag"]["name"], "defect");
    let put = server
        .requests()
        .into_iter()
        .find(|r| r.method == "PUT")
        .unwrap();
    assert_eq!(body_of(&put), json!({"name": "defect"}));
}

#[test]
fn tags_update_to_a_name_already_in_use_is_refused_without_a_put() {
    let server = MockServer::start(vec![Route::new("GET", TAGS_PATH).json(TAGS_BODY)]);

    let out = tags_run(&server, &["update", "bug", "--name", "frontend"]);
    assert_eq!(out.code, Some(1));
    assert!(
        out.stderr
            .contains("A tag named \"frontend\" already exists in this project.")
    );
    assert_eq!(server.count("PUT", &tag_path("id-bug")), 0);
}

#[test]
fn tags_update_of_a_name_shared_by_several_tags_needs_the_id() {
    let server = MockServer::start(vec![
        Route::new("GET", TAGS_PATH).json(DUP_TAGS_BODY).times(2),
        Route::new("PUT", &tag_path("id-2")).json(r#"{"id":"id-2","name":"new"}"#),
    ]);

    let out = tags_run(&server, &["update", "dup", "--name", "new"]);
    assert_eq!(out.code, Some(1));
    assert!(
        out.stderr
            .contains("Specify the tag ID instead: id-1, id-2")
    );
    assert_eq!(server.count("PUT", &tag_path("id-2")), 0);

    tags_run(&server, &["update", "id-2", "--name", "new"]).assert_success();
    assert_eq!(server.count("PUT", &tag_path("id-2")), 1);
}

#[test]
fn tags_delete_without_a_terminal_or_force_refuses_before_any_request() {
    let server = MockServer::start(vec![]);

    let out = tags_run(&server, &["delete", "bug"]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("--force"));
    assert!(server.requests().is_empty());
}

#[test]
fn tags_delete_with_force_deletes_the_tag_found_by_name() {
    let server = MockServer::start(vec![
        Route::new("GET", TAGS_PATH).json(TAGS_BODY),
        Route::new("DELETE", &tag_path("id-ui"))
            .status(204)
            .text("text/plain", ""),
    ]);

    let out = tags_run(&server, &["delete", "frontend", "--force"]);
    out.assert_success();
    assert_eq!(
        out.json(),
        json!({"team": "core", "project": "web", "deleted": true, "tagId": "id-ui", "name": "frontend"})
    );
    assert_eq!(server.count("DELETE", &tag_path("id-ui")), 1);
}

#[test]
fn tags_delete_of_an_unknown_or_shared_name_deletes_nothing() {
    for (body, input) in [(TAGS_BODY, "docs"), (DUP_TAGS_BODY, "dup")] {
        let server = MockServer::start(vec![Route::new("GET", TAGS_PATH).json(body)]);

        let out = tags_run(&server, &["delete", input, "--force"]);
        assert_eq!(out.code, Some(1));
        assert!(server.requests().iter().all(|r| r.method == "GET"));
    }
}

#[test]
fn tags_take_team_and_project_from_the_project_file_and_say_so() {
    let server = MockServer::start(vec![Route::new("GET", TAGS_PATH).json("[]")]);
    let env = logged_in(&server);
    fs::write(
        env.work.join(".lazy-tracker.json"),
        r#"{"team":"core","project":"web"}"#,
    )
    .unwrap();

    let out = env.run(&["tags", "list"]);
    out.assert_success();
    assert_eq!(out.json()["project"], "web");
    assert!(out.stderr.contains("Using team core / project web from "));
    assert!(out.stderr.contains("/work/.lazy-tracker.json"));
}

const ASSIGNED_TICKETS_BODY: &str = r#"[
  {"id":"t1","ticket_number":1,"title":"Mine","state":"started","list_type":"current_backlog","project_key":"web","team_key":"core","owner_id":"u-bob","assignee_ids":["u-alice"]},
  {"id":"t2","ticket_number":2,"title":"Theirs","state":"started","list_type":"current_backlog","project_key":"web","team_key":"core","owner_id":null,"assignee_ids":["u-bob","u-gone"]},
  {"id":"t3","ticket_number":3,"title":"Nobody","state":"created","list_type":"icebox","project_key":"web","team_key":"core","owner_id":null,"assignee_ids":[]}
]"#;
const CORE_MEMBERS_BODY: &str = r#"[
  {"user_id":"u-alice","display_name":"Alice","email":"a@example.com","role":"owner"},
  {"user_id":"u-bob","display_name":"Bob","email":"b@example.com","role":"member"}
]"#;

#[test]
fn tickets_list_shows_assignee_and_owner_names_next_to_their_ids() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/tickets").json(ASSIGNED_TICKETS_BODY),
        Route::new("GET", "/api/v1/teams/core/members").json(CORE_MEMBERS_BODY),
    ]);
    let env = logged_in(&server);

    let out = env.run(&["tickets", "list"]);
    out.assert_success();
    let json = out.json();

    let first = json["tickets"][0].as_object().unwrap();
    let keys: Vec<_> = first.keys().cloned().collect();
    let owner_at = keys.iter().position(|k| k == "ownerId").unwrap();
    let assignees_at = keys.iter().position(|k| k == "assigneeIds").unwrap();
    assert_eq!(keys[owner_at + 1], "owner");
    assert_eq!(keys[assignees_at + 1], "assignees");
    assert_eq!(json["tickets"][0]["owner"], "Bob");
    assert_eq!(json["tickets"][0]["assignees"], json!(["Alice"]));
    assert_eq!(json["tickets"][1]["owner"], Value::Null);
    assert_eq!(json["tickets"][1]["assignees"], json!(["Bob", "u-gone"]));
    assert_eq!(
        json["tickets"][1]["assigneeIds"],
        json!(["u-bob", "u-gone"])
    );
    assert_eq!(server.count("GET", "/api/v1/teams/core/members"), 1);
}

#[test]
fn tickets_list_table_shows_assignees_by_default() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/tickets").json(ASSIGNED_TICKETS_BODY),
        Route::new("GET", "/api/v1/teams/core/members").json(CORE_MEMBERS_BODY),
    ]);
    let env = logged_in(&server);

    let out = env.run(&["tickets", "list", "--table"]);
    out.assert_success();
    let lines: Vec<_> = out.stdout.lines().collect();
    assert!(lines[0].trim_end().ends_with("Assignees"));
    assert!(lines[2].trim_end().ends_with("Alice"));
    assert!(lines[3].trim_end().ends_with("Bob, u-gone"));
    assert!(lines[4].trim_end().ends_with('-'));

    let owner = env.run(&[
        "tickets",
        "list",
        "--table",
        "--columns",
        "ticketNumber,owner",
    ]);
    owner.assert_success();
    assert_eq!(owner.stdout.lines().nth(2).unwrap().trim_end(), "1  Bob");
}

#[test]
fn tickets_list_without_member_access_warns_and_keeps_the_user_ids() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/tickets").json(ASSIGNED_TICKETS_BODY),
        Route::new("GET", "/api/v1/teams/core/members")
            .status(403)
            .json(r#"{"message":"forbidden"}"#),
    ]);
    let env = logged_in(&server);

    let out = env.run(&["tickets", "list"]);
    out.assert_success();
    let json = out.json();
    assert_eq!(json["tickets"][0]["owner"], "u-bob");
    assert_eq!(json["tickets"][0]["assignees"], json!(["u-alice"]));
    assert_eq!(
        out.stderr
            .matches("Could not fetch the members of team core")
            .count(),
        1
    );
}

#[test]
fn tickets_list_assignee_filter_accepts_names_and_me() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/teams/core/projects/web/tickets").json(ASSIGNED_TICKETS_BODY),
        Route::new("GET", "/api/v1/teams/core/members").json(CORE_MEMBERS_BODY),
        Route::new("GET", "/api/v1/userinfo").json(r#"{"id":"u-alice","display_name":"Alice"}"#),
    ]);
    let env = logged_in(&server);
    let list = |assignee: &str| {
        let out = env.run(&[
            "tickets",
            "list",
            "-t",
            "core",
            "-p",
            "web",
            "--assignee",
            assignee,
        ]);
        out.assert_success();
        let numbers: Vec<_> = out.json()["tickets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["ticketNumber"].as_u64().unwrap())
            .collect();
        numbers
    };

    assert_eq!(list("me"), [1]);
    assert_eq!(list("Bob"), [2]);
    assert_eq!(list("me, Bob"), [1, 2]);

    let unknown = env.run(&[
        "tickets",
        "list",
        "-t",
        "core",
        "-p",
        "web",
        "--assignee",
        "Zed",
    ]);
    assert_eq!(unknown.code, Some(1));
    assert!(unknown.stdout.is_empty());
    assert!(
        unknown
            .stderr
            .contains("No member named \"Zed\" in team core")
    );
}

#[test]
fn tickets_create_assigns_project_members_by_display_name() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/teams/core/projects/web/members").json(CORE_MEMBERS_BODY),
        Route::new("POST", "/api/v1/teams/core/projects/web/tickets")
            .json(r#"{"id":"t9","team_key":"core","owner_id":"u-alice","assignee_ids":["u-bob"]}"#),
        Route::new("GET", "/api/v1/teams/core/members").json(CORE_MEMBERS_BODY),
    ]);
    let env = logged_in(&server);

    let out = env.run(&[
        "tickets",
        "create",
        "-t",
        "core",
        "-p",
        "web",
        "--title",
        "T",
        "--assignee",
        "Bob",
    ]);
    out.assert_success();

    let post = server
        .requests()
        .into_iter()
        .find(|r| r.method == "POST")
        .unwrap();
    let body: Value = serde_json::from_str(&post.body).unwrap();
    assert_eq!(body["assignee_ids"], json!(["u-bob"]));
    assert_eq!(out.json()["ticket"]["assignees"], json!(["Bob"]));
    assert_eq!(out.json()["ticket"]["owner"], "Alice");
}

#[test]
fn tickets_create_refuses_a_display_name_shared_by_several_members() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/teams/core/projects/web/members").json(
            r#"[{"user_id":"u1","display_name":"Sam"},{"user_id":"u2","display_name":"Sam"}]"#,
        ),
    ]);
    let env = logged_in(&server);

    let out = env.run(&[
        "tickets",
        "create",
        "-t",
        "core",
        "-p",
        "web",
        "--title",
        "T",
        "--assignee",
        "Sam",
    ]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("\"Sam\" matches 2 members in core/web"));
    assert_eq!(
        server.count("POST", "/api/v1/teams/core/projects/web/tickets"),
        0
    );
}

#[test]
fn tickets_update_adds_assignees_from_the_tickets_own_project() {
    let path = format!("/api/v1/tickets/{TICKET_ID}");
    let server = MockServer::start(vec![
        Route::new("GET", &path).json(&format!(
            r#"{{"id":"{TICKET_ID}","team_key":"ops","project_key":"api","owner_id":null,"assignee_ids":["u-old"]}}"#
        )),
        Route::new("GET", "/api/v1/teams/ops/projects/api/members").json(
            r#"[{"user_id":"u-old","display_name":"Old"},{"user_id":"u-new","display_name":"New"}]"#,
        ),
        Route::new("POST", &format!("{path}/assignees")).json("{}"),
        Route::new("GET", "/api/v1/teams/ops/members").json(
            r#"[{"user_id":"u-old","display_name":"Old"},{"user_id":"u-new","display_name":"New"}]"#,
        ),
    ]);
    let env = logged_in(&server);
    fs::write(
        env.work.join(".lazy-tracker.json"),
        r#"{"team":"core","project":"web"}"#,
    )
    .unwrap();

    let out = env.run(&["tickets", "update", TICKET_ID, "--assignee", "New"]);
    out.assert_success();

    let assign = server
        .requests()
        .into_iter()
        .find(|r| r.method == "POST")
        .unwrap();
    let body: Value = serde_json::from_str(&assign.body).unwrap();
    assert_eq!(body, json!({"assignee_id": "u-new"}));
    assert_eq!(server.count("PUT", &path), 0);
    assert_eq!(
        server.count("GET", "/api/v1/teams/core/projects/web/members"),
        0
    );
    assert_eq!(out.json()["ticket"]["assignees"], json!(["Old"]));
}

#[test]
fn tickets_update_with_an_unknown_assignee_changes_nothing() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/teams/core/projects/web/tickets/by-number/7")
            .json(r#"{"id":"t-7","team_key":"core","project_key":"web"}"#),
        Route::new("GET", "/api/v1/teams/core/projects/web/members").json(CORE_MEMBERS_BODY),
    ]);
    let env = logged_in(&server);

    let out = env.run(&[
        "tickets",
        "update",
        "7",
        "-t",
        "core",
        "-p",
        "web",
        "--state",
        "started",
        "--assignee",
        "Zed",
    ]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("No member named \"Zed\" in core/web"));
    assert!(server.requests().iter().all(|r| r.method == "GET"));
}

#[test]
fn teams_members_lists_display_names_with_user_ids() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/teams/core/members").json(CORE_MEMBERS_BODY),
    ]);
    let env = logged_in(&server);

    let out = env.run(&["teams", "members", "core"]);
    out.assert_success();
    let lines: Vec<_> = out.stdout.lines().filter(|l| !l.is_empty()).collect();
    assert!(lines[0].starts_with("Display Name"));
    assert!(lines[2].starts_with("Alice") && lines[2].trim_end().ends_with("u-alice"));

    let json = env.run(&["teams", "members", "core", "--json"]);
    json.assert_success();
    assert_eq!(json.json()[1]["displayName"], "Bob");
    assert_eq!(json.json()[1]["role"], "member");
}

#[test]
fn tickets_list_assignee_me_works_without_member_access() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/tickets").json(ASSIGNED_TICKETS_BODY),
        Route::new("GET", "/api/v1/teams/core/members")
            .status(403)
            .json(r#"{"message":"forbidden"}"#),
        Route::new("GET", "/api/v1/userinfo").json(r#"{"id":"u-bob"}"#),
    ]);
    let env = logged_in(&server);

    let out = env.run(&["tickets", "list", "--assignee", "me"]);
    out.assert_success();
    assert_eq!(out.json()["count"], 1);
    assert_eq!(out.json()["tickets"][0]["ticketNumber"], 2);
    assert_eq!(
        out.stderr
            .matches("Could not fetch the members of team core")
            .count(),
        1
    );
}

#[test]
fn tickets_update_that_fails_midway_says_what_was_already_changed() {
    let path = format!("/api/v1/tickets/{TICKET_ID}");
    let assignees = format!("{path}/assignees");
    let server = MockServer::start(vec![
        Route::new("GET", &path).json(r#"{"team_key":"core","project_key":"web"}"#),
        Route::new("GET", "/api/v1/teams/core/projects/web/members").json(CORE_MEMBERS_BODY),
        Route::new("PUT", &path).json(r#"{"id":"x"}"#),
        Route::new("POST", &assignees).json("{}").times(1),
        Route::new("POST", &assignees)
            .status(500)
            .json(r#"{"message":"boom"}"#),
    ]);
    let env = logged_in(&server);

    let out = env.run(&[
        "tickets",
        "update",
        TICKET_ID,
        "--state",
        "started",
        "--assignee",
        "Alice,Bob",
    ]);
    assert_eq!(out.code, Some(1));
    assert!(out.stdout.is_empty());
    assert!(
        out.stderr.contains(
            "partly changed before the failure (fields updated, 1 of 2 assignee(s) added)"
        )
    );
}

#[test]
fn a_table_without_name_columns_does_not_fetch_members() {
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/tickets").json(ASSIGNED_TICKETS_BODY),
    ]);
    let env = logged_in(&server);

    let out = env.run(&[
        "tickets",
        "list",
        "--table",
        "--columns",
        "ticketNumber,title",
    ]);
    out.assert_success();
    assert_eq!(server.count("GET", "/api/v1/teams/core/members"), 0);
    assert!(!out.stderr.contains("Could not fetch the members"));
}

#[test]
fn tickets_update_says_the_change_was_made_when_reading_it_back_fails() {
    let path = format!("/api/v1/tickets/{TICKET_ID}");
    let server = MockServer::start(vec![
        Route::new("GET", &path)
            .json(r#"{"team_key":"core","project_key":"web"}"#)
            .times(1),
        Route::new("GET", &path)
            .status(500)
            .json(r#"{"message":"boom"}"#),
        Route::new("GET", "/api/v1/teams/core/projects/web/members").json(CORE_MEMBERS_BODY),
        Route::new("POST", &format!("{path}/assignees")).json("{}"),
    ]);
    let env = logged_in(&server);

    let out = env.run(&["tickets", "update", TICKET_ID, "--assignee", "Bob"]);
    assert_eq!(out.code, Some(1));
    assert!(out.stdout.is_empty());
    assert!(
        out.stderr
            .contains("The ticket was changed (1 assignee(s) added), but reading it back failed")
    );
}

#[test]
fn completions_prints_a_script_for_every_supported_shell() {
    let env = TestEnv::new("http://127.0.0.1:1");

    for shell in ["bash", "zsh", "fish", "elvish", "powershell"] {
        let out = env.run(&["completions", shell]);
        out.assert_success();
        assert!(out.stdout.contains("tickets"), "{shell}: no subcommand");
        assert!(out.stdout.contains("config:set"), "{shell}: no config:set");
    }
}

#[test]
fn completions_rejects_an_unknown_shell_with_exit_code_2() {
    let env = TestEnv::new("http://127.0.0.1:1");

    let out = env.run(&["completions", "tcsh"]);

    assert_eq!(out.code, Some(2));
}

fn ticket_path() -> String {
    format!("/api/v1/tickets/{TICKET_ID}")
}

fn ticket_with_tags(tag_ids: &str) -> String {
    format!(r#"{{"id":"{TICKET_ID}","team_key":"core","project_key":"web","tag_ids":{tag_ids}}}"#)
}

fn tags_update_server(tag_ids: &str) -> MockServer {
    let path = ticket_path();
    MockServer::start(vec![
        Route::new("GET", &path).json(&ticket_with_tags(tag_ids)),
        Route::new("GET", TAGS_PATH).json(TAGS_BODY),
        Route::new("PUT", &path).json(r#"{"id":"x"}"#),
    ])
}

fn put_body(server: &MockServer) -> Value {
    let put = server
        .requests()
        .into_iter()
        .find(|r| r.method == "PUT")
        .expect("a PUT request");
    serde_json::from_str(&put.body).unwrap()
}

#[test]
fn tickets_update_tag_adds_to_the_existing_tags() {
    let server = tags_update_server(r#"["id-bug"]"#);
    let env = logged_in(&server);

    env.run(&["tickets", "update", TICKET_ID, "--tag", "frontend"])
        .assert_success();
    assert_eq!(put_body(&server), json!({"tag_ids": ["id-bug", "id-ui"]}));
}

#[test]
fn tickets_update_remove_tag_drops_only_that_tag() {
    let server = tags_update_server(r#"["id-bug","id-ui"]"#);
    let env = logged_in(&server);

    env.run(&["tickets", "update", TICKET_ID, "--remove-tag", "bug"])
        .assert_success();
    assert_eq!(put_body(&server), json!({"tag_ids": ["id-ui"]}));
}

#[test]
fn tickets_update_removing_the_last_tag_sends_an_empty_list() {
    let server = tags_update_server(r#"["id-bug"]"#);
    let env = logged_in(&server);

    env.run(&["tickets", "update", TICKET_ID, "--remove-tag", "id-bug"])
        .assert_success();
    assert_eq!(put_body(&server), json!({"tag_ids": []}));
}

#[test]
fn tickets_update_tag_and_remove_tag_go_in_one_put_with_other_fields() {
    let server = tags_update_server(r#"["id-bug"]"#);
    let env = logged_in(&server);

    env.run(&[
        "tickets",
        "update",
        TICKET_ID,
        "--title",
        "New",
        "--tag",
        "frontend",
        "--remove-tag",
        "bug",
    ])
    .assert_success();
    assert_eq!(server.count("PUT", &ticket_path()), 1);
    assert_eq!(
        put_body(&server),
        json!({"title": "New", "tag_ids": ["id-ui"]})
    );
}

#[test]
fn tickets_update_without_tag_options_omits_tag_ids() {
    let server = tags_update_server(r#"["id-bug"]"#);
    let env = logged_in(&server);

    env.run(&["tickets", "update", TICKET_ID, "--title", "New"])
        .assert_success();
    assert_eq!(put_body(&server), json!({"title": "New"}));
    assert_eq!(server.count("GET", TAGS_PATH), 0);
}

#[test]
fn tickets_update_tag_already_attached_sends_no_put_and_prints_the_ticket() {
    let server = tags_update_server(r#"["id-bug"]"#);
    let env = logged_in(&server);

    let out = env.run(&["tickets", "update", TICKET_ID, "--tag", "bug"]);
    out.assert_success();
    assert_eq!(server.count("PUT", &ticket_path()), 0);
    assert_eq!(out.json()["ticket"]["tagIds"], json!(["id-bug"]));
}

#[test]
fn tickets_update_remove_tag_not_attached_sends_no_put() {
    let server = tags_update_server(r#"["id-bug"]"#);
    let env = logged_in(&server);

    env.run(&["tickets", "update", TICKET_ID, "--remove-tag", "frontend"])
        .assert_success();
    assert_eq!(server.count("PUT", &ticket_path()), 0);
}

#[test]
fn tickets_update_with_the_same_tag_in_both_options_is_a_usage_error_without_requests() {
    let server = tags_update_server(r#"["id-bug"]"#);
    let env = logged_in(&server);

    let out = env.run(&[
        "tickets",
        "update",
        TICKET_ID,
        "--tag",
        "bug",
        "--remove-tag",
        "bug",
    ]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("both --tag and --remove-tag"));
    assert!(server.requests().is_empty());
}

#[test]
fn tickets_update_with_a_name_and_the_id_of_one_tag_in_both_options_is_refused() {
    let server = tags_update_server(r#"["id-bug"]"#);
    let env = logged_in(&server);

    let out = env.run(&[
        "tickets",
        "update",
        TICKET_ID,
        "--tag",
        "bug",
        "--remove-tag",
        "id-bug",
    ]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("both resolve to the tag id-bug"));
    assert_eq!(server.count("PUT", &ticket_path()), 0);
}

#[test]
fn tickets_update_with_an_unknown_tag_changes_nothing() {
    let server = tags_update_server(r#"["id-bug"]"#);
    let env = logged_in(&server);

    let out = env.run(&[
        "tickets",
        "update",
        TICKET_ID,
        "--title",
        "New",
        "--remove-tag",
        "docs",
    ]);
    assert_eq!(out.code, Some(1));
    assert!(out.stderr.contains("Unknown tag: docs"));
    assert!(server.requests().iter().all(|r| r.method == "GET"));
}

#[test]
fn tickets_update_resolves_tags_in_the_tickets_own_project() {
    let path = ticket_path();
    let server = MockServer::start(vec![
        Route::new("GET", &path).json(&format!(
            r#"{{"id":"{TICKET_ID}","team_key":"ops","project_key":"api","tag_ids":[]}}"#
        )),
        Route::new("GET", "/api/v1/teams/ops/projects/api/tags")
            .json(r#"[{"id":"ops-bug","name":"bug"}]"#),
        Route::new("PUT", &path).json(r#"{"id":"x"}"#),
    ]);
    let env = logged_in(&server);
    fs::write(
        env.work.join(".lazy-tracker.json"),
        r#"{"team":"core","project":"web"}"#,
    )
    .unwrap();

    env.run(&["tickets", "update", TICKET_ID, "--tag", "bug"])
        .assert_success();
    assert_eq!(put_body(&server), json!({"tag_ids": ["ops-bug"]}));
    assert_eq!(server.count("GET", TAGS_PATH), 0);
}

#[test]
fn tickets_update_by_number_with_tags_and_assignee_fetches_the_ticket_once() {
    let path = ticket_path();
    let server = MockServer::start(vec![
        Route::new("GET", "/api/v1/teams/core/projects/web/tickets/by-number/7").json(&format!(
            r#"{{"id":"{TICKET_ID}","team_key":"core","project_key":"web","tag_ids":[]}}"#
        )),
        Route::new("GET", TAGS_PATH).json(TAGS_BODY),
        Route::new("GET", "/api/v1/teams/core/projects/web/members").json(CORE_MEMBERS_BODY),
        Route::new("PUT", &path).json(r#"{"id":"x"}"#),
        Route::new("POST", &format!("{path}/assignees")).json("{}"),
        Route::new("GET", &path).json(r#"{"id":"x"}"#),
    ]);
    let env = logged_in(&server);

    env.run(&[
        "tickets",
        "update",
        "7",
        "-t",
        "core",
        "-p",
        "web",
        "--tag",
        "bug",
        "--assignee",
        "Bob",
    ])
    .assert_success();
    assert_eq!(put_body(&server), json!({"tag_ids": ["id-bug"]}));
    assert_eq!(server.count("GET", &path), 1);
}

const CORE_MEMBERS_PATH: &str = "/api/v1/teams/core/members";
const BY_NUMBER_PATH: &str = "/api/v1/teams/core/projects/web/tickets/by-number/7";
const CHAT_PATH: &str = "/api/v1/chats/c1";

fn chats_path() -> String {
    format!("/api/v1/tickets/{TICKET_ID}/chats")
}

fn chat(id: &str, user_id: Value) -> Value {
    json!({
        "id": id, "ticket_id": TICKET_ID, "user_id": user_id,
        "message": "hi", "created_at": 1, "updated_at": 2
    })
}

fn chats_body() -> String {
    json!([
        chat("c1", json!("u-alice")),
        chat("c2", json!("u-bob")),
        chat("c3", json!("u-gone")),
        chat("c4", Value::Null),
        chat("c5", json!("u-alice")),
    ])
    .to_string()
}

fn commented_ticket() -> Route {
    Route::new("GET", &ticket_path())
        .json(&json!({"id": TICKET_ID, "team_key": "core"}).to_string())
}

fn core_members() -> Route {
    Route::new("GET", CORE_MEMBERS_PATH).json(CORE_MEMBERS_BODY)
}

fn assert_author_follows_the_id(comment: &Value, user: &str) {
    let keys: Vec<_> = comment.as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        [
            "id",
            "ticketId",
            "userId",
            "user",
            "message",
            "createdAt",
            "updatedAt"
        ]
    );
    assert_eq!(comment["userId"], "u-alice");
    assert_eq!(comment["user"], user);
}

#[test]
fn comments_list_by_uuid_names_authors_from_one_ticket_and_one_member_fetch() {
    let server = MockServer::start(vec![
        Route::new("GET", &chats_path()).json(&chats_body()),
        commented_ticket(),
        core_members(),
    ]);
    let env = logged_in(&server);

    let out = env.run(&["comments", "list", TICKET_ID]);
    out.assert_success();
    let json = out.json();
    let comments = json["comments"].as_array().unwrap();
    assert_author_follows_the_id(&comments[0], "Alice");
    let users: Vec<_> = comments.iter().map(|c| c["user"].clone()).collect();
    assert_eq!(
        json!(users),
        json!(["Alice", "Bob", "u-gone", null, "Alice"])
    );
    assert_eq!(comments[2]["userId"], "u-gone");
    assert_eq!(comments[3]["userId"], Value::Null);
    assert_eq!(server.count("GET", &ticket_path()), 1);
    assert_eq!(server.count("GET", CORE_MEMBERS_PATH), 1);
    assert_eq!(server.requests().len(), 3);
}

#[test]
fn comments_list_by_number_takes_the_team_from_the_number_lookup() {
    let server = MockServer::start(vec![
        Route::new("GET", BY_NUMBER_PATH).json(&json!({"id": TICKET_ID}).to_string()),
        Route::new("GET", &chats_path()).json(&chats_body()),
        core_members(),
    ]);
    let env = logged_in(&server);

    let out = env.run(&["comments", "list", "7", "-t", "core", "-p", "web"]);
    out.assert_success();
    assert_author_follows_the_id(&out.json()["comments"][0], "Alice");
    assert_eq!(server.count("GET", &ticket_path()), 0);
    assert_eq!(server.requests().len(), 3);
}

#[test]
fn comments_list_without_any_author_fetches_no_names() {
    for body in [json!([]), json!([chat("c1", Value::Null)])] {
        let server = MockServer::start(vec![
            Route::new("GET", &chats_path()).json(&body.to_string()),
        ]);
        let env = logged_in(&server);

        let out = env.run(&["comments", "list", TICKET_ID]);
        out.assert_success();
        for comment in out.json()["comments"].as_array().unwrap() {
            assert_eq!(comment.get("user"), Some(&Value::Null));
        }
        assert_eq!(server.requests().len(), 1);
    }
}

#[test]
fn comments_list_without_member_access_warns_once_and_keeps_the_user_ids() {
    let server = MockServer::start(vec![
        Route::new("GET", &chats_path()).json(&chats_body()),
        commented_ticket(),
        Route::new("GET", CORE_MEMBERS_PATH)
            .status(403)
            .json(r#"{"message":"forbidden"}"#),
    ]);
    let env = logged_in(&server);

    let out = env.run(&["comments", "list", TICKET_ID]);
    out.assert_success();
    for comment in out.json()["comments"].as_array().unwrap() {
        assert_eq!(comment.get("user"), comment.get("userId"));
    }
    let warning = "Could not fetch the members of team core";
    assert_eq!(out.stderr.matches(warning).count(), 1, "{}", out.stderr);
    assert_eq!(server.count("GET", CORE_MEMBERS_PATH), 1);
}

#[test]
fn comments_add_names_the_author_for_a_uuid_and_for_a_number() {
    let server = MockServer::start(vec![
        Route::new("GET", BY_NUMBER_PATH).json(&json!({"id": TICKET_ID}).to_string()),
        Route::new("POST", &chats_path())
            .status(201)
            .json(&chat("c1", json!("u-alice")).to_string()),
        commented_ticket(),
        core_members(),
    ]);
    let env = logged_in(&server);

    let by_uuid = env.run(&["comments", "add", TICKET_ID, "-m", "hi"]);
    by_uuid.assert_success();
    assert_author_follows_the_id(&by_uuid.json()["comment"], "Alice");
    assert_eq!(server.count("GET", &ticket_path()), 1);

    let by_number = env.run(&[
        "comments", "add", "7", "-t", "core", "-p", "web", "-m", "hi",
    ]);
    by_number.assert_success();
    assert_author_follows_the_id(&by_number.json()["comment"], "Alice");
    assert_eq!(server.count("GET", &ticket_path()), 1);
    assert_eq!(server.count("GET", CORE_MEMBERS_PATH), 2);
}

#[test]
fn comments_update_finds_the_team_through_the_ticket_of_the_comment() {
    let server = MockServer::start(vec![
        Route::new("PUT", CHAT_PATH).json(&chat("c1", json!("u-alice")).to_string()),
        commented_ticket(),
        core_members(),
    ]);
    let env = logged_in(&server);

    let out = env.run(&["comments", "update", "c1", "-m", "hi"]);
    out.assert_success();
    assert_author_follows_the_id(&out.json()["comment"], "Alice");
    assert_eq!(server.count("GET", &ticket_path()), 1);
    assert_eq!(server.count("GET", CORE_MEMBERS_PATH), 1);
}

#[test]
fn a_written_comment_is_reported_as_success_before_a_failed_author_lookup() {
    let written = chat("c1", json!("u-alice")).to_string();
    let forbidden = |path: &str| {
        Route::new("GET", path)
            .status(403)
            .json(r#"{"message":"forbidden"}"#)
    };
    let failures = [
        (
            vec![forbidden(&ticket_path())],
            "Could not determine the team of the commented ticket",
        ),
        (
            vec![commented_ticket(), forbidden(CORE_MEMBERS_PATH)],
            "Could not fetch the members of team core",
        ),
    ];
    for (lookups, warning) in failures {
        let mut routes = vec![
            Route::new("POST", &chats_path()).status(201).json(&written),
            Route::new("PUT", CHAT_PATH).json(&written),
        ];
        routes.extend(lookups);
        let server = MockServer::start(routes);
        let env = logged_in(&server);

        for (command, target, success) in [
            ("add", TICKET_ID, "Comment added"),
            ("update", "c1", "Comment updated"),
        ] {
            let out = env.run(&["comments", command, target, "-m", "hi"]);
            out.assert_success();
            assert_author_follows_the_id(&out.json()["comment"], "u-alice");
            assert_eq!(out.stderr.matches(warning).count(), 1, "{}", out.stderr);
            assert!(
                out.stderr.find(success).unwrap() < out.stderr.find(warning).unwrap(),
                "{}",
                out.stderr
            );
        }
    }
}
