//! Uploading, reviewing, revoking and deleting blueprints through the admin
//! API, with separate uploader and approver tokens.

use axum_test::TestServer;
use base64::prelude::*;
use scotty::api::router::ApiRoutes;
use scotty::api::test_utils::create_test_app_state_with_policy_dir;
use scotty::app_state::SharedAppState;
use scotty_core::apps::app_data::{AppData, AppSettings};
use serde_json::{json, Value};

const POLICY: &str = r#"
scopes:
  default: { description: d, created_at: 2024-01-01T00:00:00Z }
roles:
  uploader: { permissions: [view, create, blueprint_manage], description: d }
  approver: { permissions: [view, blueprint_approve], description: d }
  both: { permissions: [blueprint_manage, blueprint_approve], description: d }
  admin_only: { permissions: [view, admin_write], description: d }
assignments:
  identifier:ann: [{ role: uploader, scopes: [default] }]
  identifier:bob: [{ role: approver, scopes: [default] }]
  identifier:dana: [{ role: both, scopes: [default] }]
  identifier:carl: [{ role: admin_only, scopes: [default] }]
"#;

const COMPOSE: &str = "services:\n  web:\n    image: nginx\n    volumes:\n      - ./site.conf:/etc/nginx/conf.d/default.conf:ro\n";
const YAML: &str = "name: Hugo\ndescription: Hugo site\nrequired_services: [web]\n\
                    public_services: {web: 80}\nactions: {}\ntemplate: {}\n";

struct Env {
    state: SharedAppState,
    _dirs: Vec<tempfile::TempDir>,
    upload_dir: std::path::PathBuf,
}

async fn env_with(upload_dir: Option<std::path::PathBuf>) -> Env {
    let policy = tempfile::tempdir().unwrap();
    std::fs::write(policy.path().join("policy.yaml"), POLICY).unwrap();
    let uploads = tempfile::tempdir().unwrap();
    let upload_dir = upload_dir.unwrap_or_else(|| uploads.path().to_path_buf());
    let mut builder = config::Config::builder()
        .add_source(config::File::with_name("tests/test_bearer_auth"))
        .set_override("api.rate_limiting.enabled", false)
        .unwrap()
        .set_override("apps.blueprint_upload_dir", upload_dir.to_str().unwrap())
        .unwrap();
    for user in ["ann", "bob", "dana", "carl"] {
        builder = builder
            .set_override(format!("api.bearer_tokens.{user}"), format!("{user}-token"))
            .unwrap();
    }
    let settings: scotty::settings::config::Settings =
        builder.build().unwrap().try_deserialize().unwrap();
    let state =
        create_test_app_state_with_policy_dir(settings, None, policy.path().to_str().unwrap())
            .await;
    Env {
        state,
        _dirs: vec![policy, uploads],
        upload_dir,
    }
}

fn server(env: &Env) -> TestServer {
    TestServer::new(ApiRoutes::create(env.state.clone()))
}

fn files(compose: &str) -> Value {
    json!({ "files": { "files": [
        { "name": "blueprint.yaml", "content": BASE64_STANDARD.encode(YAML) },
        { "name": "docker-compose.yml", "content": BASE64_STANDARD.encode(compose) },
        { "name": "site.conf", "content": BASE64_STANDARD.encode("server {}") },
    ]}})
}

async fn upload(server: &TestServer, user: &str, name: &str, compose: &str) -> (u16, Value) {
    let response = server
        .post(&format!("/api/v1/authenticated/admin/blueprints/{name}"))
        .authorization_bearer(format!("{user}-token"))
        .json(&files(compose))
        .await;
    let status = response.status_code().as_u16();
    (
        status,
        serde_json::from_str(&response.text()).unwrap_or(Value::Null),
    )
}

/// Review `name` as `user`, naming the pending version as read by bob.
async fn review(server: &TestServer, user: &str, name: &str, what: &str) -> (u16, Value) {
    let details = server
        .get(&format!("/api/v1/authenticated/admin/blueprints/{name}"))
        .authorization_bearer("bob-token")
        .await;
    let version = serde_json::from_str::<Value>(&details.text()).unwrap_or(Value::Null)["pending"]
        ["digest"]
        .clone();
    let response = server
        .post(&format!(
            "/api/v1/authenticated/admin/blueprints/{name}/{what}"
        ))
        .authorization_bearer(format!("{user}-token"))
        .json(&json!({ "comment": "ok", "version": version }))
        .await;
    let status = response.status_code().as_u16();
    (
        status,
        serde_json::from_str(&response.text()).unwrap_or(Value::Null),
    )
}

/// Status of creating an app from `blueprint` without a compose file.
async fn create_from(server: &TestServer, blueprint: &str) -> u16 {
    let response = server
        .post("/api/v1/authenticated/apps/create")
        .authorization_bearer("ann-token")
        .json(&json!({
            "app_name": "from-upload",
            "settings": {
                "public_services": [], "domain": "", "time_to_live": "Forever",
                "basic_auth": null, "disallow_robots": true, "environment": {},
                "registry": null, "app_blueprint": blueprint,
            },
            "files": { "files": [] },
            "custom_domains": [],
        }))
        .await;
    response.status_code().as_u16()
}

async fn offered(server: &TestServer, user: &str) -> Vec<String> {
    let response = server
        .get("/api/v1/authenticated/blueprints")
        .authorization_bearer(format!("{user}-token"))
        .await;
    assert_eq!(response.status_code(), 200, "{}", response.text());
    let body: Value = response.json();
    body["blueprints"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect()
}

#[tokio::test]
async fn upload_needs_blueprint_manage_and_passes_the_deny_list() {
    let env = env_with(None).await;
    let server = server(&env);

    let (status, _) = upload(&server, "carl", "hugo-site", COMPOSE).await;
    assert_eq!(status, 403);

    let privileged = "services:\n  web:\n    image: nginx\n    privileged: true\n";
    let (status, body) = upload(&server, "ann", "hugo-site", privileged).await;
    assert_eq!(status, 400);
    let message = body["message"].as_str().unwrap();
    assert!(
        message.contains("web") && message.contains("privileged"),
        "{message}"
    );

    let socket = "services:\n  web:\n    image: nginx\n    volumes:\n      - /var/run/docker.sock:/var/run/docker.sock\n";
    assert_eq!(upload(&server, "ann", "hugo-site", socket).await.0, 400);

    let (status, _) = upload(&server, "ann", "test-blueprint", COMPOSE).await;
    assert_eq!(status, 400, "built-in names are reserved");

    let list = server
        .get("/api/v1/authenticated/admin/blueprints")
        .authorization_bearer("ann-token")
        .await;
    assert_eq!(list.json::<Value>()["blueprints"], json!([]));
}

#[tokio::test]
async fn pending_upload_is_unusable_until_another_user_approves_it() {
    let env = env_with(None).await;
    let server = server(&env);

    let (status, body) = upload(&server, "ann", "hugo-site", COMPOSE).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["status"], "pending");
    assert!(!offered(&server, "ann")
        .await
        .contains(&"hugo-site".to_string()));
    assert_eq!(create_from(&server, "hugo-site").await, 400);

    // The uploader of a version cannot review it, even holding both rights.
    assert_eq!(upload(&server, "dana", "self-bp", COMPOSE).await.0, 200);
    assert_eq!(review(&server, "dana", "self-bp", "approve").await.0, 403);
    // Reviewing needs blueprint_approve.
    assert_eq!(review(&server, "ann", "hugo-site", "approve").await.0, 403);

    // Approving a version other than the pending one is refused.
    let stale = server
        .post("/api/v1/authenticated/admin/blueprints/hugo-site/approve")
        .authorization_bearer("bob-token")
        .json(&json!({ "version": "not-the-pending-one" }))
        .await;
    assert_eq!(stale.status_code().as_u16(), 409);
    let (status, body) = review(&server, "bob", "hugo-site", "approve").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["status"], "approved");
    assert_eq!(body["approved"]["reviewed_by"], "identifier:bob");
    assert!(offered(&server, "ann")
        .await
        .contains(&"hugo-site".to_string()));

    // Reviewers can read the files of a version.
    let details = server
        .get("/api/v1/authenticated/admin/blueprints/hugo-site")
        .authorization_bearer("bob-token")
        .await;
    assert_eq!(details.status_code(), 200);
    let names: Vec<String> = details.json::<Value>()["approved_files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap().to_string())
        .collect();
    assert!(
        names.contains(&"docker-compose.yml".to_string()),
        "{names:?}"
    );

    // Approved uploads survive a restart.
    let restarted = env_with(Some(env.upload_dir.clone())).await;
    assert!(offered(&self::server(&restarted), "ann")
        .await
        .contains(&"hugo-site".to_string()));
}

#[tokio::test]
async fn revoke_stops_new_apps_and_delete_waits_until_unused() {
    let env = env_with(None).await;
    let server = server(&env);
    assert_eq!(upload(&server, "ann", "hugo-site", COMPOSE).await.0, 200);
    assert_eq!(review(&server, "bob", "hugo-site", "approve").await.0, 200);

    env.state
        .apps
        .add_app(AppData {
            name: "docs".to_string(),
            settings: Some(AppSettings {
                app_blueprint: Some("hugo-site".to_string()),
                ..Default::default()
            }),
            ..Default::default()
        })
        .await
        .unwrap();

    let delete = || {
        server
            .delete("/api/v1/authenticated/admin/blueprints/hugo-site")
            .authorization_bearer("ann-token")
    };
    let response = delete().await;
    assert_eq!(response.status_code(), 409);
    assert!(response.text().contains("docs"), "{}", response.text());

    let (status, body) = review(&server, "bob", "hugo-site", "revoke").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["status"], "revoked");
    assert!(!offered(&server, "ann")
        .await
        .contains(&"hugo-site".to_string()));
    assert_eq!(create_from(&server, "hugo-site").await, 400);
    // Existing apps still resolve the blueprint for their hooks and actions.
    let blueprints = env.state.blueprints.snapshot();
    assert!(blueprints["hugo-site"].revoked);

    env.state.apps.remove_app("docs").await.unwrap();
    assert_eq!(delete().await.status_code(), 200);
    assert!(!env.state.blueprints.snapshot().contains_key("hugo-site"));
}
