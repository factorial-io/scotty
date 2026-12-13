use crate::utils::parsers::{
    parse_app_ttl, parse_basic_auth, parse_custom_domain_mapping, parse_env_vars, parse_folder,
    parse_service_ids, parse_service_ports,
};
use clap::{Parser, Subcommand};
use clap_complete::Shell;
use scotty_core::{
    admin::{
        CreateAssignmentRequest, CreateRoleRequest, CreateScopeRequest, GetUserPermissionsRequest,
        RemoveAssignmentRequest, TestPermissionRequest,
    },
    apps::app_data::{AppTtl, ServicePortMapping},
    apps::create_app_request::CustomDomainMapping,
    notification_types::NotificationReceiver,
};

#[derive(Parser)]
#[command(name = "scottyctl")]
#[command(about = "Yet another micro platform as a service controlling tool")]
#[command(version)]
pub struct Cli {
    #[arg(long, env = "SCOTTY_SERVER", default_value = "http://localhost:21342")]
    pub server: String,

    #[arg(long, env = "SCOTTY_ACCESS_TOKEN")]
    pub access_token: Option<String>,

    #[arg(long, default_value = "false")]
    pub debug: bool,

    #[arg(
        long,
        default_value = "false",
        help = "Bypass version compatibility check (not recommended)"
    )]
    pub bypass_version_check: bool,

    #[arg(
        long,
        default_value = "false",
        help = "Fail at once if the app is busy instead of waiting for its running operation"
    )]
    pub no_wait: bool,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// List all installed apps
    #[command(name = "app:list")]
    List,
    /// Rebuild an app
    #[command(name = "app:rebuild")]
    Rebuild(RebuildCommand),
    /// Run an installed app
    #[command(name = "app:run")]
    Run(RunCommand),
    /// Start an installed app, alias for run
    #[command(name = "app:start")]
    Start(RunCommand),
    /// Stop an installed app
    #[command(name = "app:stop")]
    Stop(StopCommand),
    /// Purge an installed app
    #[command(name = "app:purge")]
    Purge(PurgeCommand),
    /// Adopt a docker-compose based app to be controlled by scotty
    #[command(name = "app:adopt")]
    Adopt(AdoptCommand),
    /// Get info of an installed app
    #[command(name = "app:info")]
    Info(InfoCommand),
    /// Add a new app
    #[command(name = "app:create")]
    Create(Box<CreateCommand>),
    /// Destroy an app
    #[command(name = "app:destroy")]
    Destroy(DestroyCommand),
    /// Run a custom action on an app
    #[command(name = "app:action")]
    Action(ActionCommand),
    /// List custom actions for an app
    #[command(name = "action:list")]
    ActionList(ActionListCommand),
    /// Get details of a custom action
    #[command(name = "action:get")]
    ActionGet(ActionGetCommand),
    /// Create a custom action for an app
    #[command(name = "action:create")]
    ActionCreate(ActionCreateCommand),
    /// Delete a custom action from an app
    #[command(name = "action:delete")]
    ActionDelete(ActionDeleteCommand),
    /// View logs for an app service
    #[command(name = "app:logs")]
    Logs(LogsCommand),
    /// Open interactive shell for an app service
    #[command(name = "app:shell")]
    Shell(ShellCommand),
    /// Copy files between local filesystem and an app service container
    #[command(name = "app:cp", long_about = APP_CP_LONG_ABOUT)]
    Cp(CopyCommand),

    /// setup notificattions to other services
    #[command(name = "notify:add")]
    NotifyAdd(NotifyAddCommand),

    /// remove notificattions to other services
    #[command(name = "notify:remove")]
    NotifyRemove(NotifyRemoveCommand),

    /// List all available blueprints
    #[command(name = "blueprint:list")]
    BlueprintList,

    /// Show detailed information about a blueprint
    #[command(name = "blueprint:info")]
    BlueprintInfo(BlueprintInfoCommand),

    /// Show shell completion script.
    #[command(name = "completion")]
    Completion(CompletionCommand),

    /// Authenticate with the Scotty server
    #[command(name = "auth:login")]
    AuthLogin(AuthLoginCommand),

    /// Logout and clear stored authentication
    #[command(name = "auth:logout")]
    AuthLogout,

    /// Show authentication status
    #[command(name = "auth:status")]
    AuthStatus,

    /// Refresh authentication token
    #[command(name = "auth:refresh")]
    AuthRefresh,

    /// List all authorization scopes
    #[command(name = "admin:scopes:list")]
    AdminScopesList,

    /// Create a new authorization scope
    #[command(name = "admin:scopes:create")]
    AdminScopesCreate(CreateScopeRequest),

    /// List all authorization roles
    #[command(name = "admin:roles:list")]
    AdminRolesList,

    /// Create a new authorization role
    #[command(name = "admin:roles:create")]
    AdminRolesCreate(CreateRoleRequest),

    /// Change a role's description and/or permissions; takes effect at once
    /// for everyone holding the role
    #[command(name = "admin:roles:update")]
    AdminRolesUpdate(AdminRoleUpdateCommand),

    /// Delete a role no assignment uses
    #[command(name = "admin:roles:delete")]
    AdminRolesDelete(AdminRoleDeleteCommand),

    /// List all user assignments
    #[command(name = "admin:assignments:list")]
    AdminAssignmentsList,

    /// Create a new user assignment
    #[command(name = "admin:assignments:create")]
    AdminAssignmentsCreate(CreateAssignmentRequest),

    /// Remove a user assignment
    #[command(name = "admin:assignments:remove")]
    AdminAssignmentsRemove(RemoveAssignmentRequest),

    /// List all available permissions
    #[command(name = "admin:permissions:list")]
    AdminPermissionsList,

    /// Test permission for a user on an app
    #[command(name = "admin:permissions:test")]
    AdminPermissionsTest(TestPermissionRequest),

    /// Get permissions for a specific user
    #[command(name = "admin:permissions:user")]
    AdminPermissionsUser(GetUserPermissionsRequest),

    /// List pending custom actions awaiting approval
    #[command(name = "admin:actions:pending")]
    AdminActionsPending,
    /// Get details of a pending custom action
    #[command(name = "admin:actions:get")]
    AdminActionsGet(AdminActionGetCommand),
    /// Approve a pending custom action
    #[command(name = "admin:actions:approve")]
    AdminActionsApprove(AdminActionReviewCommand),
    /// Reject a pending custom action
    #[command(name = "admin:actions:reject")]
    AdminActionsReject(AdminActionReviewCommand),
    /// Revoke an approved custom action
    #[command(name = "admin:actions:revoke")]
    AdminActionsRevoke(AdminActionReviewCommand),

    /// Upload a blueprint (blueprint.yaml + compose file) from a local directory
    #[command(name = "admin:blueprints:upload")]
    AdminBlueprintsUpload(AdminBlueprintUploadCommand),
    /// List uploaded blueprints with their review status
    #[command(name = "admin:blueprints:list")]
    AdminBlueprintsList,
    /// Show an uploaded blueprint
    #[command(name = "admin:blueprints:get")]
    AdminBlueprintsGet(AdminBlueprintGetCommand),
    /// Approve a pending blueprint
    #[command(name = "admin:blueprints:approve")]
    AdminBlueprintsApprove(AdminBlueprintReviewCommand),
    /// Reject a pending blueprint
    #[command(name = "admin:blueprints:reject")]
    AdminBlueprintsReject(AdminBlueprintReviewCommand),
    /// Revoke an approved blueprint
    #[command(name = "admin:blueprints:revoke")]
    AdminBlueprintsRevoke(AdminBlueprintReviewCommand),
    /// Delete an uploaded blueprint
    #[command(name = "admin:blueprints:delete")]
    AdminBlueprintsDelete(AdminBlueprintDeleteCommand),

    #[command(name = "test")]
    Test,
}

#[derive(Debug, Parser)]
pub struct CompletionCommand {
    #[arg(value_enum)]
    pub shell: Shell,
}

#[derive(Debug, Parser)]
pub struct BlueprintListCommand {}

#[derive(Debug, Parser)]
pub struct BlueprintInfoCommand {
    /// Name of the blueprint
    pub blueprint_name: String,
}

#[derive(Debug, Parser)]
pub struct RunCommand {
    /// Name of the app
    pub app_name: String,
}

pub type StopCommand = RunCommand;
pub type PurgeCommand = RunCommand;
pub type AdoptCommand = RunCommand;
pub type InfoCommand = RunCommand;
pub type RebuildCommand = RunCommand;
pub type DestroyCommand = RunCommand;

#[derive(Debug, Parser)]
pub struct NotifyAddCommand {
    /// Name of the app
    pub app_name: String,

    /// List of service-ids to subscribe to.
    /// Some service-ids support additional parameters e.g.
    /// the mattermost-channel or
    /// the gitlab project-id and mergerequest-id.
    #[arg(long,value_parser=parse_service_ids, value_name="SERVICE_TYPE://SERVICE_ID/(CHANNEL|PROJECT_ID/MR_ID)")]
    pub service_id: Vec<NotificationReceiver>,
}

pub type NotifyRemoveCommand = NotifyAddCommand;

#[derive(Debug, Parser)]
pub struct ActionCommand {
    /// Name of the app
    pub app_name: String,

    /// Name of the custom action to run
    pub action_name: String,
}

#[derive(Debug, Parser)]
pub struct ActionListCommand {
    /// Name of the app
    pub app_name: String,
}

#[derive(Debug, Parser)]
pub struct ActionGetCommand {
    /// Name of the app
    pub app_name: String,

    /// Name of the custom action
    pub action_name: String,
}

#[derive(Debug, Parser)]
pub struct ActionCreateCommand {
    /// Name of the app
    pub app_name: String,

    /// Name of the custom action
    pub action_name: String,

    /// Description of the action
    #[arg(long, default_value = "")]
    pub description: String,

    /// Permission level required (action_read or action_write)
    #[arg(long, default_value = "action_write")]
    pub permission: String,

    /// Commands to execute (format: service:command, can be repeated)
    #[arg(long = "command", value_name = "SERVICE:COMMAND")]
    pub commands: Vec<String>,
}

#[derive(Debug, Parser)]
pub struct ActionDeleteCommand {
    /// Name of the app
    pub app_name: String,

    /// Name of the custom action
    pub action_name: String,
}

#[derive(Debug, Parser)]
pub struct AdminActionGetCommand {
    /// Name of the app
    pub app_name: String,

    /// Name of the custom action
    pub action_name: String,
}

#[derive(Debug, Parser)]
pub struct AdminBlueprintUploadCommand {
    /// Name of the blueprint
    pub name: String,

    /// Directory containing blueprint.yaml and the compose file
    pub dir: String,
}

#[derive(Debug, Parser)]
pub struct AdminBlueprintGetCommand {
    /// Name of the blueprint
    pub name: String,

    /// Print the content of blueprint.yaml and the compose file
    #[arg(long)]
    pub show_files: bool,
}

#[derive(Debug, Parser)]
pub struct AdminBlueprintReviewCommand {
    /// Name of the blueprint
    pub name: String,

    /// Optional comment for the review
    #[arg(long)]
    pub comment: Option<String>,

    /// The pending version you reviewed, as `admin:blueprints:get` shows it.
    /// Required for approve and reject; a newer upload is refused.
    #[arg(long)]
    pub version: Option<String>,
}

#[derive(Debug, Parser)]
#[command(group(clap::ArgGroup::new("change").required(true).multiple(true).args(["description", "permissions"])))]
pub struct AdminRoleUpdateCommand {
    /// Name of the role
    pub name: String,
    /// New description
    #[arg(long)]
    pub description: Option<String>,
    /// New permissions (comma-separated), replacing the current ones. Use '*' for wildcard
    #[arg(long, value_delimiter = ',')]
    pub permissions: Option<Vec<String>>,
}

#[derive(Debug, Parser)]
pub struct AdminRoleDeleteCommand {
    /// Name of the role
    pub name: String,
}

#[derive(Debug, Parser)]
pub struct AdminBlueprintDeleteCommand {
    /// Name of the blueprint
    pub name: String,
}

#[derive(Debug, Parser)]
pub struct AdminActionReviewCommand {
    /// Name of the app
    pub app_name: String,

    /// Name of the custom action
    pub action_name: String,

    /// Optional comment for the review
    #[arg(long)]
    pub comment: Option<String>,
}

#[derive(Debug, Parser)]
pub struct CreateCommand {
    /// Name of the app
    pub app_name: String,

    /// Folder with the files to upload: a docker-compose file and everything it
    /// needs, or for a templated blueprint only its payload (e.g. `html/`)
    #[arg(long, value_parser=parse_folder, required_unless_present="app_blueprint")]
    pub folder: Option<String>,

    /// Parameter for a templated blueprint (KEY=VALUE), use multiple times
    #[arg(long, value_name = "KEY=VALUE", value_parser(parse_env_vars))]
    pub param: Vec<(String, String)>,

    /// Image for a templated blueprint, must be one of its allowed images
    #[arg(long)]
    pub image: Option<String>,

    /// Public service ports to expose, can be specified multiple times (e.g. web:80, api:8080)
    #[arg(long, value_parser=parse_service_ports, value_name="SERVICE:PORT", required_unless_present="app_blueprint")]
    pub service: Vec<ServicePortMapping>,

    /// Custom domain(s) to use for the app (e.g. example.com:my-service), add an option for every domain or service
    #[arg(long, value_name="DOMAIN:SERVICE", value_parser=parse_custom_domain_mapping)]
    pub custom_domain: Vec<CustomDomainMapping>,

    /// Basic auth credentials for the app (user:password)
    #[arg(long, value_parser=parse_basic_auth, value_name="USER:PASSWORD")]
    pub basic_auth: Option<(String, String)>,

    /// Path to a file containing environment variables (one KEY=VALUE per line)
    #[arg(long, value_name = "PATH")]
    pub env_file: Option<String>,

    /// Pass environment variables to the app (e.g. KEY=VALUE), use multiple times for multiple variables
    #[arg(long, value_name = "KEY=VALUE", value_parser(parse_env_vars))]
    pub env: Vec<(String, String)>,

    /// Name of private docker registry to use (Needs to be configured on server-side)
    #[arg(long)]
    pub registry: Option<String>,

    /// Name of the app blueprint to use
    #[arg(long, required_unless_present = "service")]
    pub app_blueprint: Option<String>,

    /// Time to live (ttl) for the app, can be in days, hours or forever
    #[arg(long, value_parser=parse_app_ttl, default_value="7d", value_name="<DAYS>d|<HOURS>h|FOREVER")]
    pub ttl: AppTtl,

    /// Destroy the app after TTL is reached
    #[arg(
        long,
        default_value = "false",
        help = "Destroy the app after TTL is reached"
    )]
    pub destroy_on_ttl: bool,

    /// Start the stopped app when a request with valid basic-auth credentials hits its domain (requires --basic-auth)
    #[arg(long, default_value = "false", requires = "basic_auth")]
    pub autowake: bool,

    /// Allow search engines to index the app
    #[arg(
        long,
        default_value = "false",
        help = "Allow search engines to index the app"
    )]
    pub allow_robots: bool,

    /// Custom Traefik middlewares to apply to the app, can be specified multiple times
    #[arg(long, value_name = "MIDDLEWARE")]
    pub middleware: Vec<String>,

    /// Scope(s) to create the app in, can be specified multiple times (defaults to 'default')
    #[arg(long, value_name = "SCOPE")]
    pub scope: Vec<String>,
}

#[derive(Debug, Parser)]
pub struct AuthLoginCommand {
    /// Use a specific OAuth provider URL
    #[arg(long)]
    pub provider_url: Option<String>,

    /// Skip browser opening (just show URL)
    #[arg(long, default_value = "false")]
    pub no_browser: bool,

    /// Timeout in seconds for device flow
    #[arg(long, default_value = "300")]
    pub timeout: u64,
}

#[derive(Debug, Parser)]
pub struct LogsCommand {
    /// Name of the app
    pub app_name: String,

    /// Name of the service
    pub service_name: String,

    /// Follow log output (stream in real-time)
    #[arg(short = 'f', long = "follow", default_value = "false")]
    pub follow: bool,

    /// Number of lines to show (if not specified, show all available logs)
    #[arg(short = 'n', long = "lines")]
    pub lines: Option<usize>,

    /// Show logs since timestamp (e.g., "2h", "30m", "2023-01-01T10:00:00Z")
    #[arg(long = "since")]
    pub since: Option<String>,

    /// Show logs until timestamp (e.g., "1h", "2023-01-01T11:00:00Z")
    #[arg(long = "until")]
    pub until: Option<String>,

    /// Show timestamps in log output
    #[arg(short = 't', long = "timestamps")]
    pub timestamps: bool,
}

const APP_CP_LONG_ABOUT: &str =
    "Copy files between your workstation and a service container, with \
syntax modeled on `docker cp`.

Either <SOURCE> or <DESTINATION> (exactly one) must be a remote spec of the \
form `<app>:<service>:<container-path>`. The other side is either a local \
path or `-` for stdin/stdout (pipe mode).

The service segment may be omitted (`<app>::<path>` or `<app>:<path>`); in \
that case scottyctl resolves the app's single public service. If the app has \
zero or more than one public service the command exits with the list of \
available services.

Note: pipe mode (`-`) spools the whole payload to a temporary file before \
sending, because the tar format needs the entry size up front. Memory stays \
bounded, but for large transfers prefer file mode, which streams directly \
from disk without the extra copy.

Examples:
  scottyctl app:cp ./dump.sql myapp:db:/tmp/dump.sql
  scottyctl app:cp myapp:web:/var/log/app.log ./app.log
  scottyctl app:cp ./assets myapp:web:/var/www/public/assets
  mysqldump db | scottyctl app:cp - myapp:db:/tmp/dump.sql
  scottyctl app:cp myapp:web:/var/log/app.log - | gzip > app.log.gz
  scottyctl app:cp myapp::/etc/hostname ./hostname";

#[derive(Debug, Parser)]
pub struct CopyCommand {
    /// Source: local path, `-` (stdin), or `<app>:<service>:<container-path>`
    pub source: String,

    /// Destination: local path, `-` (stdout), or `<app>:<service>:<container-path>`
    pub destination: String,
}

#[derive(Debug, Parser)]
pub struct ShellCommand {
    /// Name of the app
    pub app_name: String,

    /// Name of the service
    pub service_name: String,

    /// Command to execute instead of interactive shell
    #[arg(short = 'c', long = "command")]
    pub command: Option<String>,

    /// Shell to use (default: /bin/bash)
    #[arg(long = "shell")]
    pub shell: Option<String>,

    /// Forward stdin to the remote process (always on without --command)
    #[arg(short = 'i', long = "interactive")]
    pub interactive: bool,

    /// Allocate a tty on the remote side (default: only without --command
    /// and when stdin is a terminal)
    #[arg(short = 't', long = "tty", conflicts_with = "no_tty")]
    pub tty: bool,

    /// Never allocate a tty; stdout and stderr are passed through unchanged
    #[arg(short = 'T', long = "no-tty")]
    pub no_tty: bool,
}

pub fn print_completions<G: clap_complete::Generator>(gen: G, cmd: &mut clap::Command) {
    clap_complete::generate(gen, cmd, cmd.get_name().to_string(), &mut std::io::stdout());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_wait_defaults_to_false_and_is_global() {
        let cli = Cli::parse_from(["scottyctl", "app:list"]);
        assert!(!cli.no_wait);
        let cli = Cli::parse_from(["scottyctl", "--no-wait", "app:list"]);
        assert!(cli.no_wait);
    }

    #[test]
    fn role_update_needs_a_change() {
        assert!(Cli::try_parse_from(["scottyctl", "admin:roles:update", "dev"]).is_err());

        let cli = Cli::parse_from([
            "scottyctl",
            "admin:roles:update",
            "dev",
            "--permissions",
            "view,logs",
        ]);
        let Commands::AdminRolesUpdate(cmd) = cli.command else {
            panic!("wrong command");
        };
        assert_eq!(cmd.name, "dev");
        assert_eq!(cmd.description, None);
        assert_eq!(cmd.permissions, Some(vec!["view".into(), "logs".into()]));

        let cli = Cli::parse_from(["scottyctl", "admin:roles:delete", "dev"]);
        assert!(matches!(cli.command, Commands::AdminRolesDelete(c) if c.name == "dev"));
    }
}
