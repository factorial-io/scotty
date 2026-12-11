# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project Overview

Scotty is a micro Platform-as-a-Service (PaaS) for managing Docker Compose-based applications:

- **scotty**: HTTP server (REST API + WebSocket) for managing Docker Compose apps
- **scottyctl**: CLI client for the scotty server
- **scotty-core**: Shared business logic (Docker operations, settings, tasks)
- **scotty-types**: Shared type definitions (TypeScript-compatible via ts-rs)
- **frontend**: SvelteKit web interface (tightly coupled with API, no backwards compatibility needed)
- **ts-generator**: Utility for generating TypeScript bindings from Rust types

## Development Commands

```bash
# Tests
cargo test                                              # Run all tests
cargo test test_name -- --nocapture                     # Specific test with output
RUST_LOG=debug cargo test test_name -p scotty -- --nocapture  # With debug logging

# Server (use .env file for SCOTTY__API__AUTH_MODE=dev etc.)
SCOTTY__API__AUTH_MODE=dev cargo run --bin scotty        # Dev mode (no auth)
RUST_LOG=info cargo run --bin scotty                     # With logging (oauth mode needs
                                                         # SCOTTY__API__JWT_SECRET in .env.local:
                                                         # openssl rand -base64 48)
cargo run --bin scotty -- config                         # View configuration

# scottyctl
cargo run --bin scottyctl -- <command>
cargo run --bin scottyctl -- --server http://localhost:21342 --access-token <token> app:list
# Or via env: SCOTTY_SERVER=http://localhost:21342 SCOTTY_ACCESS_TOKEN=<token>

# Frontend (uses bun, not npm)
cd frontend && bun install && bun run dev               # Development server
bun run build                                           # Production build
bun run check                                           # Type checking
bun run lint                                            # Prettier + ESLint (must pass before push)

# Prerequisites: start Traefik for local development
cd apps/traefik && docker compose up -d
```

## Architecture

### Scotty Server (`scotty/src/`)

**Entry Point**: `main.rs` — initializes AppState (settings, Docker client, task manager), sets up OpenTelemetry, spawns HTTP server and background tasks.

**Key Modules**:
- `api/router.rs`: Axum router with OpenAPI docs (utoipa)
- `api/rest/handlers/`: REST endpoints — `apps/` (create, list, run, actions, notifications), `admin/` (assignments, permissions, roles, scopes), `scopes/` (user-facing), `blueprints.rs`, `landing.rs` (Traefik fallback routing), `login.rs`, `tasks.rs`, `health.rs`, `info.rs`
- `api/websocket/`: Real-time features — `handlers/` (auth, logs, shell, tasks), `messaging.rs` (protocol), `client.rs` (connection mgmt)
- `api/auth_core.rs`: Core authentication logic
- `api/middleware/`: authorization
- `api/rate_limiting/`: Per-tier rate limiting
- `docker/steps/`: App lifecycle steps, run linearly via `run_operation` (no state machine) (create dir, save files, docker login, compose up, load balancer config, post actions, wait for containers, etc.)
- `docker/services/`: Long-running log streaming and shell sessions
- `docker/loadbalancer/`: Traefik/HAProxy config generation
- `onepassword/`: 1Password secrets — resolves `op://` URIs in app env vars (two-pass: 1Password lookup, then env var substitution)
- `oauth/`: OAuth 2.0 — device flow (CLI) and web flow (`/oauth/authorize`, `/api/oauth/callback`, `/oauth/exchange`)
- `services/authorization/`: RBAC (scopes, roles, permissions)
- `tasks/`: Task execution and output streaming
- `notification/`: Log, Webhook, Mattermost, GitLab notifications
- `static_files.rs`: Embedded frontend serving
- `metrics/`: Collectors for app list, HTTP requests, memory usage, Tokio runtime, etc.

**AppState** (shared via `Arc`): Settings, Docker client (Bollard), task manager, authorization service, metrics collectors.

### Authorization System

RBAC with one decision point. Config: `config/casbin/policy.yaml` (validated at load: undefined roles or scopes in assignments stop startup). Implementation: `scotty/src/services/authorization/` — `policy.rs` (compile, `grants_for`), `decision.rs` (`decide`), `service.rs` (snapshots, `require`). Enforce with `auth_service.require(user, action, target)` or `decide`; never evaluate permissions elsewhere. Tests: `scotty/tests/authorization_*_test.rs`.

**Permissions**: `view`, `manage`, `create`, `create:<blueprint>` (only that blueprint, no own compose), `destroy`, `shell`, `logs`, `admin_read`, `admin_write`, `action_read`, `action_write`, `action_manage`, `action_approve`, `blueprint_manage`, `blueprint_approve` (global; upload and review blueprints at runtime)

**Assignment matching** (union): a user holds everything from their exact email or identifier entry, their domain pattern (`@factorial.io`) and the wildcard (`*`); no entry hides another. Domain patterns match only that domain, not subdomains. Emails are case-insensitive, identifiers case-sensitive. An app in no scope and an assignment with `scopes: []` grant nothing.

```yaml
# config/casbin/policy.yaml
scopes:
  client-a: { description: "Client A Production" }
  qa: { description: "QA Environment" }
  default: { description: "Default" }
roles:
  admin: { permissions: ['*'], description: "Full access" }
  developer: { permissions: ['view', 'manage', 'create', 'shell', 'logs'], description: "Dev access" }
  viewer: { permissions: ['view'], description: "Read-only" }
assignments:
  stephan@factorial.io:                     # Exact match (adds to the domain entry)
    - { role: admin, scopes: ['*'] }
  '@factorial.io':                          # Domain match
    - { role: developer, scopes: ['client-a', 'qa'] }
  '*':                                      # Wildcard (always additive)
    - { role: viewer, scopes: ['default'] }
```

### scottyctl (`scottyctl/src/`)

**Commands** (colon-separated namespace):
- `app:` list, create, destroy, run, start, stop, rebuild, purge, adopt, info, action, logs, shell
- `admin:` scopes:\*, roles:\*, assignments:\*, permissions:\*
- `auth:` login, logout, status, refresh
- `blueprint:` list, info
- `admin:blueprints:` upload, list, get, approve, reject, revoke, delete
- `notify:` add, remove
- `completion`, `test`

**Global flags**: `--server`, `--access-token`, `--debug`, `--bypass-version-check`

**Preflight** (`preflight.rs`): Checks client/server version compatibility via `/api/v1/info` before running commands. Bypass with `--bypass-version-check`.

**File upload** (`app:create`): Files collected via `utils/files.rs:collect_files()`, gzip-compressed and base64-encoded. Supports `.scottyignore` (gitignore-style patterns via `ignore` crate). Auto-excludes `.DS_Store`, `.git/`.

**Auth**: OAuth device flow + bearer tokens via env vars or CLI args. Core logic in `auth/` (device flow, token storage, caching).

### Blueprints

Reusable app templates defining required/public services, port mappings, lifecycle actions (PostCreate, PostRun, PostRebuild), and custom actions per service. Available via `blueprint:list`/`blueprint:info` and `GET /api/v1/authenticated/blueprints`.

### Custom Actions

Custom actions allow users to define and execute arbitrary commands on app services. They support an approval workflow for security control.

#### Permission Model

Custom actions use four dedicated permissions:

| Permission | Description |
|------------|-------------|
| `action_read` | Execute read-only actions (no side effects) |
| `action_write` | Execute actions that modify state |
| `action_manage` | Create, list, and delete custom actions for apps in user's scope |
| `action_approve` | Approve/reject pending actions (admin-level) |

#### Action Status Workflow

Actions go through an approval workflow:

```
┌─────────┐     approve      ┌──────────┐
│ Pending │ ───────────────► │ Approved │ ◄─── Can be executed
└─────────┘                  └──────────┘
     │                            │
     │ reject                     │ revoke
     ▼                            ▼
┌──────────┐                ┌─────────┐
│ Rejected │                │ Revoked │
└──────────┘                └─────────┘

Actions carry an optional `expires_at` → Expired (no TTL setting exists; nothing sets it today)
```

Only **Approved** actions can be executed.

#### CLI Commands

**Creating a custom action:**
```bash
# Create an action that requires action_write permission
scottyctl action:create my-app deploy-db \
  --description "Run database migrations" \
  --permission action_write \
  --command "web:php artisan migrate" \
  --command "worker:php artisan queue:restart"

# Create a read-only action (action_read permission)
scottyctl action:create my-app check-status \
  --description "Check application health" \
  --permission action_read \
  --command "web:php artisan health:check"
```

**Listing actions:**
```bash
# List all custom actions for an app
scottyctl action:list my-app
```

**Getting action details:**
```bash
# View full details of an action
scottyctl action:get my-app deploy-db
```

**Running an action:**
```bash
# Execute an approved action
scottyctl app:action my-app deploy-db
```

**Deleting an action:**
```bash
# Remove a custom action
scottyctl action:delete my-app deploy-db
```

#### Admin Commands

Users with `action_approve` permission can manage the approval workflow:

```bash
# List all pending actions across all apps
scottyctl admin:actions:pending

# View details of a pending action
scottyctl admin:actions:get my-app deploy-db

# Approve an action (with optional comment)
scottyctl admin:actions:approve my-app deploy-db --comment "Reviewed and approved"

# Reject an action
scottyctl admin:actions:reject my-app deploy-db --comment "Security concern with command"

# Revoke a previously approved action
scottyctl admin:actions:revoke my-app deploy-db --comment "No longer needed"
```

#### Role Configuration

To grant custom action permissions, update `config/casbin/policy.yaml`:

```yaml
roles:
  # Developers can manage and execute actions
  developer:
    permissions: ['view', 'manage', 'action_read', 'action_write', 'action_manage']
    description: Developer with action management

  # Action approvers (security team)
  action_approver:
    permissions: ['view', 'action_approve']
    description: Can approve/reject custom actions

  # Full admin
  admin:
    permissions: ['*']
    description: Full access including action approval
```

#### API Endpoints

| Method | Endpoint | Permission | Description |
|--------|----------|------------|-------------|
| `POST` | `/api/v1/authenticated/apps/{app}/custom-actions` | `action_manage` | Create action |
| `GET` | `/api/v1/authenticated/apps/{app}/custom-actions` | `action_manage` | List actions |
| `GET` | `/api/v1/authenticated/apps/{app}/custom-actions/{name}` | `action_manage` | Get action details |
| `DELETE` | `/api/v1/authenticated/apps/{app}/custom-actions/{name}` | `action_manage` | Delete action |
| `POST` | `/api/v1/authenticated/apps/{app}/actions` | `action_read` or `action_write` | Execute action |
| `GET` | `/api/v1/authenticated/admin/actions/pending` | `action_approve` | List pending |
| `POST` | `/api/v1/authenticated/admin/actions/{app}/{name}/approve` | `action_approve` | Approve action |
| `POST` | `/api/v1/authenticated/admin/actions/{app}/{name}/reject` | `action_approve` | Reject action |
| `POST` | `/api/v1/authenticated/admin/actions/{app}/{name}/revoke` | `action_approve` | Revoke action |

#### Implementation Details

- **Data Model**: `scotty-core/src/settings/custom_action.rs`
- **API Handlers**: `scotty/src/api/rest/handlers/apps/custom_action*.rs`
- **CLI**: `scottyctl/src/commands/apps/actions.rs`, `scottyctl/src/commands/admin.rs`
- **Tests**: `scotty-core/src/settings/custom_action_tests.rs`

## Configuration

Settings loaded via `config` crate: 1) defaults in code, 2) config files (YAML/TOML), 3) env vars (prefix: `SCOTTY__`).

**Server env vars**: `SCOTTY__API__AUTH_MODE=dev` (disable auth), `SCOTTY__TELEMETRY=metrics,traces`, `SCOTTY__API__BEARER_TOKENS__<NAME>` (use env vars, not config files).

**scottyctl env vars**: `SCOTTY_SERVER` (default: `http://localhost:21342`), `SCOTTY_ACCESS_TOKEN`.

## Testing

Unit tests colocated with implementation. Integration tests in `scotty/tests/`. Uses `axum-test` for HTTP testing, `wiremock` for mocking external services.

## Observability

```bash
cd observability && docker compose up -d
```
Grafana: http://grafana.ddev.site (admin/admin) | Jaeger: http://jaeger.ddev.site | VictoriaMetrics: http://vm.ddev.site

## Release Process

Uses [release-please](https://github.com/googleapis/release-please) (PR-driven, fully in CI). Do not manually bump versions or edit changelogs.

- Write [conventional commits](https://www.conventionalcommits.org) (`feat:`, `fix:`, `feat!:`/`BREAKING CHANGE:` for majors). The commit type determines the version bump and the changelog section.
- On every push to `main`, the `release-please` workflow maintains a standing **release PR** that bumps the shared workspace version (`[workspace.package].version` in `Cargo.toml`) and regenerates `CHANGELOG.md`.
- **Merging that release PR** is the release: release-please creates the `vX.Y.Z` tag + GitHub Release, then the same workflow uploads `scottyctl` binaries, bumps the Homebrew tap, and publishes the versioned Docker image.

Config lives in `release-please-config.json` and `.release-please-manifest.json`. The pre-push hook via `cargo-husky` still enforces local quality checks.

## Project Management

- **Bugs** are GitHub issues (`gh issue create`).
- **New or changed app behavior** needs an **openspec** change. The specs are maintained in the maintainers' private project workspace, not in this repo; they must describe the app's behavior completely, so a behavior change without a spec change is incomplete.

## Git Rules

- Never delete `frontend/build/.gitkeep` from git
- No emojis in commit messages
- Use conventional commits
