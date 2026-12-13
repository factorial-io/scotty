use anyhow::Context;
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION, USER_AGENT};
use serde_json::Value;
use tracing::info;

use crate::auth::cache::CachedTokenManager;
use crate::auth::config::get_server_info;
use crate::auth::device_flow::refresh_session;
use crate::auth::StoredToken;
use crate::context::ServerSettings;
use crate::utils::ui::Ui;
use owo_colors::OwoColorize;
use scotty_core::http::{HttpClient, HttpError, RetryError};
use scotty_core::settings::api_server::AuthMode;
use scotty_core::tasks::running_app_context::RunningAppContext;
use scotty_core::tasks::task_details::State;
use scotty_core::version::VersionManager;
use scotty_types::AppOperation;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};

/// The server refused a request because an operation is running on the app.
/// `Display` is the server's message.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct BusyError {
    pub message: String,
    pub operation: AppOperation,
}

const BUSY_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Run `request`; if the app is busy, wait until its operation has ended and
/// send it again, waiting again when another client takes the app first.
/// With `--no-wait` the busy error is returned at once.
pub async fn with_busy_wait<T, F, Fut>(
    server: &ServerSettings,
    ui: &Ui,
    app: &str,
    request: F,
) -> anyhow::Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<T>>,
{
    busy_wait(server, ui, app, BUSY_POLL_INTERVAL, request).await
}

async fn busy_wait<T, F, Fut>(
    server: &ServerSettings,
    ui: &Ui,
    app: &str,
    interval: Duration,
    mut request: F,
) -> anyhow::Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<T>>,
{
    let mut announced = None;
    loop {
        let err = match request().await {
            Err(e) => e,
            ok => return ok,
        };
        let Some(busy) = err.downcast_ref::<BusyError>().filter(|_| !server.no_wait) else {
            return Err(err);
        };
        let task = busy
            .operation
            .task_id
            .map(|id| format!(" (task {id})"))
            .unwrap_or_default();
        let waiting_for = format!("{}{task}", busy.operation.operation);
        if announced.as_ref() != Some(&waiting_for) {
            ui.eprintln(format!("Waiting for {waiting_for} on {app}..."));
            announced = Some(waiting_for);
        }
        // Every poll is preceded by a pause, so no path resends without one.
        // A failed poll (the app is not visible yet, or not to this caller)
        // ends the wait; the resent request then reports the real state.
        loop {
            tokio::time::sleep(interval).await;
            match get(server, &format!("apps/info/{app}")).await {
                Ok(info) if info.get("operation").is_some_and(|o| !o.is_null()) => {}
                _ => break,
            }
        }
    }
}

// Global cached token manager
static CACHED_TOKEN_MANAGER: OnceLock<CachedTokenManager> = OnceLock::new();

fn get_cached_token_manager() -> &'static CachedTokenManager {
    CACHED_TOKEN_MANAGER.get_or_init(|| {
        CachedTokenManager::new().expect("Failed to initialize cached token manager")
    })
}

fn create_authenticated_client(token: &str) -> anyhow::Result<HttpClient> {
    let mut headers = HeaderMap::new();
    headers.insert(
        AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {}", token))
            .context("Failed to create authorization header")?,
    );

    // Add user agent with version
    let version = VersionManager::current_version()
        .map(|v| v.to_string())
        .unwrap_or_else(|_| "unknown".to_string());
    headers.insert(
        USER_AGENT,
        HeaderValue::from_str(&format!("scottyctl/{}", version))
            .context("Failed to create user agent header")?,
    );

    HttpClient::builder()
        .with_timeout(Duration::from_secs(10))
        .with_default_headers(headers)
        .build()
        .map_err(|e| anyhow::anyhow!("Failed to create HTTP client: {}", e))
}

/// Helper function to normalize URLs by handling trailing slashes
fn normalize_url(base_url: &str, path: &str) -> String {
    let mut normalized_base = base_url.trim_end_matches('/').to_string();
    let normalized_path = path.trim_start_matches('/');

    normalized_base.push('/');
    normalized_base.push_str(normalized_path);
    normalized_base
}

pub async fn get_auth_token(server: &ServerSettings) -> Result<String, anyhow::Error> {
    // 1. First check for explicit access token (highest priority)
    // This allows users to override cached OAuth tokens with --access-token or SCOTTY_ACCESS_TOKEN
    if let Some(token) = &server.access_token {
        return Ok(token.clone());
    }

    // 2. Check server auth mode to determine if OAuth tokens should be used
    let server_supports_oauth = match get_server_info(server).await {
        Ok(server_info) => server_info.auth_mode == AuthMode::OAuth,
        Err(_) => false, // If we can't check, assume OAuth is not supported
    };

    // 3. Try stored OAuth token only if server supports OAuth. One whose
    // stored expiry has passed is refreshed before it is used, so callers
    // without a 401 retry (WebSocket commands, app:cp) get a valid token;
    // REST calls still refresh on the 401 they get (`send_with_refresh`).
    if server_supports_oauth {
        if let Ok(Some(stored_token)) = get_cached_token_manager().load_for_server(&server.server) {
            if is_expired(&stored_token, SystemTime::now()) {
                if let Some(token) = refresh_stored_session(server).await {
                    return Ok(token);
                }
            }
            return Ok(stored_token.access_token);
        }
    }

    Err(anyhow::anyhow!(
        "No authentication available. Run 'scottyctl auth:login' or set SCOTTY_ACCESS_TOKEN"
    ))
}

/// Margin before the stored expiry at which a token counts as expired, so
/// it does not run out between this check and the server's.
const EXPIRY_SKEW: Duration = Duration::from_secs(30);

/// Whether `token` has a known expiry that has passed (or is about to) at `now`.
fn is_expired(token: &StoredToken, now: SystemTime) -> bool {
    token
        .expires_at
        .is_some_and(|expires_at| expires_at <= now + EXPIRY_SKEW)
}

/// Send `call` with `token`. On a 401, ask `refresh` once for a new token
/// and send again; without one, the 401 stands.
async fn send_with_refresh<T, C, CF, R, RF>(
    token: String,
    call: C,
    refresh: R,
) -> Result<T, RetryError>
where
    C: Fn(String) -> CF,
    CF: std::future::Future<Output = Result<T, RetryError>>,
    R: FnOnce() -> RF,
    RF: std::future::Future<Output = Option<String>>,
{
    match call(token).await {
        Err(e) if e.status_code() == Some(401) => match refresh().await {
            Some(token) => call(token).await,
            None => Err(e),
        },
        result => result,
    }
}

/// Refresh the stored OAuth session of `server` and persist the new pair;
/// the new access token, or `None` (explicit tokens are never refreshed).
async fn refresh_stored_session(server: &ServerSettings) -> Option<String> {
    if server.access_token.is_some() {
        return None;
    }
    let manager = get_cached_token_manager();
    let stored = manager.load_for_server(&server.server).ok()??;
    match refresh_session(&server.server, &stored).await {
        Ok(token) => {
            let access_token = token.access_token.clone();
            if let Err(e) = manager.save(token) {
                tracing::warn!("Failed to save the refreshed session: {}", e);
            }
            Some(access_token)
        }
        Err(e) => {
            tracing::debug!("Session refresh failed: {}", e);
            None
        }
    }
}

async fn send_request(
    token: &str,
    url: &str,
    method: &str,
    body: Option<&Value>,
) -> Result<Value, RetryError> {
    // HttpClient already has retry logic built-in, no need to wrap it
    let client = create_authenticated_client(token)
        .map_err(|e| RetryError::NonRetriable(HttpError::ParseError(e.to_string())))?;

    match method.to_lowercase().as_str() {
        "post" => {
            let empty = serde_json::json!({});
            client
                .post_json::<Value, Value>(url, body.unwrap_or(&empty))
                .await
        }
        m @ ("delete" | "patch") => {
            // DELETE and PATCH need manual handling: HttpClient has no json helpers for them
            let verb = if m == "patch" {
                reqwest::Method::PATCH
            } else {
                reqwest::Method::DELETE
            };
            let response = match body {
                Some(body) => client.request_with_body(verb, url, body).await?,
                None => client.request(verb, url).await?,
            };
            if !response.status().is_success() {
                return Err(RetryError::NonRetriable(
                    HttpClient::error_from_response(response).await,
                ));
            }
            response
                .json::<Value>()
                .await
                .map_err(|e| RetryError::NonRetriable(HttpError::ParseError(e.to_string())))
        }
        _ => client.get_json::<Value>(url).await,
    }
}

pub async fn get_or_post(
    server: &ServerSettings,
    action: &str,
    method: &str,
    body: Option<Value>,
) -> anyhow::Result<Value> {
    let token = get_auth_token(server).await?;
    let url = normalize_url(&server.server, &format!("api/v1/authenticated/{}", action));
    info!("Calling scotty API at {}", &url);

    let result = send_with_refresh(
        token,
        |token| {
            let (url, body) = (&url, body.as_ref());
            async move { send_request(&token, url, method, body).await }
        },
        || refresh_stored_session(server),
    )
    .await;

    match result {
        Ok(value) => Ok(value),
        Err(RetryError::NonRetriable(err)) if err.status_code() == Some(401) => {
            Err(anyhow::anyhow!(
                "Not authenticated or session expired. Run 'scottyctl --server {} auth:login' or set SCOTTY_ACCESS_TOKEN",
                server.server
            ))
        }
        Err(RetryError::NonRetriable(HttpError::Busy { message, operation })) => {
            Err(BusyError { message, operation }.into())
        }
        Err(RetryError::NonRetriable(err)) => {
            // HttpError now preserves the status code
            if err.is_client_error() {
                Err(anyhow::anyhow!(
                    "Client error calling scotty API at {}: {}",
                    url,
                    err
                ))
            } else {
                Err(anyhow::anyhow!(
                    "Failed to call scotty API at {}: {}",
                    url,
                    err
                ))
            }
        }
        Err(RetryError::ExhaustedRetries { error, attempts }) => Err(anyhow::anyhow!(
            "Failed to call scotty API at {} after {} retries: {}",
            url,
            attempts,
            error
        )),
    }
}

/// Revoke the stored OAuth session of `server` on the server
/// (`POST /api/v1/authenticated/logout`), refreshing once on a 401.
/// `Ok(false)` when there is no stored session; an explicit access token is
/// never revoked.
pub async fn revoke_stored_session(server: &ServerSettings) -> anyhow::Result<bool> {
    if server.access_token.is_some() {
        return Ok(false);
    }
    let Some(stored) = get_cached_token_manager().load_for_server(&server.server)? else {
        return Ok(false);
    };
    let url = normalize_url(&server.server, "api/v1/authenticated/logout");
    send_with_refresh(
        stored.access_token,
        |token| post_logout(&url, token),
        || refresh_stored_session(server),
    )
    .await
    .map_err(|e| anyhow::anyhow!("Failed to revoke the session at {}: {}", server.server, e))?;
    Ok(true)
}

/// `POST url` with `token`; any 2xx (the server answers 204) is success.
async fn post_logout(url: &str, token: String) -> Result<(), RetryError> {
    let response = reqwest::Client::new()
        .post(url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| RetryError::NonRetriable(HttpError::Network(e)))?;
    let status = response.status();
    if status.is_success() {
        Ok(())
    } else {
        Err(RetryError::NonRetriable(HttpError::http(
            status.as_u16(),
            status.canonical_reason().unwrap_or("error"),
        )))
    }
}

pub async fn get(server: &ServerSettings, method: &str) -> anyhow::Result<Value> {
    get_or_post(server, method, "GET", None).await
}

pub async fn post(server: &ServerSettings, method: &str, body: Value) -> anyhow::Result<Value> {
    get_or_post(server, method, "post", Some(body)).await
}

pub async fn delete(
    server: &ServerSettings,
    method: &str,
    body: Option<Value>,
) -> anyhow::Result<Value> {
    get_or_post(server, method, "delete", body).await
}

pub async fn patch(server: &ServerSettings, method: &str, body: Value) -> anyhow::Result<Value> {
    get_or_post(server, method, "patch", Some(body)).await
}

/// Get with access to HttpError for better error handling
/// This bypasses the anyhow error conversion in get_or_post to preserve HTTP status codes
pub async fn get_with_error(server: &ServerSettings, method: &str) -> Result<Value, HttpError> {
    let token = get_auth_token(server)
        .await
        .map_err(|e| HttpError::ParseError(format!("Failed to get auth token: {}", e)))?;

    let url = normalize_url(&server.server, &format!("api/v1/authenticated/{}", method));
    info!("Calling scotty API at {}", &url);

    let result = send_with_refresh(
        token,
        |token| {
            let url = &url;
            async move { send_request(&token, url, "get", None).await }
        },
        || refresh_stored_session(server),
    )
    .await;

    match result {
        Ok(value) => Ok(value),
        Err(RetryError::NonRetriable(http_err)) => Err(http_err),
        Err(RetryError::ExhaustedRetries { error, .. }) => Err(error),
    }
}

pub async fn wait_for_task(
    server: &ServerSettings,
    context: &RunningAppContext,
    ui: &Arc<Ui>,
    ws_connection: Result<crate::websocket::AuthenticatedWebSocket, anyhow::Error>,
) -> anyhow::Result<()> {
    use crate::utils::status_line::Status;
    use futures_util::{SinkExt, StreamExt};
    use scotty_core::tasks::task_details::TaskDetails;
    use scotty_core::websocket::message::WebSocketMessage;
    use scotty_types::TaskOutputData;
    use tokio_tungstenite::tungstenite::Message;

    // If WebSocket connected successfully, use it for real-time streaming
    if let Ok(mut ws) = ws_connection {
        tracing::debug!("Using WebSocket for real-time task output streaming");
        let start_message = WebSocketMessage::StartTaskOutputStream {
            task_id: context.task.id,
            from_beginning: true, // Get all output from the beginning
        };

        // Send the request but don't fail if it doesn't work
        let _ = ws.send(start_message).await;

        // Split WebSocket into sender and receiver
        let (mut ws_sender, mut ws_receiver) = ws.split();

        // Shared flag to signal when WebSocket stream has ended
        let stream_ended = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stream_ended_clone = stream_ended.clone();

        // Spawn a task to handle WebSocket messages
        let ui_clone = ui.clone();
        let ws_handle = tokio::spawn(async move {
            while let Some(message) = ws_receiver.next().await {
                match message {
                    Ok(Message::Text(text)) => {
                        if let Ok(ws_message) = serde_json::from_str::<WebSocketMessage>(&text) {
                            match ws_message {
                                WebSocketMessage::TaskOutputData(TaskOutputData {
                                    lines, ..
                                }) => {
                                    for line in lines {
                                        display_task_output_line(&line, &ui_clone);
                                    }
                                }
                                WebSocketMessage::TaskInfoUpdated(task) => {
                                    show_progress(&ui_clone, &task);
                                }
                                WebSocketMessage::TaskOutputStreamEnded { .. } => {
                                    stream_ended_clone
                                        .store(true, std::sync::atomic::Ordering::SeqCst);
                                    break; // Stop listening when stream ends
                                }
                                _ => {} // Ignore other message types
                            }
                        }
                    }
                    Ok(Message::Close(_)) | Err(_) => break,
                    _ => {}
                }
            }
            // ws_receiver is dropped here which is fine
        });

        // Poll for task completion status
        let mut done = false;
        while !done {
            let result = get(server, &format!("task/{}", context.task.id)).await?;
            let task: TaskDetails =
                serde_json::from_value(result).context("Failed to parse task")?;

            // Check if task is done
            done = task.state != State::Running;
            show_progress(ui, &task);

            if done {
                // Wait a bit for any remaining WebSocket messages to be processed
                // The server should send TaskOutputStreamEnded when the task finishes
                let mut wait_attempts = 0;
                while !stream_ended.load(std::sync::atomic::Ordering::SeqCst) && wait_attempts < 20
                {
                    tokio::time::sleep(tokio::time::Duration::from_millis(50)).await;
                    wait_attempts += 1;
                }

                // Now abort the WebSocket handler
                ws_handle.abort();

                match task.state {
                    State::Finished => {
                        if task.last_exit_code.is_none() || task.last_exit_code == Some(0) {
                            ui.set_status("Task completed successfully", Status::Succeeded);
                        } else {
                            ui.set_status("Task failed", Status::Failed);
                            if let Some(exit_code) = task.last_exit_code {
                                ui.eprintln(format!("Exit code: {}", exit_code).red().to_string());
                            }
                        }
                    }
                    State::Failed => {
                        ui.set_status("Task failed", Status::Failed);
                        // A task can fail without a failing subprocess; do not
                        // show a misleading "Exit code: 0".
                        if let Some(exit_code) = task.last_exit_code.filter(|c| *c != 0) {
                            ui.eprintln(format!("Exit code: {}", exit_code).red().to_string());
                        }
                    }
                    State::Running => {} // Should not happen since we check above
                }

                // Return error if task failed
                // The server may fail a task without a failing subprocess (e.g. a
                // panic or a failed app-data refresh), so the state is authoritative.
                if task.state == State::Failed || task.last_exit_code.is_some_and(|c| c != 0) {
                    return Err(match task.last_exit_code {
                        Some(c) if c != 0 => anyhow::anyhow!("Task failed with exit code {}", c),
                        _ => anyhow::anyhow!("Task failed"),
                    });
                }
            } else {
                // Poll every 500ms
                tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;
            }
        }

        // Clean up WebSocket connection
        let _ = ws_sender.close().await;
    } else {
        // Fallback to simple polling without WebSocket output
        if let Err(ref e) = ws_connection {
            tracing::warn!(
                "WebSocket connection failed, falling back to polling mode (real-time output unavailable): {}",
                e
            );
        }

        let mut done = false;
        while !done {
            let result = get(server, &format!("task/{}", context.task.id)).await?;
            let task: TaskDetails =
                serde_json::from_value(result).context("Failed to parse task")?;

            done = task.state != State::Running;
            show_progress(ui, &task);

            if done {
                match task.state {
                    State::Finished => {
                        if task.last_exit_code.is_none() || task.last_exit_code == Some(0) {
                            ui.set_status("Task completed successfully", Status::Succeeded);
                        } else {
                            ui.set_status("Task failed", Status::Failed);
                            if let Some(exit_code) = task.last_exit_code {
                                ui.eprintln(format!("Exit code: {}", exit_code).red().to_string());
                            }
                        }
                    }
                    State::Failed => {
                        ui.set_status("Task failed", Status::Failed);
                        // A task can fail without a failing subprocess; do not
                        // show a misleading "Exit code: 0".
                        if let Some(exit_code) = task.last_exit_code.filter(|c| *c != 0) {
                            ui.eprintln(format!("Exit code: {}", exit_code).red().to_string());
                        }
                    }
                    State::Running => {} // Should not happen
                }

                // The server may fail a task without a failing subprocess (e.g. a
                // panic or a failed app-data refresh), so the state is authoritative.
                if task.state == State::Failed || task.last_exit_code.is_some_and(|c| c != 0) {
                    return Err(match task.last_exit_code {
                        Some(c) if c != 0 => anyhow::anyhow!("Task failed with exit code {}", c),
                        _ => anyhow::anyhow!("Task failed"),
                    });
                }
            } else {
                tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;
            }
        }
    }

    Ok(())
}

fn display_task_output_line(line: &scotty_types::OutputLine, ui: &Arc<Ui>) {
    use scotty_types::OutputStreamType;

    // Trim trailing newline since ui.println adds one
    let content = line.content.trim_end_matches('\n');

    let formatted_line = if ui.is_terminal() {
        match line.stream {
            OutputStreamType::Stdout => format!("    {}", content),
            OutputStreamType::Stderr => format!("    {}", content.dimmed()),
            OutputStreamType::Status => format!(" →  {}", content.blue()),
            OutputStreamType::StatusError => format!(" ✗  {}", content.red().bold()),
            OutputStreamType::Progress => format!(" ⋯  {}", content.yellow()),
            OutputStreamType::Info => format!(" •  {}", content.cyan()),
        }
    } else {
        // Non-terminal output: use text prefixes without colors
        match line.stream {
            OutputStreamType::Stdout => format!("    {}", content),
            OutputStreamType::Stderr => format!("    {}", content),
            OutputStreamType::Status => format!(" >  {}", content),
            OutputStreamType::StatusError => format!(" !  {}", content),
            OutputStreamType::Progress => format!(" ~  {}", content),
            OutputStreamType::Info => format!(" -  {}", content),
        }
    };

    ui.println(formatted_line);
}

/// Status-line text for a progress update; `None` keeps the current text.
fn progress_line(progress: &scotty_types::TaskProgress) -> Option<String> {
    if progress.status.is_empty() {
        return None;
    }
    let percent = (progress.fraction.clamp(0.0, 1.0) * 100.0).round() as u32;
    Some(format!("{percent}% {}", progress.status))
}

/// Updates the animated status line of a running task (no output when not on a terminal).
fn show_progress(ui: &Ui, task: &scotty_types::TaskDetails) {
    if task.state != State::Running {
        return;
    }
    if let Some(line) = progress_line(&task.progress) {
        ui.new_status_line(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_line_formats_percent_and_keeps_text_when_status_empty() {
        let mut p = scotty_types::TaskProgress {
            fraction: 0.426,
            status: "Pulling images".into(),
            ..Default::default()
        };
        assert_eq!(progress_line(&p).as_deref(), Some("43% Pulling images"));
        p.status.clear();
        assert_eq!(progress_line(&p), None);
    }

    fn token_expiring_at(expires_at: Option<SystemTime>) -> StoredToken {
        StoredToken {
            access_token: "a".into(),
            refresh_token: Some("r".into()),
            expires_at,
            user_email: "alice@example.com".into(),
            user_name: "alice".into(),
            server_url: "http://localhost".into(),
        }
    }

    #[test]
    fn stored_token_counts_as_expired_from_its_expiry_minus_skew() {
        let now = SystemTime::now();
        assert!(!is_expired(&token_expiring_at(None), now));
        assert!(!is_expired(
            &token_expiring_at(Some(now + Duration::from_secs(3600))),
            now
        ));
        assert!(is_expired(
            &token_expiring_at(Some(now + Duration::from_secs(10))),
            now
        ));
        assert!(is_expired(
            &token_expiring_at(Some(now - Duration::from_secs(1))),
            now
        ));
    }

    use std::sync::atomic::{AtomicUsize, Ordering};

    fn unauthorized() -> RetryError {
        RetryError::NonRetriable(HttpError::http(401, "Unauthorized"))
    }

    /// A server that accepts only `good`.
    async fn call(calls: &AtomicUsize, token: String) -> Result<String, RetryError> {
        calls.fetch_add(1, Ordering::SeqCst);
        if token == "good" {
            Ok(token)
        } else {
            Err(unauthorized())
        }
    }

    #[tokio::test]
    async fn a_401_refreshes_once_and_retries_once() {
        let calls = AtomicUsize::new(0);
        let refreshes = AtomicUsize::new(0);
        let result = send_with_refresh(
            "expired".to_string(),
            |t| call(&calls, t),
            || async {
                refreshes.fetch_add(1, Ordering::SeqCst);
                Some("good".to_string())
            },
        )
        .await;
        assert_eq!(result.unwrap(), "good");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(refreshes.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_failed_refresh_keeps_the_401_and_does_not_retry() {
        let calls = AtomicUsize::new(0);
        let result = send_with_refresh(
            "expired".to_string(),
            |t| call(&calls, t),
            || async { None },
        )
        .await;
        assert_eq!(result.unwrap_err().status_code(), Some(401));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_still_rejected_retry_is_not_retried_again() {
        let calls = AtomicUsize::new(0);
        let result = send_with_refresh(
            "expired".to_string(),
            |t| call(&calls, t),
            || async { Some("also-bad".to_string()) },
        )
        .await;
        assert_eq!(result.unwrap_err().status_code(), Some(401));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn success_or_other_errors_skip_the_refresh() {
        let calls = AtomicUsize::new(0);
        let result = send_with_refresh(
            "good".to_string(),
            |t| call(&calls, t),
            || async { panic!("no refresh without a 401") },
        )
        .await;
        assert!(result.is_ok());
    }

    #[test]
    fn test_url_normalization_with_trailing_slash() {
        // Test case for issue #470: Trailing slash in Scotty URL
        assert_eq!(
            normalize_url("https://scottyurl/", "api/v1/apps/list"),
            "https://scottyurl/api/v1/apps/list"
        );

        assert_eq!(
            normalize_url("https://scottyurl", "api/v1/apps/list"),
            "https://scottyurl/api/v1/apps/list"
        );

        assert_eq!(
            normalize_url("https://scottyurl/", "/api/v1/apps/list"),
            "https://scottyurl/api/v1/apps/list"
        );

        assert_eq!(
            normalize_url("https://scottyurl", "/api/v1/apps/list"),
            "https://scottyurl/api/v1/apps/list"
        );

        // Edge case: multiple trailing slashes
        assert_eq!(
            normalize_url("https://scottyurl///", "api/v1/apps/list"),
            "https://scottyurl/api/v1/apps/list"
        );

        assert_eq!(
            normalize_url("https://scottyurl", "///api/v1/apps/list"),
            "https://scottyurl/api/v1/apps/list"
        );

        // Edge case: URL with extra slash causing double slash issue (like in the bug report)
        assert_eq!(
            normalize_url("https://scottyurl/", "/api/v1/apps/list"),
            "https://scottyurl/api/v1/apps/list"
        );

        // This would have produced "https://scottyurl//api/v1/apps/list" before the fix
        assert_ne!(
            normalize_url("https://scottyurl/", "/api/v1/apps/list"),
            "https://scottyurl//api/v1/apps/list"
        );
    }

    #[tokio::test]
    async fn logout_posts_the_token_and_accepts_204() {
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/authenticated/logout"))
            .and(header("authorization", "Bearer good"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        let url = format!("{}/api/v1/authenticated/logout", server.uri());
        assert!(post_logout(&url, "good".into()).await.is_ok());
        let err = post_logout(&url, "stale".into()).await.unwrap_err();
        assert_eq!(err.status_code(), Some(404), "unmatched token is refused");
    }

    #[tokio::test]
    async fn logout_refreshes_once_on_401() {
        let calls = AtomicUsize::new(0);
        let result = send_with_refresh(
            "expired".to_string(),
            |token| call(&calls, token),
            || async { Some("good".to_string()) },
        )
        .await;
        assert!(result.is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    // --- busy wait ---

    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    fn busy_body() -> Value {
        serde_json::json!({
            "error": true,
            "message": "App shop is busy: rebuild running",
            "operation": {
                "operation": "rebuild",
                "task_id": "6f1c0000-0000-0000-0000-000000000000",
                "started_at": "2026-11-12T10:03:11Z"
            }
        })
    }

    fn settings(server: &MockServer, no_wait: bool) -> ServerSettings {
        ServerSettings {
            server: server.uri(),
            access_token: Some("t".into()),
            no_wait,
        }
    }

    /// `apps/run/shop` answers 409 for the first `busy` calls, then 200.
    async fn busy_server(busy: usize, info_busy: usize) -> MockServer {
        let server = MockServer::start().await;
        let run_calls = Arc::new(AtomicUsize::new(0));
        Mock::given(method("GET"))
            .and(path("/api/v1/authenticated/apps/run/shop"))
            .respond_with(move |_: &Request| {
                if run_calls.fetch_add(1, Ordering::SeqCst) < busy {
                    ResponseTemplate::new(409).set_body_json(busy_body())
                } else {
                    ResponseTemplate::new(200).set_body_json(serde_json::json!({"ok": true}))
                }
            })
            .mount(&server)
            .await;
        let info_calls = Arc::new(AtomicUsize::new(0));
        Mock::given(method("GET"))
            .and(path("/api/v1/authenticated/apps/info/shop"))
            .respond_with(move |_: &Request| {
                let op = if info_calls.fetch_add(1, Ordering::SeqCst) < info_busy {
                    busy_body()["operation"].clone()
                } else {
                    Value::Null
                };
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"operation": op}))
            })
            .mount(&server)
            .await;
        server
    }

    async fn run_shop(server: &ServerSettings) -> anyhow::Result<Value> {
        let ui = Ui::new();
        busy_wait(server, &ui, "shop", Duration::from_millis(5), || {
            get(server, "apps/run/shop")
        })
        .await
    }

    async fn count(server: &MockServer, p: &str) -> usize {
        server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|r| r.url.path().ends_with(p))
            .count()
    }

    #[tokio::test]
    async fn a_busy_app_is_waited_for_and_the_request_resent() {
        let server = busy_server(1, 2).await;
        let result = run_shop(&settings(&server, false)).await.unwrap();
        assert_eq!(result["ok"], true);
        assert_eq!(count(&server, "apps/run/shop").await, 2);
        assert_eq!(
            count(&server, "apps/info/shop").await,
            3,
            "polled until idle"
        );
    }

    #[tokio::test]
    async fn no_wait_fails_on_the_first_409_with_the_server_message() {
        let server = busy_server(1, 0).await;
        let err = run_shop(&settings(&server, true)).await.unwrap_err();
        assert!(err.to_string().contains("App shop is busy"), "{err}");
        assert_eq!(count(&server, "apps/run/shop").await, 1);
        assert_eq!(count(&server, "apps/info/shop").await, 0);
    }

    #[tokio::test]
    async fn a_second_409_after_the_app_became_free_keeps_waiting() {
        let server = busy_server(2, 0).await;
        let result = run_shop(&settings(&server, false)).await.unwrap();
        assert_eq!(result["ok"], true);
        assert_eq!(count(&server, "apps/run/shop").await, 3);
        assert_eq!(count(&server, "apps/info/shop").await, 2);
    }

    /// The app is not visible yet (a concurrent create has not registered
    /// it): failed polls pace the resends instead of a tight loop.
    #[tokio::test]
    async fn failed_info_polls_still_pause_between_resends() {
        let server = MockServer::start().await;
        let run_calls = Arc::new(AtomicUsize::new(0));
        Mock::given(method("GET"))
            .and(path("/api/v1/authenticated/apps/run/shop"))
            .respond_with(move |_: &Request| {
                if run_calls.fetch_add(1, Ordering::SeqCst) < 3 {
                    ResponseTemplate::new(409).set_body_json(busy_body())
                } else {
                    ResponseTemplate::new(200).set_body_json(serde_json::json!({"ok": true}))
                }
            })
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/authenticated/apps/info/shop"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let server_settings = settings(&server, false);
        let interval = Duration::from_millis(50);
        let started = std::time::Instant::now();
        let result: Value = busy_wait(&server_settings, &Ui::new(), "shop", interval, || {
            get(&server_settings, "apps/run/shop")
        })
        .await
        .unwrap();
        assert_eq!(result["ok"], true);
        assert!(
            started.elapsed() >= interval * 3,
            "resent without pausing: {:?}",
            started.elapsed()
        );
        let (runs, polls) = (
            count(&server, "apps/run/shop").await,
            count(&server, "apps/info/shop").await,
        );
        assert_eq!(runs, 4);
        assert!(runs <= polls + 1, "{runs} requests for {polls} polls");
    }

    #[tokio::test]
    async fn other_errors_are_not_waited_for() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        assert!(run_shop(&settings(&server, false)).await.is_err());
        assert_eq!(count(&server, "apps/run/shop").await, 1);
    }

    #[tokio::test]
    async fn a_409_on_delete_is_busy_not_success() {
        let server = MockServer::start().await;
        Mock::given(method("DELETE"))
            .respond_with(ResponseTemplate::new(409).set_body_json(busy_body()))
            .mount(&server)
            .await;
        let err = delete(&settings(&server, true), "apps/x", None)
            .await
            .unwrap_err();
        assert!(err.downcast_ref::<BusyError>().is_some(), "{err}");
    }
}
