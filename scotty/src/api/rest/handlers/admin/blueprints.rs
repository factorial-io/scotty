//! Uploading and reviewing blueprints (`blueprint_manage`, `blueprint_approve`).

use axum::{
    extract::{Path, State},
    response::IntoResponse,
    Extension, Json,
};
use scotty_core::apps::file_list::{File, FileList};
use scotty_core::authorization::Permission;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    api::{error::AppError, middleware::authorization::AuthorizationContext},
    app_state::SharedAppState,
    services::{
        apps::decode_files,
        authorization::decision::Target,
        blueprint_store::{BlueprintMeta, BlueprintStore, Review, UploadStatus, VersionKind},
        AuthorizationService,
    },
};

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UploadBlueprintRequest {
    /// `blueprint.yaml`, the compose file and further template files.
    pub files: FileList,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UploadedBlueprintInfo {
    pub name: String,
    pub status: UploadStatus,
    #[serde(flatten)]
    pub meta: BlueprintMeta,
    /// Apps, running or stopped, created from this blueprint.
    pub used_by: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UploadedBlueprintList {
    pub blueprints: Vec<UploadedBlueprintInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UploadedBlueprintDetails {
    #[serde(flatten)]
    pub info: UploadedBlueprintInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_files: Option<Vec<File>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_files: Option<Vec<File>>,
}

fn store(state: &SharedAppState) -> Result<&BlueprintStore, AppError> {
    state
        .blueprints
        .store()
        .ok_or_else(|| AppError::InternalServerError("blueprint uploads are not configured".into()))
}

fn user_id(auth: &AuthorizationContext) -> String {
    AuthorizationService::get_user_id_for_authorization(&auth.user)
}

/// Apps directly below `root` whose `.scotty.yml` names blueprint `name`.
fn apps_on_disk_using(root: &str, name: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return vec![];
    };
    entries
        .flatten()
        .filter(|e| {
            scotty_core::apps::app_data::AppSettings::from_file(&e.path().join(".scotty.yml"))
                .ok()
                .flatten()
                .is_some_and(|s| s.app_blueprint.as_deref() == Some(name))
        })
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect()
}

async fn used_by(state: &SharedAppState, name: &str) -> Vec<String> {
    let mut apps: Vec<String> = state
        .apps
        .get_apps()
        .await
        .apps
        .into_iter()
        .filter(|app| {
            app.settings
                .as_ref()
                .and_then(|s| s.app_blueprint.as_deref())
                == Some(name)
        })
        .map(|app| app.name)
        .collect();
    apps.sort();
    apps
}

async fn info(state: &SharedAppState, name: &str, meta: BlueprintMeta) -> UploadedBlueprintInfo {
    UploadedBlueprintInfo {
        name: name.to_string(),
        status: meta.status(),
        meta,
        used_by: used_by(state, name).await,
    }
}

/// Listing and reading need either blueprint permission.
fn require_manage_or_approve(state: &SharedAppState, user: &str) -> Result<(), AppError> {
    let allowed = [Permission::BlueprintManage, Permission::BlueprintApprove]
        .into_iter()
        .any(|p| {
            state
                .auth_service
                .decide(user, p.into(), Target::Global)
                .is_allowed()
        });
    if allowed {
        Ok(())
    } else {
        Err(AppError::ScopeAccessDenied(
            "user lacks blueprint_manage or blueprint_approve permission".into(),
        ))
    }
}

/// Upload a blueprint version
#[utoipa::path(
    post,
    path = "/api/v1/authenticated/admin/blueprints/{name}",
    request_body = UploadBlueprintRequest,
    responses(
        (status = 200, description = "Stored; `status` says whether it waits for approval", body = UploadedBlueprintInfo),
        (status = 400, description = "Invalid name or files, a built-in name, or a denied compose setting"),
        (status = 401, description = "Access token is missing or invalid"),
        (status = 403, description = "Insufficient permissions"),
    ),
    security(("bearerAuth" = []))
)]
pub async fn upload_blueprint_handler(
    State(state): State<SharedAppState>,
    Path(name): Path<String>,
    Extension(auth): Extension<AuthorizationContext>,
    Json(payload): Json<UploadBlueprintRequest>,
) -> Result<impl IntoResponse, AppError> {
    if state.blueprints.is_builtin(&name) {
        return Err(AppError::BadRequest(format!(
            "{name} is a built-in blueprint and cannot be replaced by an upload"
        )));
    }
    let files = decode_files(&payload.files, state.settings.api.create_app_max_size)?;
    let store = store(&state)?;
    store.upload(&name, &files, &user_id(&auth))?;
    state.blueprints.reload();
    let meta = store.get(&name)?;
    Ok(Json(info(&state, &name, meta).await))
}

/// List uploaded blueprints
#[utoipa::path(
    get,
    path = "/api/v1/authenticated/admin/blueprints",
    responses(
        (status = 200, description = "Uploaded blueprints", body = UploadedBlueprintList),
        (status = 401, description = "Access token is missing or invalid"),
        (status = 403, description = "Insufficient permissions"),
    ),
    security(("bearerAuth" = []))
)]
pub async fn list_uploaded_blueprints_handler(
    State(state): State<SharedAppState>,
    Extension(auth): Extension<AuthorizationContext>,
) -> Result<impl IntoResponse, AppError> {
    require_manage_or_approve(&state, &user_id(&auth))?;
    let mut blueprints = vec![];
    for (name, meta) in store(&state)?.list() {
        blueprints.push(info(&state, &name, meta).await);
    }
    Ok(Json(UploadedBlueprintList { blueprints }))
}

/// Get an uploaded blueprint with the files of its versions
#[utoipa::path(
    get,
    path = "/api/v1/authenticated/admin/blueprints/{name}",
    responses(
        (status = 200, description = "The blueprint and its files", body = UploadedBlueprintDetails),
        (status = 401, description = "Access token is missing or invalid"),
        (status = 403, description = "Insufficient permissions"),
        (status = 404, description = "No uploaded blueprint of that name"),
    ),
    security(("bearerAuth" = []))
)]
pub async fn get_uploaded_blueprint_handler(
    State(state): State<SharedAppState>,
    Path(name): Path<String>,
    Extension(auth): Extension<AuthorizationContext>,
) -> Result<impl IntoResponse, AppError> {
    require_manage_or_approve(&state, &user_id(&auth))?;
    let store = store(&state)?;
    let meta = store.get(&name)?;
    let approved_files = store.files(&name, VersionKind::Approved).ok();
    let pending_files = store.files(&name, VersionKind::Pending).ok();
    Ok(Json(UploadedBlueprintDetails {
        info: info(&state, &name, meta).await,
        approved_files,
        pending_files,
    }))
}

/// A review of an uploaded blueprint. Approve and reject must name the
/// pending version's `digest`, so a version replaced after it was read is
/// not approved; revoke ignores it.
#[derive(Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct BlueprintReviewRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

async fn review(
    state: SharedAppState,
    name: String,
    auth: AuthorizationContext,
    payload: BlueprintReviewRequest,
    review: Review,
) -> Result<Json<UploadedBlueprintInfo>, AppError> {
    let meta = store(&state)?.review(
        &name,
        review,
        &user_id(&auth),
        payload.comment,
        payload.version.as_deref(),
    )?;
    state.blueprints.reload();
    Ok(Json(info(&state, &name, meta).await))
}

/// Approve the pending version of an uploaded blueprint
#[utoipa::path(
    post,
    path = "/api/v1/authenticated/admin/blueprints/{name}/approve",
    request_body = BlueprintReviewRequest,
    responses(
        (status = 200, description = "Approved", body = UploadedBlueprintInfo),
        (status = 400, description = "No pending version"),
        (status = 403, description = "Insufficient permissions, or the caller uploaded this version"),
        (status = 404, description = "No uploaded blueprint of that name"),
    ),
    security(("bearerAuth" = []))
)]
pub async fn approve_blueprint_handler(
    State(state): State<SharedAppState>,
    Path(name): Path<String>,
    Extension(auth): Extension<AuthorizationContext>,
    Json(payload): Json<BlueprintReviewRequest>,
) -> Result<impl IntoResponse, AppError> {
    review(state, name, auth, payload, Review::Approve).await
}

/// Reject the pending version of an uploaded blueprint
#[utoipa::path(
    post,
    path = "/api/v1/authenticated/admin/blueprints/{name}/reject",
    request_body = BlueprintReviewRequest,
    responses(
        (status = 200, description = "Rejected", body = UploadedBlueprintInfo),
        (status = 400, description = "No pending version"),
        (status = 403, description = "Insufficient permissions, or the caller uploaded this version"),
        (status = 404, description = "No uploaded blueprint of that name"),
    ),
    security(("bearerAuth" = []))
)]
pub async fn reject_blueprint_handler(
    State(state): State<SharedAppState>,
    Path(name): Path<String>,
    Extension(auth): Extension<AuthorizationContext>,
    Json(payload): Json<BlueprintReviewRequest>,
) -> Result<impl IntoResponse, AppError> {
    review(state, name, auth, payload, Review::Reject).await
}

/// Revoke the approved version of an uploaded blueprint
#[utoipa::path(
    post,
    path = "/api/v1/authenticated/admin/blueprints/{name}/revoke",
    request_body = BlueprintReviewRequest,
    responses(
        (status = 200, description = "Revoked; existing apps keep working", body = UploadedBlueprintInfo),
        (status = 400, description = "No approved version"),
        (status = 403, description = "Insufficient permissions"),
        (status = 404, description = "No uploaded blueprint of that name"),
    ),
    security(("bearerAuth" = []))
)]
pub async fn revoke_blueprint_handler(
    State(state): State<SharedAppState>,
    Path(name): Path<String>,
    Extension(auth): Extension<AuthorizationContext>,
    Json(payload): Json<BlueprintReviewRequest>,
) -> Result<impl IntoResponse, AppError> {
    review(state, name, auth, payload, Review::Revoke).await
}

/// Delete an uploaded blueprint that no app uses
#[utoipa::path(
    delete,
    path = "/api/v1/authenticated/admin/blueprints/{name}",
    responses(
        (status = 200, description = "Deleted", body = UploadedBlueprintInfo),
        (status = 400, description = "A built-in blueprint"),
        (status = 403, description = "Insufficient permissions"),
        (status = 404, description = "No uploaded blueprint of that name"),
        (status = 409, description = "Apps use the blueprint; the message lists them"),
    ),
    security(("bearerAuth" = []))
)]
pub async fn delete_blueprint_handler(
    State(state): State<SharedAppState>,
    Path(name): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    if state.blueprints.is_builtin(&name) {
        return Err(AppError::BadRequest(format!(
            "{name} is a built-in blueprint and cannot be deleted"
        )));
    }
    let store = store(&state)?;
    // No create can claim the blueprint while this is held.
    let _exclusive = state.blueprints.exclusive().await;
    if state.blueprints.claimed(&name) {
        return Err(AppError::Conflict(format!(
            "an app is being created from blueprint {name}; try again when it is done"
        )));
    }
    let meta = store.get(&name)?;
    let mut info = info(&state, &name, meta).await;
    // A finished create may not be in the app list yet; its settings are.
    for app in apps_on_disk_using(&state.settings.apps.root_folder, &name) {
        if !info.used_by.contains(&app) {
            info.used_by.push(app);
        }
    }
    if !info.used_by.is_empty() {
        return Err(AppError::Conflict(format!(
            "blueprint {name} is used by: {}",
            info.used_by.join(", ")
        )));
    }
    store.delete(&name)?;
    state.blueprints.reload();
    Ok(Json(info))
}
