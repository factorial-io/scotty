use anyhow::Context;
use owo_colors::OwoColorize;
use serde_json::json;
use tabled::{builder::Builder, settings::Style};

use crate::{
    api::{delete, get, patch, post, with_busy_wait},
    cli::{
        AdminActionGetCommand, AdminActionReviewCommand, AdminBlueprintDeleteCommand,
        AdminBlueprintGetCommand, AdminBlueprintReviewCommand, AdminBlueprintUploadCommand,
        AdminRoleDeleteCommand, AdminRoleUpdateCommand,
    },
    context::AppContext,
    utils::{files::collect_files, ui::Ui},
};
use base64::{prelude::BASE64_STANDARD, Engine};
use flate2::{write::GzEncoder, Compression};
use scotty_core::admin::{
    CreateAssignmentRequest, CreateRoleRequest, CreateScopeRequest, GetUserPermissionsRequest,
    RemoveAssignmentRequest, SuccessResponse, TestPermissionRequest, UpdateRoleRequest,
};
use scotty_core::settings::custom_action::CustomAction;
use std::io::Write;

/// Helper function to handle success responses from admin API calls
fn handle_success_response(
    ui: &Ui,
    result: serde_json::Value,
    success_message: String,
    error_prefix: &str,
) -> anyhow::Result<()> {
    let response: SuccessResponse = serde_json::from_value(result)?;
    if response.success {
        ui.success(success_message);
        Ok(())
    } else {
        Err(anyhow::anyhow!("{}: {}", error_prefix, response.message))
    }
}

/// Handle the response of an action review (approve/reject/revoke).
///
/// The server answers a successful review with 200 and the updated
/// `CustomAction`; non-2xx responses already surface as errors from `post`.
fn handle_review_response(
    ui: &Ui,
    result: serde_json::Value,
    success_message: String,
) -> anyhow::Result<()> {
    let action: CustomAction =
        serde_json::from_value(result).context("Failed to parse the updated custom action")?;
    ui.success(review_success_line(&success_message, &action));
    Ok(())
}

/// Format the success line shown after a review: the message plus the
/// status the server reports for the updated action.
fn review_success_line(success_message: &str, action: &CustomAction) -> String {
    format!("{success_message} Status: {}", action.status)
}

// Scopes Management
pub async fn list_scopes(context: &AppContext) -> anyhow::Result<()> {
    let ui = context.ui();
    ui.new_status_line(format!(
        "Getting list of authorization scopes from {} ...",
        context.server().server
    ));
    ui.run(async || {
        let result = get(context.server(), "admin/scopes").await?;

        let response: serde_json::Value = result;
        let scopes = response["scopes"]
            .as_array()
            .context("Failed to parse scopes list")?;

        if scopes.is_empty() {
            return Ok("No scopes found.".to_string());
        }

        let mut builder = Builder::default();
        builder.push_record(vec!["Name", "Description", "Created At"]);

        for scope in scopes {
            builder.push_record(vec![
                scope["name"].as_str().unwrap_or(""),
                scope["description"].as_str().unwrap_or(""),
                scope["created_at"].as_str().unwrap_or(""),
            ]);
        }

        let mut table = builder.build();
        table.with(Style::rounded());
        ui.success("Scopes retrieved successfully!");
        Ok(table.to_string())
    })
    .await
}

pub async fn create_scope(context: &AppContext, cmd: &CreateScopeRequest) -> anyhow::Result<()> {
    let ui = context.ui();
    ui.new_status_line(format!(
        "Creating scope '{}' on {} ...",
        cmd.name.bright_blue(),
        context.server().server
    ));

    let payload = json!({
        "name": cmd.name,
        "description": cmd.description
    });

    let result = post(context.server(), "admin/scopes", payload).await?;

    handle_success_response(
        ui,
        result,
        format!("Scope '{}' created successfully.", cmd.name.bright_green()),
        "Failed to create scope",
    )
}

// Roles Management
pub async fn list_roles(context: &AppContext) -> anyhow::Result<()> {
    let ui = context.ui();
    ui.new_status_line(format!(
        "Getting list of authorization roles from {} ...",
        context.server().server
    ));
    ui.run(async || {
        let result = get(context.server(), "admin/roles").await?;

        let response: serde_json::Value = result;
        let roles = response["roles"]
            .as_array()
            .context("Failed to parse roles list")?;

        if roles.is_empty() {
            return Ok("No roles found.".to_string());
        }

        let mut builder = Builder::default();
        builder.push_record(vec!["Name", "Description", "Permissions"]);

        for role in roles {
            let permissions = role["permissions"]
                .as_array()
                .map(|p| {
                    p.iter()
                        .map(|v| v.as_str().unwrap_or(""))
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();

            builder.push_record(vec![
                role["name"].as_str().unwrap_or(""),
                role["description"].as_str().unwrap_or(""),
                &permissions,
            ]);
        }

        let mut table = builder.build();
        table.with(Style::rounded());
        ui.success("Roles retrieved successfully!");
        Ok(table.to_string())
    })
    .await
}

pub async fn create_role(context: &AppContext, cmd: &CreateRoleRequest) -> anyhow::Result<()> {
    let ui = context.ui();
    ui.new_status_line(format!(
        "Creating role '{}' on {} ...",
        cmd.name.bright_blue(),
        context.server().server
    ));

    let payload = json!({
        "name": cmd.name,
        "description": cmd.description,
        "permissions": cmd.permissions
    });

    let result = post(context.server(), "admin/roles", payload).await?;

    handle_success_response(
        ui,
        result,
        format!("Role '{}' created successfully.", cmd.name.bright_green()),
        "Failed to create role",
    )
}

/// Role names may contain `/`, `?` or spaces; keep them one path segment.
fn role_path(name: &str) -> String {
    format!("admin/roles/{}", urlencoding::encode(name))
}

pub async fn update_role(context: &AppContext, cmd: &AdminRoleUpdateCommand) -> anyhow::Result<()> {
    let ui = context.ui();
    ui.new_status_line(format!(
        "Updating role '{}' on {} ...",
        cmd.name.bright_blue(),
        context.server().server
    ));

    let payload = serde_json::to_value(UpdateRoleRequest {
        description: cmd.description.clone(),
        permissions: cmd.permissions.clone(),
    })?;
    let result = patch(context.server(), &role_path(&cmd.name), payload).await?;

    handle_success_response(
        ui,
        result,
        format!("Role '{}' updated successfully.", cmd.name.bright_green()),
        "Failed to update role",
    )
}

pub async fn delete_role(context: &AppContext, cmd: &AdminRoleDeleteCommand) -> anyhow::Result<()> {
    let ui = context.ui();
    ui.new_status_line(format!(
        "Deleting role '{}' on {} ...",
        cmd.name.bright_blue(),
        context.server().server
    ));

    let result = delete(context.server(), &role_path(&cmd.name), None).await?;

    handle_success_response(
        ui,
        result,
        format!("Role '{}' deleted.", cmd.name.bright_green()),
        "Failed to delete role",
    )
}

// Assignments Management
pub async fn list_assignments(context: &AppContext) -> anyhow::Result<()> {
    let ui = context.ui();
    ui.new_status_line(format!(
        "Getting list of user assignments from {} ...",
        context.server().server
    ));
    ui.run(async || {
        let result = get(context.server(), "admin/assignments").await?;

        let response: serde_json::Value = result;
        let assignments_list = response["assignments"]
            .as_array()
            .context("Failed to parse assignments list")?;

        if assignments_list.is_empty() {
            return Ok("No assignments found.".to_string());
        }

        let mut builder = Builder::default();
        builder.push_record(vec!["User ID", "Role", "Scopes"]);

        for assignment_info in assignments_list {
            let user_id = assignment_info["user_id"].as_str().unwrap_or("");
            if let Some(assignments_array) = assignment_info["assignments"].as_array() {
                for assignment in assignments_array {
                    let scopes = assignment["scopes"]
                        .as_array()
                        .map(|s| {
                            s.iter()
                                .map(|v| v.as_str().unwrap_or(""))
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();

                    builder.push_record(vec![
                        user_id,
                        assignment["role"].as_str().unwrap_or(""),
                        &scopes,
                    ]);
                }
            }
        }

        let mut table = builder.build();
        table.with(Style::rounded());
        ui.success("Assignments retrieved successfully!");
        Ok(table.to_string())
    })
    .await
}

pub async fn create_assignment(
    context: &AppContext,
    cmd: &CreateAssignmentRequest,
) -> anyhow::Result<()> {
    let ui = context.ui();
    ui.new_status_line(format!(
        "Creating assignment for user '{}' on {} ...",
        cmd.user_id.bright_blue(),
        context.server().server
    ));

    let payload = json!({
        "user_id": cmd.user_id,
        "role": cmd.role,
        "scopes": cmd.scopes
    });

    let result = post(context.server(), "admin/assignments", payload).await?;

    handle_success_response(
        ui,
        result,
        format!(
            "Assignment for user '{}' created successfully.",
            cmd.user_id.bright_green()
        ),
        "Failed to create assignment",
    )
}

pub async fn remove_assignment(
    context: &AppContext,
    cmd: &RemoveAssignmentRequest,
) -> anyhow::Result<()> {
    let ui = context.ui();
    ui.new_status_line(format!(
        "Removing assignment for user '{}' on {} ...",
        cmd.user_id.bright_blue(),
        context.server().server
    ));

    let payload = json!({
        "user_id": cmd.user_id,
        "role": cmd.role,
        "scopes": cmd.scopes
    });

    let result = delete(context.server(), "admin/assignments", Some(payload)).await?;

    handle_success_response(
        ui,
        result,
        format!(
            "Assignment for user '{}' removed successfully.",
            cmd.user_id.bright_green()
        ),
        "Failed to remove assignment",
    )
}

// Permissions Management
pub async fn list_permissions(context: &AppContext) -> anyhow::Result<()> {
    let ui = context.ui();
    ui.new_status_line(format!(
        "Getting list of available permissions from {} ...",
        context.server().server
    ));
    ui.run(async || {
        let result = get(context.server(), "admin/permissions").await?;

        let response: serde_json::Value = result;
        let permissions = response["permissions"]
            .as_array()
            .context("Failed to parse permissions list")?;

        if permissions.is_empty() {
            return Ok("No permissions found.".to_string());
        }

        let mut output = String::from("Available permissions:\n");
        for permission in permissions {
            if let Some(perm_str) = permission.as_str() {
                output.push_str(&format!("  • {}\n", perm_str));
            }
        }
        ui.success("Permissions retrieved successfully!");
        Ok(output)
    })
    .await
}

pub async fn test_permission(
    context: &AppContext,
    cmd: &TestPermissionRequest,
) -> anyhow::Result<()> {
    let ui = context.ui();
    let default_user = "current user".to_string();
    let user_display = cmd.user_id.as_ref().unwrap_or(&default_user);
    ui.new_status_line(format!(
        "Testing permission '{}' for user '{}' on app '{}' ...",
        cmd.permission.bright_blue(),
        user_display.bright_blue(),
        cmd.app_name.bright_blue()
    ));

    let payload = json!({
        "user_id": cmd.user_id,
        "app_name": cmd.app_name,
        "permission": cmd.permission
    });

    let result = post(context.server(), "admin/permissions/test", payload).await?;

    let allowed = result["allowed"].as_bool().unwrap_or(false);

    if allowed {
        ui.success(format!(
            "User '{}' {} access '{}' permission on app '{}'",
            user_display.bright_green(),
            "HAS".bright_green(),
            cmd.permission.bright_blue(),
            cmd.app_name.bright_blue()
        ));
    } else {
        ui.failed(format!(
            "User '{}' {} access '{}' permission on app '{}'",
            user_display.bright_red(),
            "DOES NOT HAVE".bright_red(),
            cmd.permission.bright_blue(),
            cmd.app_name.bright_blue()
        ));
    }
    Ok(())
}

pub async fn get_user_permissions(
    context: &AppContext,
    cmd: &GetUserPermissionsRequest,
) -> anyhow::Result<()> {
    let ui = context.ui();
    ui.new_status_line(format!(
        "Getting permissions for user '{}' from {} ...",
        cmd.user_id.bright_blue(),
        context.server().server
    ));
    ui.run(async || {
        let endpoint = format!("admin/permissions/user/{}", cmd.user_id);
        let result = get(context.server(), &endpoint).await?;

        let response: serde_json::Value = result;
        let permissions = response["permissions"]
            .as_object()
            .context("Failed to parse user permissions")?;

        if permissions.is_empty() {
            return Ok(format!("No permissions found for user '{}'.", cmd.user_id));
        }

        let mut builder = Builder::default();
        builder.push_record(vec!["Scope", "Permissions"]);

        for (scope, perms) in permissions {
            let perms_str = if let Some(perms_array) = perms.as_array() {
                perms_array
                    .iter()
                    .map(|v| v.as_str().unwrap_or(""))
                    .collect::<Vec<_>>()
                    .join(", ")
            } else {
                String::new()
            };

            builder.push_record(vec![scope, &perms_str]);
        }

        let mut table = builder.build();
        table.with(Style::rounded());
        ui.success(format!(
            "Permissions for user '{}' retrieved successfully!",
            cmd.user_id.bright_blue()
        ));
        Ok(format!(
            "Permissions for user '{}':\n{}",
            cmd.user_id.bright_blue(),
            table
        ))
    })
    .await
}

// Custom Actions Admin Management

/// List all pending custom actions awaiting approval
pub async fn list_pending_actions(context: &AppContext) -> anyhow::Result<()> {
    let ui = context.ui();
    ui.new_status_line(format!(
        "Getting list of pending custom actions from {} ...",
        context.server().server
    ));
    ui.run(async || {
        let result = get(context.server(), "admin/actions/pending").await?;

        let response: serde_json::Value = result;
        let actions = response["pending_actions"]
            .as_array()
            .context("Failed to parse pending actions list")?;

        if actions.is_empty() {
            return Ok("No pending custom actions found.".to_string());
        }

        let mut builder = Builder::default();
        builder.push_record(vec![
            "App",
            "Action",
            "Description",
            "Created By",
            "Created At",
        ]);

        for entry in actions {
            // Each entry is a PendingActionInfo: { app_name, action: CustomAction }
            let action = &entry["action"];
            builder.push_record(vec![
                entry["app_name"].as_str().unwrap_or(""),
                action["name"].as_str().unwrap_or(""),
                action["description"].as_str().unwrap_or(""),
                action["created_by"].as_str().unwrap_or(""),
                action["created_at"].as_str().unwrap_or(""),
            ]);
        }

        let mut table = builder.build();
        table.with(Style::rounded());
        ui.success("Pending actions retrieved successfully!");
        Ok(table.to_string())
    })
    .await
}

/// Get details of a pending custom action
pub async fn get_action_details(
    context: &AppContext,
    cmd: &AdminActionGetCommand,
) -> anyhow::Result<()> {
    let ui = context.ui();
    ui.new_status_line(format!(
        "Getting action '{}' for app '{}' ...",
        cmd.action_name.bright_blue(),
        cmd.app_name.bright_blue()
    ));
    ui.run(async || {
        let endpoint = format!("admin/actions/{}/{}", cmd.app_name, cmd.action_name);
        let result = get(context.server(), &endpoint).await?;

        let action: serde_json::Value = result;

        let mut output = format!(
            "Custom action '{}' for app '{}':\n\n",
            cmd.action_name.bright_blue(),
            cmd.app_name.bright_blue()
        );
        output += &crate::utils::formatting::format_custom_action_details(&action);

        ui.success("Action details retrieved successfully!");
        Ok(output)
    })
    .await
}

/// Approve a pending custom action
pub async fn approve_action(
    context: &AppContext,
    cmd: &AdminActionReviewCommand,
) -> anyhow::Result<()> {
    let ui = context.ui();
    ui.new_status_line(format!(
        "Approving action '{}' for app '{}' ...",
        cmd.action_name.bright_blue(),
        cmd.app_name.bright_blue()
    ));

    let payload = json!({
        "comment": cmd.comment
    });

    let endpoint = format!("admin/actions/{}/{}/approve", cmd.app_name, cmd.action_name);
    let result = with_busy_wait(context.server(), ui, &cmd.app_name, || async {
        post(context.server(), &endpoint, payload.clone()).await
    })
    .await?;

    handle_review_response(
        ui,
        result,
        format!(
            "Action '{}' for app '{}' has been approved.",
            cmd.action_name.bright_green(),
            cmd.app_name.bright_green()
        ),
    )
}

/// Reject a pending custom action
pub async fn reject_action(
    context: &AppContext,
    cmd: &AdminActionReviewCommand,
) -> anyhow::Result<()> {
    let ui = context.ui();
    ui.new_status_line(format!(
        "Rejecting action '{}' for app '{}' ...",
        cmd.action_name.bright_blue(),
        cmd.app_name.bright_blue()
    ));

    let payload = json!({
        "comment": cmd.comment
    });

    let endpoint = format!("admin/actions/{}/{}/reject", cmd.app_name, cmd.action_name);
    let result = with_busy_wait(context.server(), ui, &cmd.app_name, || async {
        post(context.server(), &endpoint, payload.clone()).await
    })
    .await?;

    handle_review_response(
        ui,
        result,
        format!(
            "Action '{}' for app '{}' has been rejected.",
            cmd.action_name.bright_red(),
            cmd.app_name.bright_blue()
        ),
    )
}

/// Revoke an approved custom action
pub async fn revoke_action(
    context: &AppContext,
    cmd: &AdminActionReviewCommand,
) -> anyhow::Result<()> {
    let ui = context.ui();
    ui.new_status_line(format!(
        "Revoking action '{}' for app '{}' ...",
        cmd.action_name.bright_blue(),
        cmd.app_name.bright_blue()
    ));

    let payload = json!({
        "comment": cmd.comment
    });

    let endpoint = format!("admin/actions/{}/{}/revoke", cmd.app_name, cmd.action_name);
    let result = with_busy_wait(context.server(), ui, &cmd.app_name, || async {
        post(context.server(), &endpoint, payload.clone()).await
    })
    .await?;

    handle_review_response(
        ui,
        result,
        format!(
            "Action '{}' for app '{}' has been revoked.",
            cmd.action_name.bright_yellow(),
            cmd.app_name.bright_blue()
        ),
    )
}

// Blueprint Upload Admin Management

/// Success line for an object response carrying `name` and `status`.
fn blueprint_status_line(verb: &str, result: &serde_json::Value, fallback_name: &str) -> String {
    format!(
        "Blueprint {} {verb}, status: {}",
        result["name"].as_str().unwrap_or(fallback_name),
        result["status"].as_str().unwrap_or("unknown")
    ) + if result["pending"].is_object() && result["status"] != "pending" {
        ", a new version waits for review"
    } else {
        ""
    }
}

/// Read `dir` into the upload body: gzip-compressed files, names relative to `dir`.
fn blueprint_upload_body(dir: &str) -> anyhow::Result<serde_json::Value> {
    let files = collect_files(std::path::Path::new(dir))?
        .files
        .into_iter()
        .map(|f| -> anyhow::Result<serde_json::Value> {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder
                .write_all(&f.content)
                .with_context(|| format!("Failed to compress file: {}", f.name))?;
            let compressed = encoder.finish()?;
            Ok(json!({
                "name": f.name.trim_start_matches("./"),
                "content": BASE64_STANDARD.encode(compressed),
                "compressed": true,
            }))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(json!({ "files": { "files": files } }))
}

/// Upload a blueprint from a local directory
pub async fn upload_blueprint(
    context: &AppContext,
    cmd: &AdminBlueprintUploadCommand,
) -> anyhow::Result<()> {
    let ui = context.ui();
    ui.new_status_line(format!(
        "Uploading blueprint '{}' from {} ...",
        cmd.name.bright_blue(),
        cmd.dir
    ));
    let body = blueprint_upload_body(&cmd.dir)?;
    let result = post(
        context.server(),
        &format!("admin/blueprints/{}", cmd.name),
        body,
    )
    .await?;
    ui.success(blueprint_status_line("uploaded", &result, &cmd.name));
    Ok(())
}

fn join_names(value: &serde_json::Value) -> String {
    value
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

/// One table row per blueprint: name, status, pending, uploaded by, reviewed by, used by.
fn blueprint_row(b: &serde_json::Value) -> Vec<String> {
    let s = |v: &serde_json::Value| v.as_str().unwrap_or("").to_string();
    let uploaded_by = if b["pending"].is_object() {
        s(&b["pending"]["uploaded_by"])
    } else {
        s(&b["approved"]["uploaded_by"])
    };
    vec![
        s(&b["name"]),
        s(&b["status"]),
        if b["pending"].is_object() {
            "yes"
        } else {
            "no"
        }
        .to_string(),
        uploaded_by,
        s(&b["approved"]["reviewed_by"]),
        join_names(&b["used_by"]),
    ]
}

/// List uploaded blueprints
pub async fn list_admin_blueprints(context: &AppContext) -> anyhow::Result<()> {
    let ui = context.ui();
    ui.new_status_line(format!(
        "Getting list of uploaded blueprints from {} ...",
        context.server().server
    ));
    ui.run(async || {
        let result = get(context.server(), "admin/blueprints").await?;
        let blueprints = result["blueprints"]
            .as_array()
            .context("Failed to parse blueprint list")?;
        if blueprints.is_empty() {
            return Ok("No uploaded blueprints found.".to_string());
        }
        let mut builder = Builder::default();
        builder.push_record(vec![
            "Name",
            "Status",
            "Pending",
            "Uploaded By",
            "Reviewed By",
            "Used By",
        ]);
        for b in blueprints {
            builder.push_record(blueprint_row(b));
        }
        let mut table = builder.build();
        table.with(Style::rounded());
        ui.success("Blueprints retrieved successfully!");
        Ok(table.to_string())
    })
    .await
}

/// Format the file names of one version, optionally with the content of every
/// file: a reviewer approves all of them.
fn format_blueprint_files(label: &str, files: &serde_json::Value, show: bool) -> String {
    let Some(files) = files.as_array() else {
        return String::new();
    };
    let mut out = format!("\n{label} files:\n");
    for f in files {
        let name = f["name"].as_str().unwrap_or("");
        out += &format!("  {name}\n");
    }
    if show {
        for f in files {
            let name = f["name"].as_str().unwrap_or("");
            let content = match BASE64_STANDARD.decode(f["content"].as_str().unwrap_or("")) {
                Ok(bytes) => String::from_utf8(bytes)
                    .unwrap_or_else(|e| format!("<binary, {} bytes>", e.as_bytes().len())),
                Err(e) => format!("<invalid base64: {e}>"),
            };
            out += &format!("\n--- {label}: {name} ---\n{content}\n");
        }
    }
    out
}

/// Show one uploaded blueprint
pub async fn get_admin_blueprint(
    context: &AppContext,
    cmd: &AdminBlueprintGetCommand,
) -> anyhow::Result<()> {
    let ui = context.ui();
    ui.new_status_line(format!(
        "Getting blueprint '{}' ...",
        cmd.name.bright_blue()
    ));
    ui.run(async || {
        let b = get(context.server(), &format!("admin/blueprints/{}", cmd.name)).await?;
        let row = blueprint_row(&b);
        let mut output = format!("Blueprint '{}':\n\n", cmd.name.bright_blue());
        for (label, value) in [
            ("Status:      ", &row[1]),
            ("Pending:     ", &row[2]),
            ("Uploaded By: ", &row[3]),
            ("Reviewed By: ", &row[4]),
            ("Used By:     ", &row[5]),
        ] {
            output += &format!("  {label}{value}\n");
        }
        if let Some(digest) = b["pending"]["digest"].as_str() {
            output += &format!("  Version:     {digest} (pass to approve/reject --version)\n");
        }
        output += &format_blueprint_files("Approved", &b["approved_files"], cmd.show_files);
        output += &format_blueprint_files("Pending", &b["pending_files"], cmd.show_files);
        ui.success("Blueprint retrieved successfully!");
        Ok(output)
    })
    .await
}

/// Approve, reject or revoke a blueprint (`op`: "approve" | "reject" | "revoke")
pub async fn review_blueprint(
    context: &AppContext,
    cmd: &AdminBlueprintReviewCommand,
    op: &str,
) -> anyhow::Result<()> {
    let ui = context.ui();
    ui.new_status_line(format!(
        "Reviewing blueprint '{}' ...",
        cmd.name.bright_blue()
    ));
    let result = post(
        context.server(),
        &format!("admin/blueprints/{}/{op}", cmd.name),
        json!({ "comment": cmd.comment, "version": cmd.version }),
    )
    .await?;
    ui.success(blueprint_status_line("reviewed", &result, &cmd.name));
    Ok(())
}

/// Delete an uploaded blueprint. A 409 means "in use" and is reported as-is, never retried.
pub async fn delete_blueprint(
    context: &AppContext,
    cmd: &AdminBlueprintDeleteCommand,
) -> anyhow::Result<()> {
    let ui = context.ui();
    ui.new_status_line(format!(
        "Deleting blueprint '{}' ...",
        cmd.name.bright_blue()
    ));
    delete(
        context.server(),
        &format!("admin/blueprints/{}", cmd.name),
        None,
    )
    .await?;
    ui.success(format!("Blueprint {} deleted.", cmd.name));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_path_keeps_the_name_in_one_segment() {
        assert_eq!(role_path("dev"), "admin/roles/dev");
        assert_eq!(role_path("ops/team a?b"), "admin/roles/ops%2Fteam%20a%3Fb");
    }
    use crate::context::ServerSettings;
    use scotty_core::authorization::Permission;
    use scotty_core::settings::custom_action::ActionStatus;
    use std::collections::HashMap;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// The body the server sends after a review: the updated `CustomAction`.
    fn reviewed_action(status: ActionStatus) -> serde_json::Value {
        let mut action = CustomAction::new(
            "deploy".into(),
            String::new(),
            HashMap::from([("web".into(), vec!["echo hi".into()])]),
            Permission::ActionWrite,
            "creator@example.com".into(),
        );
        let reviewer = "admin@example.com".to_string();
        match status {
            ActionStatus::Approved => action.approve(reviewer, Some("ok".into())),
            ActionStatus::Rejected => action.reject(reviewer, None),
            ActionStatus::Revoked => {
                action.approve(reviewer.clone(), None);
                action.revoke(reviewer, None);
            }
            other => unreachable!("reviewed_action does not support status {other:?}"),
        }
        serde_json::to_value(action).unwrap()
    }

    async fn mock_review(op: &str, response: ResponseTemplate) -> (MockServer, AppContext) {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/api/v1/authenticated/admin/actions/shop/deploy/{op}"
            )))
            .respond_with(response)
            .expect(1)
            .mount(&server)
            .await;
        let context = AppContext::new(ServerSettings {
            server: server.uri(),
            access_token: Some("t".into()),
            no_wait: true,
        });
        (server, context)
    }

    fn review_cmd() -> AdminActionReviewCommand {
        AdminActionReviewCommand {
            app_name: "shop".into(),
            action_name: "deploy".into(),
            comment: None,
        }
    }

    #[test]
    fn success_line_contains_the_reported_status() {
        for (status, expected) in [
            (ActionStatus::Approved, "Status: approved"),
            (ActionStatus::Rejected, "Status: rejected"),
            (ActionStatus::Revoked, "Status: revoked"),
        ] {
            let action: CustomAction = serde_json::from_value(reviewed_action(status)).unwrap();
            assert_eq!(
                review_success_line("Done.", &action),
                format!("Done. {expected}")
            );
        }
    }

    #[tokio::test]
    async fn approve_accepts_the_updated_custom_action() {
        let body = reviewed_action(ActionStatus::Approved);
        let (_server, context) =
            mock_review("approve", ResponseTemplate::new(200).set_body_json(body)).await;
        let result = approve_action(&context, &review_cmd()).await;
        assert!(result.is_ok(), "approve failed: {:?}", result.err());
    }

    #[tokio::test]
    async fn reject_accepts_the_updated_custom_action() {
        let body = reviewed_action(ActionStatus::Rejected);
        let (_server, context) =
            mock_review("reject", ResponseTemplate::new(200).set_body_json(body)).await;
        let result = reject_action(&context, &review_cmd()).await;
        assert!(result.is_ok(), "reject failed: {:?}", result.err());
    }

    #[tokio::test]
    async fn revoke_accepts_the_updated_custom_action() {
        let body = reviewed_action(ActionStatus::Revoked);
        let (_server, context) =
            mock_review("revoke", ResponseTemplate::new(200).set_body_json(body)).await;
        let result = revoke_action(&context, &review_cmd()).await;
        assert!(result.is_ok(), "revoke failed: {:?}", result.err());
    }

    #[tokio::test]
    async fn approve_reports_server_errors() {
        let (_server, context) = mock_review(
            "approve",
            ResponseTemplate::new(400).set_body_json(serde_json::json!({
                "error": true,
                "message": "Cannot approve action 'deploy': action is in 'approved' state, expected 'pending'"
            })),
        )
        .await;
        let err = approve_action(&context, &review_cmd()).await.unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("400"), "unexpected error: {msg}");
        assert!(
            msg.contains("action is in 'approved' state"),
            "server message not surfaced: {msg}"
        );
    }

    fn blueprint_context(server: &MockServer) -> AppContext {
        AppContext::new(ServerSettings {
            server: server.uri(),
            access_token: Some("t".into()),
            no_wait: false,
        })
    }

    #[tokio::test]
    async fn blueprint_upload_sends_compressed_relative_files() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(dir.path().join("blueprint.yaml"), "name: x").unwrap();
        std::fs::write(dir.path().join("docker-compose.yml"), "services: {}").unwrap();
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/authenticated/admin/blueprints/hugo-site"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"name": "hugo-site", "status": "pending"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let cmd = AdminBlueprintUploadCommand {
            name: "hugo-site".into(),
            dir: dir.path().to_str().unwrap().into(),
        };
        upload_blueprint(&blueprint_context(&server), &cmd)
            .await
            .unwrap();
        let req = &server.received_requests().await.unwrap()[0];
        let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
        let files = body["files"]["files"].as_array().unwrap();
        assert_eq!(files.len(), 2);
        assert!(files.iter().all(|f| f["compressed"] == true));
        assert!(files.iter().any(|f| f["name"] == "blueprint.yaml"));
    }

    #[tokio::test]
    async fn blueprint_review_posts_comment_and_reports_status() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(
                "/api/v1/authenticated/admin/blueprints/hugo-site/approve",
            ))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"name": "hugo-site", "status": "approved"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let cmd = AdminBlueprintReviewCommand {
            name: "hugo-site".into(),
            comment: Some("ok".into()),
            version: Some("abc".into()),
        };
        review_blueprint(&blueprint_context(&server), &cmd, "approve")
            .await
            .unwrap();
        let body: serde_json::Value =
            serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
        assert_eq!(body["comment"], "ok");
        assert_eq!(body["version"], "abc");
    }

    #[tokio::test]
    async fn blueprint_list_and_get_succeed() {
        let b = serde_json::json!({
            "name": "hugo-site", "status": "approved",
            "approved": {"uploaded_by": "a@x", "reviewed_by": "r@x"},
            "used_by": ["one", "two"],
            "approved_files": [{"name": "blueprint.yaml", "content": "bmFtZTogeA=="}]
        });
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/authenticated/admin/blueprints"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"blueprints": [b.clone()]})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/authenticated/admin/blueprints/hugo-site"))
            .respond_with(ResponseTemplate::new(200).set_body_json(b.clone()))
            .mount(&server)
            .await;
        let ctx = blueprint_context(&server);
        list_admin_blueprints(&ctx).await.unwrap();
        let cmd = AdminBlueprintGetCommand {
            name: "hugo-site".into(),
            show_files: true,
        };
        get_admin_blueprint(&ctx, &cmd).await.unwrap();
        assert_eq!(
            blueprint_row(&b),
            vec!["hugo-site", "approved", "no", "a@x", "r@x", "one, two"]
        );
        let out = format_blueprint_files("Approved", &b["approved_files"], true);
        assert!(out.contains("name: x"), "{out}");
    }

    #[tokio::test]
    async fn blueprint_delete_409_prints_server_error_without_retry() {
        let server = MockServer::start().await;
        Mock::given(method("DELETE"))
            .and(path("/api/v1/authenticated/admin/blueprints/hugo-site"))
            .respond_with(ResponseTemplate::new(409).set_body_json(
                serde_json::json!({"error": true, "message": "Blueprint 'hugo-site' is in use by 2 apps"}),
            ))
            .expect(1)
            .mount(&server)
            .await;
        let cmd = AdminBlueprintDeleteCommand {
            name: "hugo-site".into(),
        };
        let err = delete_blueprint(&blueprint_context(&server), &cmd)
            .await
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("409") && msg.contains("in use"), "{msg}");
    }
}
