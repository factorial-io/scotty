//! The authorization middleware must refuse with a JSON body that explains
//! why, so clients can surface the reason instead of failing silently.

use axum_test::TestServer;
use scotty::api::router::ApiRoutes;
use scotty::api::test_utils::create_test_app_state_with_config;

/// `client-a` is a developer (no `destroy`) in scope client-a only.
const CLIENT_A_TOKEN: &str = "Bearer client-a-secure-token-456";

async fn denied_message(server: &TestServer, path: &str) -> String {
    let response = server
        .get(path)
        .add_header(
            axum::http::header::AUTHORIZATION,
            axum::http::HeaderValue::from_str(CLIENT_A_TOKEN).unwrap(),
        )
        .await;

    assert_eq!(response.status_code(), 403, "{path}");
    let body: serde_json::Value = response.json();
    assert_eq!(body["error"], true);
    body["message"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn denied_action_returns_403_with_json_message() {
    let app_state = create_test_app_state_with_config("tests/test_bearer_auth", None).await;
    app_state
        .auth_service
        .set_app_scopes("app-in-a", vec!["client-a".to_string()])
        .await
        .unwrap();
    app_state
        .auth_service
        .set_app_scopes("app-in-b", vec!["client-b".to_string()])
        .await
        .unwrap();
    let server = TestServer::new(ApiRoutes::create(app_state));

    // In the user's scope, without the permission: the reason names it.
    let message = denied_message(&server, "/api/v1/authenticated/apps/destroy/app-in-a").await;
    assert!(
        message.contains("lacks destroy permission"),
        "unexpected message: {message}"
    );

    // Unknown, and known but in a scope the user does not hold: the same
    // wording, so the reason does not reveal whether the app exists.
    for app in ["some-other-app", "app-in-b"] {
        let message =
            denied_message(&server, &format!("/api/v1/authenticated/apps/run/{app}")).await;
        assert!(
            message.contains(&format!(
                "app `{app}` not found or not in any of your scopes"
            )),
            "unexpected message: {message}"
        );
        assert!(!message.contains("lacks"), "unexpected message: {message}");
    }
}

#[tokio::test]
async fn custom_action_on_unknown_app_says_not_found_or_not_in_scope() {
    let app_state = create_test_app_state_with_config("tests/test_bearer_auth", None).await;
    let server = TestServer::new(ApiRoutes::create(app_state));

    let response = server
        .post("/api/v1/authenticated/apps/cms-showcase/actions")
        .add_header(
            axum::http::header::AUTHORIZATION,
            axum::http::HeaderValue::from_str(CLIENT_A_TOKEN).unwrap(),
        )
        .json(&serde_json::json!({ "action_name": "deploy" }))
        .await;

    assert_eq!(response.status_code(), 403);
    let body: serde_json::Value = response.json();
    let message = body["message"].as_str().unwrap();
    assert!(
        message.contains("app `cms-showcase` not found or not in any of your scopes"),
        "unexpected message: {message}"
    );
}

#[tokio::test]
async fn custom_action_in_scope_without_action_permissions_names_both() {
    let app_state = create_test_app_state_with_config("tests/test_bearer_auth", None).await;
    // `client-a` holds scope client-a, but its developer role has neither
    // action_read nor action_write.
    app_state
        .auth_service
        .set_app_scopes("app-in-a", vec!["client-a".to_string()])
        .await
        .unwrap();
    let server = TestServer::new(ApiRoutes::create(app_state));

    let response = server
        .post("/api/v1/authenticated/apps/app-in-a/actions")
        .add_header(
            axum::http::header::AUTHORIZATION,
            axum::http::HeaderValue::from_str(CLIENT_A_TOKEN).unwrap(),
        )
        .json(&serde_json::json!({ "action_name": "deploy" }))
        .await;

    assert_eq!(response.status_code(), 403);
    let body: serde_json::Value = response.json();
    assert_eq!(body["error"], true);
    let message = body["message"].as_str().unwrap();
    assert!(
        message.contains("user lacks action_read or action_write permission"),
        "unexpected message: {message}"
    );
    assert!(
        !message.contains("not found"),
        "unexpected message: {message}"
    );
}
