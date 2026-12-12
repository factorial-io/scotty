# The command line interface

The CLI provides a thin wrapper to access the REST API of Scotty. It is
written in Rust and provides a simple interface to list, create, update and
destroy apps, as well as manage authorization (scopes, roles, assignments).

You can get help by running `scottyctl --help` and `scottyctl --help <command>`.

Scotty runs one operation per app at a time. When an app is busy, `scottyctl`
waits until its running operation has ended and then runs your command. Pass the
global flag `--no-wait` to fail immediately instead. While it waits for a task,
`scottyctl` shows the progress of the operation in its status line. See
[Operations](operations.md) for details.

## Authentication

Scotty supports two authentication methods:

### OAuth Authentication (Recommended)

Log in interactively with the device login:

```shell
scottyctl --server https://scotty.example.com auth:login
```

This command will:
1. Print a URL and a code, and open Scotty's `/device` page in your browser
2. Ask you to approve the login there (log in to the web UI first if needed)
3. Store a Scotty session token and a refresh token for future commands

Scotty runs the device login itself; the OIDC provider's device flow is not
used. The access token lasts 12 hours. When it expires, scottyctl refreshes it
on the next request and retries once, so you do not notice. After 30 days, or
when the session is revoked, run `auth:login` again.

**Managing OAuth sessions:**

```shell
# Check authentication status
scottyctl auth:status

# Refresh the stored session now
scottyctl auth:refresh

# Delete the stored credentials on this machine
scottyctl auth:logout
```

`auth:logout` revokes the session on the server, then deletes the local
credentials. If the server cannot be reached, it still deletes them and asks
you to revoke the session on the **Connections** page (`/connections`).

**Upgrading:** logins from older Scotty releases stored the provider's
(GitLab) token. The server no longer accepts it, so run `auth:login` once
after the upgrade.

### Bearer Token Authentication

For service accounts, CI/CD, or when OAuth is not available, use bearer tokens:

```shell
# Via command line argument
scottyctl --server https://scotty.example.com --access-token <TOKEN> app:list

# Via environment variable (recommended)
export SCOTTY_SERVER=https://scotty.example.com
export SCOTTY_ACCESS_TOKEN=<TOKEN>
scottyctl app:list
```

**Note:** For the rest of this documentation, command examples use `--server` and `--access-token` for clarity, but you can always use OAuth via `auth:login` or environment variables instead.

## List all apps

```shell
scottyctl --server <SERVER> --access-token <TOKEN> app:list
```

Example output:
![Example output of app:list](assets/cli/app-list.png)

The table contains all apps with their status, uptime and URLs. The URLs are the
public URLs of the apps. The status can be one of the following:

* Running: The app is running
* Stopped: The app is stopped
* Starting: The app is being started
* Creating: The app is being created
* Destroying: The app is being destroyed
* Unsupported: The app is not supported by the server

## Get info about an app

```shell
scottyctl --server <SERVER> --access-token <TOKEN> app:info <APP>
```

Example output:
![Example output of app:info](assets/cli/app-info.png)

The command lists all services of a specific app and their status. The output
also contains the enabled notification services for that app.

## View logs from an app service

```shell
scottyctl --server <SERVER> --access-token <TOKEN> app:logs <APP> <SERVICE>
```

This command displays logs from a specific service within an app. By default, it shows all available logs and exits.

### Options

* `-f, --follow`: Follow log output in real-time (like `tail -f`). If the
  container has exited or is dead, live follow is not possible: scottyctl shows
  the historical logs instead and prints a notice ("Live follow is unavailable
  because the container has stopped; showing historical logs.")
* `-n, --lines <LINES>`: Show only the last N lines
* `--since <SINCE>`: Show logs since a timestamp (e.g., "2h", "30m", "2023-01-01T10:00:00Z")
* `--until <UNTIL>`: Show logs until a timestamp (e.g., "1h", "2023-01-01T11:00:00Z")
* `-t, --timestamps`: Include timestamps in the log output

### Examples

View all logs:
```shell
scottyctl app:logs my-app web
```

Follow logs in real-time:
```shell
scottyctl app:logs my-app web --follow
```

Show last 100 lines with timestamps:
```shell
scottyctl app:logs my-app web --lines 100 --timestamps
```

Show logs from the last 2 hours:
```shell
scottyctl app:logs my-app web --since 2h --follow
```

## Open an interactive shell in an app service

```shell
scottyctl --server <SERVER> --access-token <TOKEN> app:shell <APP> <SERVICE>
```

This command opens an interactive shell session inside a running container. This is useful for debugging, inspecting files, or running commands inside the container environment.

**Note:** The shell command requires the `shell` permission in the authorization system.

### Options

* `-c, --command <COMMAND>`: Execute a single command instead of opening an interactive shell. The command will run and scottyctl will exit with the same exit code as the command.
* `--shell <SHELL>`: Specify which shell to use (default: `/bin/bash`)
* `-i, --interactive`: Forward stdin to the remote process. Always on without `--command`; with `--command`, stdin is only forwarded when `-i` is given.
* `-t, --tty`: Allocate a tty on the remote side. Combined with forwarded stdin this needs a terminal on stdin.
* `-T, --no-tty`: Never allocate a tty.

Like `docker exec` and `ssh`, forwarding stdin and allocating a tty are separate switches:

| Invocation | stdin forwarded | remote tty |
|---|---|---|
| no `--command`, stdin is a terminal | yes | yes (interactive shell) |
| no `--command`, stdin is piped or redirected | yes | no |
| `--command` | only with `-i` | only with `-t` |

Without a tty, the output is passed through byte for byte: remote stdout goes to local stdout, remote stderr to local stderr, there is no prompt, echo or CRLF conversion, and binary data is preserved. When stdin reaches end-of-file, the remote process reads end-of-file too. Status messages are written to stderr only when stderr is a terminal. scottyctl exits with the exit code of the remote process, or with 1 if the session ended without one (for example after a timeout).

> **Changed behavior:** `--command` used to run with a remote tty. It now runs without one unless `-t` is given, so its output no longer contains CRLF line endings or terminal control sequences, and its stderr goes to local stderr.

### Examples

Open an interactive shell:
```shell
scottyctl app:shell my-app web
```

Execute a single command:
```shell
scottyctl app:shell my-app web --command "ls -la /app"
```

Use a different shell:
```shell
scottyctl app:shell my-app web --shell /bin/sh
```

Change to a specific directory and run commands:
```shell
scottyctl app:shell my-app web --command "cd /var/www && pwd && ls -la"
```

Run a script and capture its exit code:
```shell
scottyctl app:shell my-app web --command "/app/scripts/healthcheck.sh"
echo "Exit code: $?"
```

Pipe commands into a shell, for example from a script or a CI job:
```shell
printf 'cd /app\nphp artisan migrate --force\n' | scottyctl app:shell my-app web --shell /bin/sh
```

Stream a file into and out of a container:
```shell
scottyctl app:shell my-app db -i -c 'mysql app' < dump.sql
scottyctl app:shell my-app db -c 'mysqldump app | gzip' > dump.sql.gz
```

Run a command with terminal output (colors, progress bars), without forwarding stdin:
```shell
scottyctl app:shell my-app web -t -c 'composer install'
```

## Copy files to or from an app service

```shell
scottyctl --server <SERVER> --access-token <TOKEN> app:cp <SOURCE> <DESTINATION>
```

Stream files between your workstation and a service container. Exactly one of `<SOURCE>` and `<DESTINATION>` must be a remote spec; the other is either a local path or `-` (stdin/stdout).

Remote spec formats:

* `<APP>:<SERVICE>:<PATH>` — fully qualified
* `<APP>::<PATH>` or `<APP>:<PATH>` — service is resolved from the app's public services; fails if zero or more than one candidate exists

**Note:** Downloads require the `shell` permission; uploads require `manage`. Transfers are bounded by the server-side `SCOTTY__FILES__MAX_TRANSFER_SIZE` (default 1 GiB).

### Examples

Copy a single file out of a container:
```shell
scottyctl app:cp my-app:web:/var/log/app.log ./app.log
```

Copy a local directory into a container:
```shell
scottyctl app:cp ./assets my-app:web:/var/www/public/assets
```

Pipe a database dump into a container:
```shell
mysqldump mydb | scottyctl app:cp - my-app:db:/tmp/dump.sql
```

An upload does not take the app's operation lock and does not wait for other operations. It can fail if the target container is being recreated or removed by a rebuild, purge or destroy.

Stream a remote file to stdout:
```shell
scottyctl app:cp my-app:web:/var/log/app.log - | gzip > app.log.gz
```

Implicit service on a single-service app:
```shell
scottyctl app:cp my-app::/etc/hostname ./hostname
```

Round-trip a backup via the shell (alternative when you need server-side processing):
```shell
scottyctl app:shell my-app db --command "mysqldump mydb" | gzip > backup.sql.gz
```

## Start/run an app

```shell
scottyctl --server <SERVER> --access-token <TOKEN> app:start <APP>
scottyctl --server <SERVER> --access-token <TOKEN> app:run <APP>
```

The command will start an app and print the output of the start process. After
the command succeeds, it will print the app info.

## Stop an app

```shell
scottyctl --server <SERVER> --access-token <TOKEN> app:stop <APP>
```

The command will stop an app and print the output of the stop process. After
the command succeeds, it will print the app info.

## Rebuild an app

```shell
scottyctl --server <SERVER> --access-token <TOKEN> app:rebuild <APP>
```

The command will rebuild an app and print the output of the rebuild process.
Part of the rebuild process is rewriting the proxy configuration, pulling new
images for the app and rebuilding local images if necessary. The app itself will
also be powered off and on again.

## Purge an app

```shell
scottyctl --server <SERVER> --access-token <TOKEN> app:purge <APP>
```
The command will purge all temporary data of an app, especially logs,
temporary docker containers and other ephemeral data. It will not delete any
persistent data like volumes or databases. If the app was running, it will be
stopped by this command.

## Create an app

```shell
scottyctl --server <SERVER> --access-token <TOKEN> app:create <APP> --folder <FOLDER> \
  --service <SERVICE:PORT> [--service <SERVICE:PORT> ...] \
  [--app-blueprint <BLUEPRINT>] [--ttl <LIFETIME>] \
  [--basic-auth <USERNAME:PASSWORD>] [--allow-robots] \
  [--destroy-on-ttl] [--autowake] \
  [--custom-domain <DOMAIN:SERVICE>] [--custom-domain <DOMAIN:SERVICE> ...] \
  [--env <KEY=VALUE>] [--env <KEY=VALUE> ...] \
  [--env-file <FILE>] \
  [--registry <REGISTRY>] \
  [--middleware <MIDDLEWARE>] [--middleware <MIDDLEWARE> ...] \
  [--param <KEY=VALUE>] [--param <KEY=VALUE> ...] [--image <IMAGE>]
```

This command will create a new app on the server. The `--folder` argument
should point to a folder containing at least a `compose.yml` file. The complete
folder will be uploaded to the server (size limits may apply).

`app:create` is create-or-update: running it again for an existing app
replaces the app's files and settings and restarts it, so CI can run the same
command on every pipeline. Updating an existing app has three extra rules:

* You need create rights in every one of the existing app's scopes, not only in the scopes
  you request.
* The requested scopes must match the app's current scopes; a re-create can't
  move an app to another scope.
* With only `create:<blueprint>`, you can update apps created from that
  blueprint, and no others.

Values Scotty generated for a templated blueprint (e.g. secrets) and the
app's custom actions are kept on re-create. A second `app:create` of an app
that is still being created fails with 409; retry once the first finished.

With only `create:<blueprint>`, `--custom-domain`, `--env`, `--env-file`,
`--registry` and notification receivers in the request are rejected; pass values with
`--param` instead.

With a templated blueprint (`Templated: yes` in `blueprint:list`) no compose
file is needed: `--folder` is optional and holds only the blueprint's payload
(e.g. `html/` for `static-html`), and a compose file or a `.env` file in it is rejected.
A blueprint can require files (`static-html` needs `html/index.html`); `blueprint:info` lists them and `app:create` fails naming any that are missing.
`--param` sets the blueprint's parameters and `--image` picks one of its
allowed images. `scottyctl blueprint:info <BLUEPRINT>` shows both, see
[Templated blueprints](configuration.md#templated-blueprints).

```shell
scottyctl app:create report-x --app-blueprint static-html --folder ./site
```

You either need to declare a public service via `--service` or use the
`--app-blueprint` argument (You can get a list of available blueprints with
`scottyctl blueprint:list`). When declaring a public service, you need to
provide a service name and a port. The service name should match a service in the
compose.yml file. The port should be the port the service is listening on.

The `--ttl` argument is optional and will set the lifetime of the app in hours,
days or forever.

You can add basic auth to the app with the `--basic-auth` argument. The argument
should contain a username and a password separated by a colon.

By default, Scotty injects a `X-Robots-Tag: none, noarchive, nosnippet, notranslate, noimageindex`
header into all responses to prevent search engines from indexing the app (this
also suppresses caching, snippets, translation, and image indexing). The
`--allow-robots` argument disables this behavior, allowing search engines to
index the app.
(Not supported by all proxies)

The `--destroy-on-ttl` argument will destroy the app after the specified ttl
instead of just stopping it. Suitable for apps that are not expected to be used
for a long time.

The ttl counts from the start of the app's earliest-started running service, so
a restart starts it again. `app:info` shows it as a `Lifetime:` line, for
example `Lifetime: 14d, then destroyed in 13d 22h 05m 10s`,
`Lifetime: 12h, then stopped (not running)` or `Lifetime: forever`.

The `--autowake` argument (requires `--basic-auth`) lets anyone holding the app's
basic-auth credentials start the stopped app just by visiting its domain, without
a Scotty login. See [Default backend & landing page](default-backend.md#autowake).
The MCP `create_app` tool takes the same options as `destroy_on_ttl` and `autowake`, see
[MCP Server](mcp.md#create_app).

The `--env-file` argument will load environment variables from a file. The file
should contain key-value pairs separated by an equal sign.

You can add custom domains to the app with the `--custom-domain` argument. The
argument should contain a domain and a service name separated by a colon. The
service name should match a service in the compose.yml file.

You can add environment variables to the app with the `--env` argument. The
argument should contain a key and a value separated by an equal sign. You can
reference secrets from 1Password with the `OP`-uri-scheme. The value should be
a URL like `op://<connect-instance-name>/<vault-uuid>/<item-uuid>/<field-name>`.
The server needs to be configured accordingly.

You can use a private registry for the images with the `--registry` argument. The
argument should contain the name of the registry. The server needs to be
configured accordingly.

You can add middleware to the app with the `--middleware` argument. The argument
should contain the name of the middleware. Middleware must be in the allow-list in
the server configuration before they can be used. You can specify multiple
middleware by using the `--middleware` argument multiple times. (This is only
supported for traefik)

### Controlling File Uploads with .scottyignore

You can control which files are uploaded by creating a `.scottyignore` file in your project folder. This file uses gitignore-style patterns to exclude files from being uploaded.

**Pattern Examples:**

```scottyignore
# Ignore log files
*.log

# Ignore build artifacts
target/
node_modules/
dist/

# Ignore environment files
.env
.env.local

# Re-include specific files using ! (negation)
!important.log

# Ignore files in any subdirectory
**/*.tmp
**/.cache/
```

**Common patterns:**

| Pattern | Description |
|---------|-------------|
| `*.log` | Ignore all .log files in any directory |
| `target` | Ignore the target directory and all its contents |
| `!important.log` | Re-include important.log even if *.log is ignored |
| `**/*.tmp` | Ignore .tmp files in any subdirectory |
| `.env*` | Ignore .env, .env.local, etc. |
| `# comment` | Comments (ignored) |

**Note:** The following files are always ignored automatically:
- `.DS_Store` (macOS system file)
- `.git/` directory and its contents

### Some examples:

```shell
scottyctl --server <SERVER> --access-token <TOKEN> app:create my-nginx-test \
  --folder . \
  --service nginx:80
```

will beam up the current folder to the server and start the nginx service on port 80.

```shell
scottyctl --server <SERVER> --access-token <TOKEN> app:create my-nginx-test \
  --folder . \
  --service nginx:80 \
  --basic-auth user:password \
  --allow-robots \
  --ttl forever
```

will beam up the current folder to the server and start the nginx service on port 80.
It will add basic auth with the username `user` and the password `password` and
allow search engines to index the app (no `X-Robots-Tag` header). The app will run forever.

```shell
scottyctl --server <SERVER> --access-token <TOKEN> app:create my-nginx-test \
  --folder . \
  --service nginx:80 \
  --custom-domain nginx.example.com:nginx
```

will beam up the current folder to the server and start the nginx service on port 80.
The app will be reachable under `http://nginx.example.com`.

## Adopt an app

```shell
scottyctl --server <SERVER> --access-token <TOKEN> app:adopt <APP>
```

This command will adopt an unsupported app. For this to work, the app needs to
be already in the server's app directory. The command will create a `.scotty.yml`
file in the app directory and add the app to the server's database.

Scotty will also try to reuse the existing config from the load balancer and add
that information to the `.scotty.yml` file. It will also dump all found
environment variables into the `.scotty.yml` file.

After adopting an app, it is strongly advised to check the `.scotty.yml` file and
remove any unnecessary information from it and double-check the configuration.

> **Note:** `app:adopt` only creates the Scotty settings (`.scotty.yml`) so the
> app is recognized and managed by Scotty. It does **not** apply the load
> balancer configuration to the running app: it writes no
> `docker-compose.override.yml`, does not create the per-app proxy network, and
> does not connect Traefik. The app keeps running as-is. To get the app fully
> wired into Scotty's Traefik integration (override file, per-app network,
> Traefik routing), run `app:rebuild` after adopting it.

## Destroy an app

```shell
scottyctl --server <SERVER> --access-token <TOKEN> app:destroy <APP>
```

This command only works on apps that have a `.scotty.yml` file (apps created
with or adopted by Scotty) and requires the `destroy` permission. It will stop the app, remove
all ephemeral and persistent data and remove the app from the Scotty server.
It will also delete the used images if they are not used somewhere else.

Caution: This command is irreversible! You might lose data if you run this command.

## List all blueprints

```shell
scottyctl --server <SERVER> --access-token <TOKEN> blueprint:list
```

This will list all available blueprints on the server.

## Get blueprint details

```shell
scottyctl --server <SERVER> --access-token <TOKEN> blueprint:info <BLUEPRINT>
```

This command displays detailed information about a specific blueprint, including its configuration, services, and required parameters.

## Uploaded blueprints

Admins can upload templated blueprints. See the
[configuration documentation](configuration.html#uploaded-blueprints) for the
review rules and the compose deny list.

```shell
# Upload or re-upload a blueprint directory (blueprint_manage)
scottyctl admin:blueprints:upload <NAME> <DIRECTORY>

# List uploaded blueprints, show one with its files and pending version
# (blueprint_manage or blueprint_approve)
scottyctl admin:blueprints:list
scottyctl admin:blueprints:get <NAME> --show-files

# Review (blueprint_approve, not the uploader). Approve and reject name the
# pending version shown by `get`; a newer upload is refused.
scottyctl admin:blueprints:approve <NAME> --version <DIGEST> --comment "Reviewed"
scottyctl admin:blueprints:reject <NAME> --version <DIGEST> --comment "Mounts the host"
scottyctl admin:blueprints:revoke <NAME> --comment "No longer allowed"

# Delete (blueprint_manage); refused while an app uses it
scottyctl admin:blueprints:delete <NAME>
```

## Custom Actions

Custom actions allow you to define and execute arbitrary commands on app services. They support an approval workflow for security control.

### Run a custom action

```shell
scottyctl --server <SERVER> --access-token <TOKEN> app:action <APP> <ACTION>
```

Execute an approved custom action. Only actions with `approved` status can be executed.

**Note:** Executing an action requires either `action_read` or `action_write` permission, depending on the action's permission level.

Example:
```shell
# Run a database migration action
scottyctl app:action my-app db:migrate

# Clear application cache
scottyctl app:action my-app cache:clear
```

### List custom actions for an app

```shell
scottyctl --server <SERVER> --access-token <TOKEN> action:list <APP>
```

Lists all custom actions defined for an app, showing their name, description, status, permission level, and creator. Requires the `action_manage` permission.

Example:
```shell
scottyctl action:list my-app
```

### Get custom action details

```shell
scottyctl --server <SERVER> --access-token <TOKEN> action:get <APP> <ACTION>
```

Displays detailed information about a specific custom action, including its commands, review status, and metadata. Requires the `action_manage` permission.

Example:
```shell
scottyctl action:get my-app db:migrate
```

### Create a custom action

```shell
scottyctl --server <SERVER> --access-token <TOKEN> action:create <APP> <ACTION> \
  --description <DESCRIPTION> \
  --permission <PERMISSION> \
  --command <SERVICE:COMMAND> [--command <SERVICE:COMMAND> ...]
```

Creates a new custom action for an app. The action will be in `pending` status until approved by an administrator with `action_approve` permission.

**Options:**
- `--description` (required): Human-readable description of what the action does
- `--permission`: Required permission level (`action_read` or `action_write`, default: `action_write`)
- `--command`: Command to execute in format `service:command`. Can be specified multiple times.

**Examples:**

Create a write action (modifies state):
```shell
scottyctl action:create my-app db:migrate \
  --description "Run database migrations" \
  --permission action_write \
  --command "web:php artisan migrate" \
  --command "worker:php artisan queue:restart"
```

Create a read-only action (safe to run anytime):
```shell
scottyctl action:create my-app health:check \
  --description "Check application health status" \
  --permission action_read \
  --command "web:php artisan health:check"
```

### Delete a custom action

```shell
scottyctl --server <SERVER> --access-token <TOKEN> action:delete <APP> <ACTION>
```

Removes a custom action from an app.

Example:
```shell
scottyctl action:delete my-app old-action
```

### Action Approval Workflow

Custom actions go through an approval workflow:

1. **Pending**: Newly created actions await approval
2. **Approved**: Action can be executed
3. **Rejected**: Action was rejected and cannot be executed
4. **Revoked**: Previously approved action was revoked
5. **Expired**: Action expired due to TTL (if configured)

See [Admin Commands](#custom-action-approval-admin) for approval workflow management.

## Add a notification service to an app

```shell
scottyctl --server <SERVER> --access-token <TOKEN> notify:add <APP> \
  --service-id <SERVICE_TYPE://SERVICE_ID/CHANNEL|PROJECT_ID/MR_ID>
```

This command will add a notification service to an app. That means scotty will
send a notification for every action on that app to the selected service. The
service needs to be configured on the server.

Currently there are three service types available:
  * `mattermost://SERVICE_ID/CHANNEL`: Send a message to a mattermost channel
  * `gitlab://SERVICE_ID/PROJECT_ID/MR_ID`: Add a comment to a gitlab merge request
  * `webhook://SERVICE_ID`: Send a webhook to a configured URL

## Remove a notification service from an app

```shell
scottyctl --server <SERVER> --access-token <TOKEN> notify:remove <APP> \
  --service-id <SERVICE_TYPE://SERVICE_ID/CHANNEL|PROJECT_ID/MR_ID>
```

This command will remove a notification service from an app. The format of
`SERVICE_ID` is the same as in the `notify:add` command.

## List all notification services of an app

```shell
scottyctl --server <SERVER> --access-token <TOKEN> app:info <APP>
```

For more info, see the help for [`app:info`](http://localhost:8080/cli.html#get-info-about-an-app).

## Authorization Management (Admin Commands)

These commands require `admin_read` or `admin_write` permissions. See the [Authorization documentation](authorization.html) for more details.

### Scopes Management

**List all scopes:**
```shell
scottyctl --server <SERVER> --access-token <TOKEN> admin:scopes:list
```

Lists all authorization scopes with their descriptions and creation timestamps.

**Create a new scope:**
```shell
scottyctl --server <SERVER> --access-token <TOKEN> admin:scopes:create <NAME> <DESCRIPTION>
```

Example:
```shell
scottyctl admin:scopes:create staging "Staging environment applications"
```

### Roles Management

**List all roles:**
```shell
scottyctl --server <SERVER> --access-token <TOKEN> admin:roles:list
```

Lists all roles with their descriptions and associated permissions.

**Create a new role:**
```shell
scottyctl --server <SERVER> --access-token <TOKEN> admin:roles:create <NAME> <DESCRIPTION> --permissions <PERMISSIONS>
```

Permissions should be comma-separated. Use `*` for all permissions.

Example:
```shell
# Create a developer role with specific permissions
scottyctl admin:roles:create developer "Developer access" --permissions view,manage,shell,logs,create

# Create an admin role with all permissions
scottyctl admin:roles:create admin "Full access" --permissions "*"
```

**Update a role:**
```shell
scottyctl admin:roles:update <NAME> [--description <DESCRIPTION>] [--permissions <PERMISSIONS>]
```

Give at least one of `--description` and `--permissions`. New permissions replace the current ones and take effect at once for everyone holding the role. The server refuses a change that would remove your own `admin_write`.

**Delete a role:**
```shell
scottyctl admin:roles:delete <NAME>
```

The server refuses to delete a role that an assignment still uses and names those users; remove the assignments first.

Example:
```shell
scottyctl admin:roles:update developer --permissions view,manage,logs
scottyctl admin:roles:update developer --description "Developer access without shell"
scottyctl admin:roles:delete auditor
```

### Assignments Management

**List all user assignments:**
```shell
scottyctl --server <SERVER> --access-token <TOKEN> admin:assignments:list
```

Lists all user-to-role assignments with their assigned scopes.

**Create a new assignment:**
```shell
scottyctl --server <SERVER> --access-token <TOKEN> admin:assignments:create <USER> <ROLE> --scopes <SCOPES>
```

Scopes should be comma-separated. Use `*` for all scopes.

Examples:
```shell
# Assign user to developer role in staging scope
scottyctl admin:assignments:create alice@example.com developer --scopes staging

# Assign bearer token to admin role across all scopes
scottyctl admin:assignments:create identifier:ci-bot admin --scopes "*"

# Assign user to multiple scopes
scottyctl admin:assignments:create bob@example.com operator --scopes staging,production
```

**Remove an assignment:**
```shell
scottyctl --server <SERVER> --access-token <TOKEN> admin:assignments:remove <USER> <ROLE> --scopes <SCOPES>
```

Example:
```shell
scottyctl admin:assignments:remove alice@example.com developer --scopes staging
```

### Permissions Management

**List all available permissions:**
```shell
scottyctl --server <SERVER> --access-token <TOKEN> admin:permissions:list
```

Lists all permissions that can be assigned to roles.

**Test permission for a user:**
```shell
scottyctl --server <SERVER> --access-token <TOKEN> admin:permissions:test <APP> <PERMISSION> [--user-id <USER>]
```

Tests whether a specific user has a particular permission on an app. If `--user-id` is not specified, tests the current user.

Example:
```shell
scottyctl admin:permissions:test my-app manage --user-id alice@example.com
```

**Get all permissions for a user:**
```shell
scottyctl --server <SERVER> --access-token <TOKEN> admin:permissions:user <USER>
```

Displays all effective permissions for a user across all scopes.

Example:
```shell
scottyctl admin:permissions:user alice@example.com
```

### Custom Action Approval (Admin) {#custom-action-approval-admin}

These commands require `action_approve` permission and are used to manage the approval workflow for custom actions.

**List pending actions:**
```shell
scottyctl --server <SERVER> --access-token <TOKEN> admin:actions:pending
```

Lists all custom actions awaiting approval across all apps.

**Get action details:**
```shell
scottyctl --server <SERVER> --access-token <TOKEN> admin:actions:get <APP> <ACTION>
```

Displays detailed information about a pending action for review.

Example:
```shell
scottyctl admin:actions:get my-app db:migrate
```

**Approve an action:**
```shell
scottyctl --server <SERVER> --access-token <TOKEN> admin:actions:approve <APP> <ACTION> [--comment <COMMENT>]
```

Approves a pending action, allowing it to be executed.

Example:
```shell
scottyctl admin:actions:approve my-app db:migrate --comment "Reviewed and approved for production"
```

**Reject an action:**
```shell
scottyctl --server <SERVER> --access-token <TOKEN> admin:actions:reject <APP> <ACTION> [--comment <COMMENT>]
```

Rejects a pending action. Rejected actions cannot be executed.

Example:
```shell
scottyctl admin:actions:reject my-app dangerous-action --comment "Security concern: command allows arbitrary file access"
```

**Revoke an action:**
```shell
scottyctl --server <SERVER> --access-token <TOKEN> admin:actions:revoke <APP> <ACTION> [--comment <COMMENT>]
```

Revokes a previously approved action. Use this when an action should no longer be available.

Example:
```shell
scottyctl admin:actions:revoke my-app old-migration --comment "Migration completed, no longer needed"
```

## Shell Completion

Generate shell completion scripts for bash, zsh, fish, or PowerShell:

```shell
scottyctl completion <SHELL>
```

Examples:
```shell
# Bash
scottyctl completion bash > /etc/bash_completion.d/scottyctl

# Zsh
scottyctl completion zsh > ~/.zsh/completion/_scottyctl

# Fish
scottyctl completion fish > ~/.config/fish/completions/scottyctl.fish

# PowerShell
scottyctl completion powershell > scottyctl.ps1
```

After installing the completion script, restart your shell or source the completion file.

## Web UI: Viewing Logs

In addition to the CLI, Scotty provides a web interface for viewing container logs in real-time.

### Accessing Service Logs

1. Navigate to the **Dashboard** at `/dashboard`

![Dashboard showing list of apps](assets/cli/dashboard.png)

2. Click on an application to view its details

![App detail page showing services](assets/cli/app-detail-page.png)

3. In the **Available Services** section, click on a service name (e.g., "nginx", "web")
4. The service detail page displays live-streaming logs

![Log viewer showing real-time container logs](assets/cli/log-viewer.png)

### Log Viewer Features

The web-based log viewer provides:

* **Real-time streaming**: Logs are streamed via WebSocket as they are generated
* **Line numbers**: Each log line is numbered for easy reference
* **Auto-scroll**: New log entries automatically scroll into view (can be toggled)
* **Timestamps**: Option to show/hide timestamps in log output
* **Line count**: Shows total number of log lines received
* **Streaming indicator**: Shows when actively streaming new logs
* **Service information**: The page shows service status, start time, and domain information

### Permission Requirements

To view logs in the web UI, you need the `logs` permission for the application's scope. If you don't have this permission, you'll be redirected to the application detail page.

See the [Authorization documentation](authorization.html) for details on configuring permissions.

## Security Best Practices

### Shell Access Security

The `app:shell` command provides direct access to running containers. Consider these security practices:

**Permission Management:**
* Grant `shell` permission only to users who require debugging access
* Use scope-based authorization to limit shell access to specific environments (e.g., staging only, not production)
* Regularly audit which users have shell access

**Operational Security:**
* Shell sessions run as the container's default user (often root)
* Commands executed via shell are not logged by Scotty—consider container-level audit logging if needed
* Shell access bypasses application-level authentication

**Container Isolation:**
* Shell sessions are isolated to the specific container
* Users cannot access other containers or the host system directly
* Network access from within the container follows the container's network configuration

### Logs Access Security

**Permission Management:**
* The `logs` permission grants access to all log output from a service
* Logs may contain sensitive information (API keys, user data, error details)
* Consider the sensitivity of log content when granting access

**Data Considerations:**
* Historical logs depend on Docker's log retention
* Logs are transmitted over WebSocket connections (encrypted if using HTTPS)

## Troubleshooting

### Common Issues

#### WebSocket Connection Failures

**Symptoms:** Logs not streaming, shell not connecting, "WebSocket error" messages

**Solutions:**
1. Verify the Scotty server is running and accessible
2. Check that your network allows WebSocket connections (some proxies block them)
3. Ensure you're using the correct protocol (`wss://` for HTTPS, `ws://` for HTTP)
4. Check browser console for specific error messages

```shell
# Test basic connectivity
curl -v https://your-scotty-server/api/health
```

#### Permission Denied Errors

**Symptoms:** "Permission denied" or "Forbidden" when accessing logs or shell

**Solutions:**
1. Verify your authentication is valid:
   ```shell
   scottyctl auth:status
   ```
2. Check your assigned permissions:
   ```shell
   scottyctl admin:permissions:user your@email.com
   ```
3. Ensure you have the correct permission (`logs` or `shell`) for the app's scope
4. Contact your administrator to request the necessary permissions

#### Log Stream Not Starting

**Symptoms:** Log viewer shows loading state but no logs appear

**Solutions:**
1. Verify the service is running:
   ```shell
   scottyctl app:info <APP>
   ```
2. Check that the container is producing logs:
   ```shell
   scottyctl app:logs <APP> <SERVICE> --lines 10
   ```
3. Ensure you have the `logs` permission for the application
4. Try refreshing the page to re-establish the WebSocket connection

#### Shell Session Issues

**Symptoms:** Shell connects but commands don't work, or session terminates unexpectedly

**Solutions:**
1. Verify the container has the required shell:
   ```shell
   # Try a different shell if /bin/bash is not available
   scottyctl app:shell <APP> <SERVICE> --shell /bin/sh
   ```
2. Check if the container is healthy and running:
   ```shell
   scottyctl app:info <APP>
   ```
3. For Alpine-based images, use `/bin/sh` instead of `/bin/bash`
4. If the session terminates, check container logs for crash information

#### Shell Exit Codes

When using `--command`, the exit code is passed through:

```shell
# Check if a file exists (exit 0 = exists, exit 1 = not found)
scottyctl app:shell my-app web --command "test -f /app/config.yml"
echo $status  # Fish shell
echo $?       # Bash/Zsh
```

### Getting Help

If you encounter issues not covered here:

1. Check the server logs for error details
2. Enable debug logging: `RUST_LOG=debug scottyctl ...`
3. Verify your scottyctl version matches the server version
4. Report issues at the project repository
