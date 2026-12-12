use crate::api::basic_auth::CurrentUser;
use crate::services::AuthorizationService;
use crate::{
    api::error::AppError, app_state::SharedAppState,
    services::authorization::types::PermissionOrWildcard,
};
use axum::{
    extract::{Path, State},
    response::IntoResponse,
    Extension, Json,
};
use scotty_core::admin::{
    CreateRoleRequest, CreateRoleResponse, RoleInfo, RolesListResponse, SuccessResponse,
    UpdateRoleRequest,
};
use tracing::info;

#[utoipa::path(
    get,
    path = "/api/v1/authenticated/admin/roles",
    responses(
        (status = 200, response = inline(RolesListResponse)),
        (status = 401, description = "Access token is missing or invalid"),
        (status = 403, description = "Insufficient permissions - AdminRead required"),
    ),
    security(
        ("bearerAuth" = [])
    )
)]
pub async fn list_roles_handler(
    State(state): State<SharedAppState>,
    Extension(user): Extension<CurrentUser>,
) -> Result<impl IntoResponse, AppError> {
    let auth_service = &state.auth_service;

    info!("Admin listing roles for user: {}", user.email);

    // Get all roles from authorization service
    let roles = auth_service.list_roles().await;

    let roles_info: Vec<RoleInfo> = roles
        .into_iter()
        .map(|(name, config)| {
            let permissions: Vec<String> = config
                .permissions
                .into_iter()
                .map(|p| p.as_policy_string())
                .collect();

            RoleInfo {
                name,
                description: config.description,
                permissions,
            }
        })
        .collect();

    let response = RolesListResponse { roles: roles_info };

    Ok(Json(response))
}

#[utoipa::path(
    post,
    path = "/api/v1/authenticated/admin/roles",
    request_body = CreateRoleRequest,
    responses(
        (status = 200, response = inline(CreateRoleResponse)),
        (status = 400, description = "Invalid request data"),
        (status = 401, description = "Access token is missing or invalid"),
        (status = 403, description = "Insufficient permissions - AdminWrite required"),
        (status = 409, description = "Role already exists"),
    ),
    security(
        ("bearerAuth" = [])
    )
)]
pub async fn create_role_handler(
    State(state): State<SharedAppState>,
    Extension(user): Extension<CurrentUser>,
    Json(request): Json<CreateRoleRequest>,
) -> Result<impl IntoResponse, AppError> {
    let auth_service = &state.auth_service;

    info!(
        "Admin creating role '{}' for user: {}",
        request.name, user.email
    );

    if request.name.trim().is_empty() {
        return Err(AppError::BadRequest(
            "Role name cannot be empty".to_string(),
        ));
    }
    if request.description.trim().is_empty() {
        return Err(AppError::BadRequest(
            "Role description cannot be empty".to_string(),
        ));
    }
    if request.permissions.is_empty() {
        return Err(AppError::BadRequest(
            "Role must have at least one permission".to_string(),
        ));
    }

    let parsed_permissions = parse_permissions(&request.permissions)?;

    // A duplicate name is refused with 409; nothing changes on any error.
    auth_service
        .create_role(&request.name, parsed_permissions, &request.description)
        .await
        .inspect_err(|e| tracing::error!("Failed to create role '{}': {:#}", request.name, e))?;

    info!("Successfully created role '{}'", request.name);
    Ok(Json(CreateRoleResponse {
        success: true,
        message: format!("Role '{}' created successfully", request.name),
    }))
}

fn parse_permissions(permissions: &[String]) -> Result<Vec<PermissionOrWildcard>, AppError> {
    permissions
        .iter()
        .map(|p| {
            PermissionOrWildcard::parse(p)
                .ok_or_else(|| AppError::BadRequest(format!("Invalid permission: '{}'", p)))
        })
        .collect()
}

#[utoipa::path(
    patch,
    path = "/api/v1/authenticated/admin/roles/{name}",
    request_body = UpdateRoleRequest,
    params(("name" = String, Path, description = "Role name")),
    responses(
        (status = 200, response = inline(SuccessResponse)),
        (status = 400, description = "Invalid request data"),
        (status = 401, description = "Access token is missing or invalid"),
        (status = 403, description = "Insufficient permissions - AdminWrite required"),
        (status = 404, description = "Role does not exist"),
        (status = 409, description = "The change would remove the caller's admin_write"),
    ),
    security(
        ("bearerAuth" = [])
    )
)]
pub async fn update_role_handler(
    State(state): State<SharedAppState>,
    Extension(user): Extension<CurrentUser>,
    Path(name): Path<String>,
    Json(request): Json<UpdateRoleRequest>,
) -> Result<impl IntoResponse, AppError> {
    info!("Admin updating role '{}' for user: {}", name, user.email);

    if request.description.is_none() && request.permissions.is_none() {
        return Err(AppError::BadRequest(
            "Give a new description, new permissions, or both".to_string(),
        ));
    }
    if request
        .description
        .as_deref()
        .is_some_and(|d| d.trim().is_empty())
    {
        return Err(AppError::BadRequest(
            "Role description cannot be empty".to_string(),
        ));
    }
    let permissions = match &request.permissions {
        Some(p) if p.is_empty() => {
            return Err(AppError::BadRequest(
                "Role must have at least one permission".to_string(),
            ))
        }
        Some(p) => Some(parse_permissions(p)?),
        None => None,
    };

    let caller = AuthorizationService::get_user_id_for_authorization(&user);
    state
        .auth_service
        .update_role(&name, request.description.as_deref(), permissions, &caller)
        .await?;

    Ok(Json(SuccessResponse {
        success: true,
        message: format!("Role '{}' updated successfully", name),
    }))
}

#[utoipa::path(
    delete,
    path = "/api/v1/authenticated/admin/roles/{name}",
    params(("name" = String, Path, description = "Role name")),
    responses(
        (status = 200, response = inline(SuccessResponse)),
        (status = 401, description = "Access token is missing or invalid"),
        (status = 403, description = "Insufficient permissions - AdminWrite required"),
        (status = 404, description = "Role does not exist"),
        (status = 409, description = "Role is still assigned, or deleting it would remove the caller's admin_write"),
    ),
    security(
        ("bearerAuth" = [])
    )
)]
pub async fn delete_role_handler(
    State(state): State<SharedAppState>,
    Extension(user): Extension<CurrentUser>,
    Path(name): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    info!("Admin deleting role '{}' for user: {}", name, user.email);
    let caller = AuthorizationService::get_user_id_for_authorization(&user);
    state.auth_service.delete_role(&name, &caller).await?;
    Ok(Json(SuccessResponse {
        success: true,
        message: format!("Role '{}' deleted", name),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::authorization::{AuthorizationService, Permission};
    use tempfile::tempdir;

    async fn create_test_service() -> (AuthorizationService, tempfile::TempDir) {
        let temp_dir = tempdir().expect("Failed to create temp dir");
        let config_dir = temp_dir.path().to_str().unwrap();

        // Create empty policy.yaml
        let policy_content = r#"scopes:
  default:
    description: "Default scope"
    created_at: "2023-01-01T00:00:00Z"
roles:
  admin:
    description: "Admin role"
    permissions: ["*"]
assignments: {}
apps: {}"#;

        std::fs::write(format!("{}/policy.yaml", config_dir), policy_content)
            .expect("Failed to write policy.yaml");

        let service = AuthorizationService::new(config_dir)
            .await
            .expect("Failed to create service");
        (service, temp_dir)
    }

    #[tokio::test]
    async fn test_list_roles_with_test_service() {
        let (auth_service, _temp_dir) = create_test_service().await;

        let roles = auth_service.list_roles().await;

        // Test service should have at least the admin role
        assert!(!roles.is_empty());
        assert!(roles.iter().any(|(name, _)| name == "admin"));
    }

    #[tokio::test]
    async fn test_create_role_validation() {
        let (auth_service, _temp_dir) = create_test_service().await;

        // Test creating a valid role
        let permissions = vec![PermissionOrWildcard::Permission(Permission::View)];
        let result = auth_service
            .create_role("test-role", permissions, "Test role")
            .await;
        assert!(result.is_ok());

        // Verify role was created
        let roles = auth_service.list_roles().await;
        assert!(roles.iter().any(|(name, _)| name == "test-role"));
    }

    #[tokio::test]
    async fn role_update_takes_effect_at_once() {
        let (auth_service, _temp_dir) = create_test_service().await;
        auth_service
            .create_role(
                "developer",
                vec![
                    PermissionOrWildcard::Permission(Permission::View),
                    PermissionOrWildcard::Permission(Permission::Manage),
                ],
                "Dev",
            )
            .await
            .unwrap();
        auth_service
            .assign_user_role("dev@example.com", "developer", vec!["default".into()])
            .await
            .unwrap();
        auth_service
            .assign_user_role("root@example.com", "admin", vec!["*".into()])
            .await
            .unwrap();
        let scopes = ["default".to_string()];
        assert!(
            auth_service
                .check_permission_in_scopes("dev@example.com", &scopes, &Permission::Manage)
                .await
        );

        auth_service
            .update_role(
                "developer",
                None,
                Some(vec![PermissionOrWildcard::Permission(Permission::View)]),
                "root@example.com",
            )
            .await
            .unwrap();
        assert!(
            !auth_service
                .check_permission_in_scopes("dev@example.com", &scopes, &Permission::Manage)
                .await
        );
        assert!(
            auth_service
                .check_permission_in_scopes("dev@example.com", &scopes, &Permission::View)
                .await
        );
    }

    #[test]
    fn test_permission_parsing() {
        assert_eq!(Permission::from_str("view"), Some(Permission::View));
        assert_eq!(
            Permission::from_str("admin_read"),
            Some(Permission::AdminRead)
        );
        assert_eq!(
            Permission::from_str("admin_write"),
            Some(Permission::AdminWrite)
        );
        assert_eq!(Permission::from_str("invalid"), None);
    }
}
