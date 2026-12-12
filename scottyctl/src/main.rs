mod api;
mod auth;
mod cli;
mod commands;
mod context;
mod preflight;
mod utils;
mod websocket;

use clap::{CommandFactory, Parser};
use cli::print_completions;
use cli::{Cli, Commands};
use context::{AppContext, ServerSettings};
use preflight::PreflightChecker;
use std::io::IsTerminal;
use tracing::info;
use tracing_subscriber::{prelude::*, EnvFilter};
use utils::tracing_layer::UiLayer;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Install a deterministic rustls crypto provider before any TLS handshake,
    // otherwise rustls may panic when it cannot auto-select a provider.
    scotty_core::http::ensure_crypto_provider();

    // Print logo if running in a terminal (before CLI parsing so --help shows it)
    if std::io::stdout().is_terminal() {
        scotty_core::logo::print_logo();
    }

    let cli = Cli::parse();

    // Create server settings from CLI parameters
    let server_settings = ServerSettings {
        server: cli.server.clone(),
        access_token: cli.access_token.clone(),
        no_wait: cli.no_wait,
    };

    // Create the app context with UI and server settings
    let app_context = AppContext::new(server_settings);

    // Initialize tracing with our custom layer
    tracing_subscriber::registry()
        .with(UiLayer::new(app_context.ui().clone()))
        .with(EnvFilter::from_default_env())
        .init();

    info!("Running command {:?} ...", &cli.command);

    // Run preflight checks for commands that require server connection
    let needs_preflight = !matches!(
        &cli.command,
        Commands::Completion(_) | Commands::AuthLogin(_) | Commands::AuthLogout
    );

    if needs_preflight {
        let preflight =
            PreflightChecker::new(app_context.server().clone(), app_context.ui().clone());
        preflight
            .check_compatibility(cli.bypass_version_check)
            .await?;
    }

    // Execute the appropriate command with our app context
    let result = match &cli.command {
        Commands::List => commands::apps::list_apps(&app_context).await,
        Commands::Rebuild(cmd) => commands::apps::rebuild_app(&app_context, cmd).await,
        Commands::Start(cmd) | Commands::Run(cmd) => {
            commands::apps::run_app(&app_context, cmd).await
        }
        Commands::Stop(cmd) => commands::apps::stop_app(&app_context, cmd).await,
        Commands::Destroy(cmd) => commands::apps::destroy_app(&app_context, cmd).await,
        Commands::Purge(cmd) => commands::apps::purge_app(&app_context, cmd).await,
        Commands::Adopt(cmd) => commands::apps::adopt_app(&app_context, cmd).await,
        Commands::Info(cmd) => commands::apps::info_app(&app_context, cmd).await,
        Commands::Create(cmd) => commands::apps::create_app(&app_context, cmd).await,
        Commands::Action(cmd) => commands::apps::run_custom_action(&app_context, cmd).await,
        Commands::ActionList(cmd) => commands::apps::list_custom_actions(&app_context, cmd).await,
        Commands::ActionGet(cmd) => commands::apps::get_custom_action(&app_context, cmd).await,
        Commands::ActionCreate(cmd) => {
            commands::apps::create_custom_action(&app_context, cmd).await
        }
        Commands::ActionDelete(cmd) => {
            commands::apps::delete_custom_action(&app_context, cmd).await
        }
        Commands::Logs(cmd) => commands::apps::logs_app(&app_context, cmd).await,
        Commands::Shell(cmd) => commands::apps::shell_app(&app_context, cmd).await,
        Commands::Cp(cmd) => commands::apps::cp::copy(&app_context, cmd).await,
        Commands::NotifyAdd(cmd) => commands::notify::add_notification(&app_context, cmd).await,
        Commands::NotifyRemove(cmd) => {
            commands::notify::remove_notification(&app_context, cmd).await
        }
        Commands::Completion(cmd) => {
            let mut cli_cmd = Cli::command();
            print_completions(cmd.shell, &mut cli_cmd);
            Ok(())
        }
        Commands::BlueprintList => commands::blueprints::list_blueprints(&app_context).await,
        Commands::BlueprintInfo(cmd) => {
            commands::blueprints::blueprint_info(&app_context, cmd).await
        }
        Commands::AuthLogin(cmd) => commands::auth::auth_login(&app_context, cmd).await,
        Commands::AuthLogout => commands::auth::auth_logout(&app_context).await,
        Commands::AuthStatus => commands::auth::auth_status(&app_context).await,
        Commands::AuthRefresh => commands::auth::auth_refresh(&app_context).await,
        Commands::AdminScopesList => commands::admin::list_scopes(&app_context).await,
        Commands::AdminScopesCreate(cmd) => commands::admin::create_scope(&app_context, cmd).await,
        Commands::AdminRolesList => commands::admin::list_roles(&app_context).await,
        Commands::AdminRolesCreate(cmd) => commands::admin::create_role(&app_context, cmd).await,
        Commands::AdminRolesUpdate(cmd) => commands::admin::update_role(&app_context, cmd).await,
        Commands::AdminRolesDelete(cmd) => commands::admin::delete_role(&app_context, cmd).await,
        Commands::AdminAssignmentsList => commands::admin::list_assignments(&app_context).await,
        Commands::AdminAssignmentsCreate(cmd) => {
            commands::admin::create_assignment(&app_context, cmd).await
        }
        Commands::AdminAssignmentsRemove(cmd) => {
            commands::admin::remove_assignment(&app_context, cmd).await
        }
        Commands::AdminPermissionsList => commands::admin::list_permissions(&app_context).await,
        Commands::AdminPermissionsTest(cmd) => {
            commands::admin::test_permission(&app_context, cmd).await
        }
        Commands::AdminPermissionsUser(cmd) => {
            commands::admin::get_user_permissions(&app_context, cmd).await
        }
        Commands::AdminActionsPending => commands::admin::list_pending_actions(&app_context).await,
        Commands::AdminActionsGet(cmd) => {
            commands::admin::get_action_details(&app_context, cmd).await
        }
        Commands::AdminActionsApprove(cmd) => {
            commands::admin::approve_action(&app_context, cmd).await
        }
        Commands::AdminActionsReject(cmd) => {
            commands::admin::reject_action(&app_context, cmd).await
        }
        Commands::AdminActionsRevoke(cmd) => {
            commands::admin::revoke_action(&app_context, cmd).await
        }
        Commands::AdminBlueprintsUpload(cmd) => {
            commands::admin::upload_blueprint(&app_context, cmd).await
        }
        Commands::AdminBlueprintsList => commands::admin::list_admin_blueprints(&app_context).await,
        Commands::AdminBlueprintsGet(cmd) => {
            commands::admin::get_admin_blueprint(&app_context, cmd).await
        }
        Commands::AdminBlueprintsApprove(cmd) => {
            commands::admin::review_blueprint(&app_context, cmd, "approve").await
        }
        Commands::AdminBlueprintsReject(cmd) => {
            commands::admin::review_blueprint(&app_context, cmd, "reject").await
        }
        Commands::AdminBlueprintsRevoke(cmd) => {
            commands::admin::review_blueprint(&app_context, cmd, "revoke").await
        }
        Commands::AdminBlueprintsDelete(cmd) => {
            commands::admin::delete_blueprint(&app_context, cmd).await
        }
        Commands::Test => commands::test::run_tests(&app_context).await,
    };

    // Clear the UI status line before returning (success or error).
    // This ensures clean terminal output regardless of command success/failure.
    // Note: StatusLine::drop() also clears as a safety net for unexpected exits,
    // but we explicitly clear here for predictable, immediate cleanup.
    app_context.ui().clear();

    result
}
