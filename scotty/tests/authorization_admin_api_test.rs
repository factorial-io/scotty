//! The admin API refuses policy changes that would not load with 4xx and a
//! message naming the offending value, and leaves `policy.yaml` unchanged.

use axum_test::{TestResponse, TestServer};
use scotty::api::router::ApiRoutes;
use scotty::api::test_utils::create_test_app_state_with_policy_dir;
use serde_json::{json, Value};

const ADMIN: &str = "admin@example.com";

const POLICY: &str = r#"
scopes:
  staging: { description: Staging, created_at: 2024-01-01T00:00:00Z }
roles:
  admin: { permissions: ['*'], description: Admin }
  developer: { permissions: [view, manage], description: Developer }
assignments:
  admin@example.com:
    - { role: admin, scopes: ['*'] }
"#;

/// A server in dev auth mode acting as [`ADMIN`], and the policy file it
/// writes to.
async fn admin_server() -> (TestServer, std::path::PathBuf) {
    server_with(POLICY, "dev").await
}

/// A server with `policy` in `auth_mode`, and the policy file it writes to.
/// In bearer mode the tokens come from `tests/test_bearer_auth.yaml`.
async fn server_with(policy: &str, auth_mode: &str) -> (TestServer, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap().keep();
    std::fs::write(dir.join("policy.yaml"), policy).unwrap();
    let settings: scotty::settings::config::Settings = config::Config::builder()
        .add_source(config::File::with_name("tests/test_bearer_auth"))
        .set_override("api.auth_mode", auth_mode)
        .unwrap()
        .set_override("api.dev_user_email", ADMIN)
        .unwrap()
        .set_override("api.rate_limiting.enabled", false)
        .unwrap()
        .build()
        .unwrap()
        .try_deserialize()
        .unwrap();
    let state = create_test_app_state_with_policy_dir(settings, None, dir.to_str().unwrap()).await;
    // The state works on a copy of `dir`.
    let policy = std::path::PathBuf::from(state.auth_service.config_path());
    (TestServer::new(ApiRoutes::create(state)), policy)
}

fn message(response: &TestResponse) -> String {
    let body: Value = response.json();
    assert_eq!(body["error"], true, "{body}");
    body["message"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn role_created_via_api_is_saved_and_loads_again() {
    let (server, policy) = admin_server().await;
    let response = server
        .post("/api/v1/authenticated/admin/roles")
        .json(&json!({ "name": "auditor", "permissions": ["view"], "description": "Audit" }))
        .await;
    assert_eq!(response.status_code(), 200, "{}", response.text());

    let written = std::fs::read_to_string(&policy).unwrap();
    assert!(written.contains("auditor"), "{written}");
    let dir = policy.parent().unwrap().to_str().unwrap();
    let reloaded = scotty::services::AuthorizationService::new(dir)
        .await
        .unwrap();
    assert!(reloaded
        .list_roles()
        .await
        .iter()
        .any(|(name, _)| name == "auditor"));
}

/// Each case: request, expected status, value the message must name.
#[tokio::test]
async fn invalid_changes_are_refused_with_4xx_naming_the_value() {
    let (server, policy) = admin_server().await;
    let before = std::fs::read_to_string(&policy).unwrap();
    let cases: [(&str, Value, u16, &str); 5] = [
        (
            "roles",
            json!({ "name": "auditor", "permissions": ["veiw"], "description": "Audit" }),
            400,
            "veiw",
        ),
        (
            "assignments",
            json!({ "user_id": "jane@example.com", "role": "devloper", "scopes": ["staging"] }),
            400,
            "devloper",
        ),
        (
            "assignments",
            json!({ "user_id": "jane@example.com", "role": "developer", "scopes": ["stagin"] }),
            400,
            "stagin",
        ),
        (
            "scopes",
            json!({ "name": "staging", "description": "again" }),
            409,
            "staging",
        ),
        (
            "roles",
            json!({ "name": "developer", "permissions": ["view"], "description": "again" }),
            409,
            "developer",
        ),
    ];
    for (endpoint, body, status, named) in cases {
        let response = server
            .post(&format!("/api/v1/authenticated/admin/{endpoint}"))
            .json(&body)
            .await;
        assert_eq!(response.status_code(), status, "{endpoint} {body}");
        let message = message(&response);
        assert!(message.contains(named), "{endpoint}: {message}");
    }
    assert_eq!(std::fs::read_to_string(&policy).unwrap(), before);
}

#[tokio::test]
async fn empty_fields_are_refused_with_400() {
    let (server, _policy) = admin_server().await;
    for (endpoint, body) in [
        ("scopes", json!({ "name": " ", "description": "d" })),
        ("scopes", json!({ "name": "qa", "description": "" })),
        (
            "roles",
            json!({ "name": "", "permissions": ["view"], "description": "d" }),
        ),
        (
            "roles",
            json!({ "name": "r", "permissions": ["view"], "description": " " }),
        ),
        (
            "roles",
            json!({ "name": "r", "permissions": [], "description": "d" }),
        ),
        (
            "assignments",
            json!({ "user_id": "", "role": "admin", "scopes": ["staging"] }),
        ),
        (
            "assignments",
            json!({ "user_id": "@nodot", "role": "admin", "scopes": ["staging"] }),
        ),
        (
            "assignments",
            json!({ "user_id": "u@example.com", "role": "", "scopes": ["staging"] }),
        ),
        (
            "assignments",
            json!({ "user_id": "u@example.com", "role": "admin", "scopes": [] }),
        ),
    ] {
        let response = server
            .post(&format!("/api/v1/authenticated/admin/{endpoint}"))
            .json(&body)
            .await;
        assert_eq!(response.status_code(), 400, "{endpoint} {body}");
    }
}

#[tokio::test]
async fn valid_assignment_is_accepted() {
    let (server, _policy) = admin_server().await;
    let response = server
        .post("/api/v1/authenticated/admin/assignments")
        .json(&json!({ "user_id": "jane@example.com", "role": "developer", "scopes": ["staging"] }))
        .await;
    assert_eq!(response.status_code(), 200, "{}", response.text());
    let body: Value = response.json();
    assert_eq!(body["success"], true);
}

async fn assign(server: &TestServer, user: &str, role: &str) {
    let response = server
        .post("/api/v1/authenticated/admin/assignments")
        .json(&json!({ "user_id": user, "role": role, "scopes": ["staging"] }))
        .await;
    assert_eq!(response.status_code(), 200, "{}", response.text());
}

#[tokio::test]
async fn role_update_replaces_permissions_and_is_saved() {
    let (server, policy) = admin_server().await;
    let response = server
        .patch("/api/v1/authenticated/admin/roles/developer")
        .json(&json!({ "permissions": ["view", "logs"] }))
        .await;
    assert_eq!(response.status_code(), 200, "{}", response.text());

    let response = server
        .patch("/api/v1/authenticated/admin/roles/developer")
        .json(&json!({ "description": "Read and logs" }))
        .await;
    assert_eq!(response.status_code(), 200, "{}", response.text());

    let dir = policy.parent().unwrap().to_str().unwrap();
    let reloaded = scotty::services::AuthorizationService::new(dir)
        .await
        .unwrap();
    let roles = reloaded.list_roles().await;
    let (_, developer) = roles.iter().find(|(n, _)| n == "developer").unwrap();
    assert_eq!(developer.description, "Read and logs");
    let perms: Vec<String> = developer
        .permissions
        .iter()
        .map(|p| p.as_policy_string())
        .collect();
    assert_eq!(perms, ["view", "logs"]);
}

/// Each case: method, path, body, expected status, value the message must name.
#[tokio::test]
async fn invalid_role_changes_are_refused_and_change_nothing() {
    let (server, policy) = admin_server().await;
    assign(&server, "jane@example.com", "developer").await;
    assign(&server, "@example.org", "developer").await;
    let before = std::fs::read_to_string(&policy).unwrap();

    let roles = "/api/v1/authenticated/admin/roles";
    let cases: Vec<(&str, String, Option<Value>, u16, &str)> = vec![
        (
            "PATCH",
            format!("{roles}/devloper"),
            Some(json!({ "description": "x" })),
            404,
            "devloper",
        ),
        (
            "PATCH",
            format!("{roles}/developer"),
            Some(json!({})),
            400,
            "description",
        ),
        (
            "PATCH",
            format!("{roles}/developer"),
            Some(json!({ "description": " " })),
            400,
            "description",
        ),
        (
            "PATCH",
            format!("{roles}/developer"),
            Some(json!({ "permissions": [] })),
            400,
            "permission",
        ),
        (
            "PATCH",
            format!("{roles}/developer"),
            Some(json!({ "permissions": ["veiw"] })),
            400,
            "veiw",
        ),
        ("DELETE", format!("{roles}/devloper"), None, 404, "devloper"),
        (
            "DELETE",
            format!("{roles}/developer"),
            None,
            409,
            "jane@example.com",
        ),
        (
            "DELETE",
            format!("{roles}/developer"),
            None,
            409,
            "@example.org",
        ),
        // The caller holds admin_write only through `admin`.
        (
            "PATCH",
            format!("{roles}/admin"),
            Some(json!({ "permissions": ["admin_read"] })),
            409,
            "admin_write",
        ),
    ];
    for (method, path, body, status, needle) in cases {
        let request = match method {
            "PATCH" => server.patch(&path),
            _ => server.delete(&path),
        };
        let response = match body {
            Some(body) => request.json(&body).await,
            None => request.await,
        };
        assert_eq!(
            response.status_code(),
            status,
            "{method} {path}: {}",
            response.text()
        );
        let msg = message(&response);
        assert!(msg.contains(needle), "{method} {path}: {msg}");
    }
    assert_eq!(std::fs::read_to_string(&policy).unwrap(), before);
}

#[tokio::test]
async fn unused_role_is_deleted() {
    let (server, policy) = admin_server().await;
    let response = server
        .delete("/api/v1/authenticated/admin/roles/developer")
        .await;
    assert_eq!(response.status_code(), 200, "{}", response.text());
    let written = std::fs::read_to_string(&policy).unwrap();
    assert!(!written.contains("developer"), "{written}");
}

#[tokio::test]
async fn admin_write_through_another_role_allows_the_change() {
    let (server, _policy) = admin_server().await;
    let response = server
        .post("/api/v1/authenticated/admin/roles")
        .json(&json!({ "name": "ops", "permissions": ["admin_read", "admin_write"], "description": "Ops" }))
        .await;
    assert_eq!(response.status_code(), 200, "{}", response.text());
    assign(&server, ADMIN, "ops").await;

    let response = server
        .patch("/api/v1/authenticated/admin/roles/admin")
        .json(&json!({ "permissions": ["view"] }))
        .await;
    assert_eq!(response.status_code(), 200, "{}", response.text());

    // Now `ops` is the caller's only source of admin_write.
    let response = server
        .patch("/api/v1/authenticated/admin/roles/ops")
        .json(&json!({ "permissions": ["admin_read"] }))
        .await;
    assert_eq!(response.status_code(), 409, "{}", response.text());
}

#[tokio::test]
async fn role_names_are_taken_from_one_encoded_path_segment() {
    let (server, policy) = admin_server().await;
    let response = server
        .post("/api/v1/authenticated/admin/roles")
        .json(&json!({ "name": "ops/team a?b", "permissions": ["view"], "description": "Ops" }))
        .await;
    assert_eq!(response.status_code(), 200, "{}", response.text());

    let path = "/api/v1/authenticated/admin/roles/ops%2Fteam%20a%3Fb";
    let response = server
        .patch(path)
        .json(&json!({ "description": "Ops team" }))
        .await;
    assert_eq!(response.status_code(), 200, "{}", response.text());
    let response = server.delete(path).await;
    assert_eq!(response.status_code(), 200, "{}", response.text());
    assert!(!std::fs::read_to_string(&policy)
        .unwrap()
        .contains("ops/team"));
}

/// The lockout check sees bearer-token callers as the permission check does.
#[tokio::test]
async fn lockout_check_uses_the_bearer_identity() {
    const BEARER_POLICY: &str = r#"
scopes:
  staging: { description: Staging, created_at: 2024-01-01T00:00:00Z }
roles:
  admin: { permissions: ['*'], description: Admin }
  developer: { permissions: [view], description: Developer }
assignments:
  identifier:admin:
    - { role: admin, scopes: ['*'] }
"#;
    let (server, _policy) = server_with(BEARER_POLICY, "bearer").await;
    let token = "test-bearer-token-123";

    let response = server
        .patch("/api/v1/authenticated/admin/roles/developer")
        .authorization_bearer(token)
        .json(&json!({ "permissions": ["view", "logs"] }))
        .await;
    assert_eq!(response.status_code(), 200, "{}", response.text());

    let response = server
        .patch("/api/v1/authenticated/admin/roles/admin")
        .authorization_bearer(token)
        .json(&json!({ "permissions": ["admin_read"] }))
        .await;
    assert_eq!(response.status_code(), 409, "{}", response.text());
}
