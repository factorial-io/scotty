//! The single authorization decision: may a user perform an action on a
//! target? Every check and enforcement point goes through [`Grants::decide`].

use std::collections::HashMap;
use std::fmt;

use super::policy::{Grants, Policy, ScopeGrant};
use super::types::Permission;

/// App name -> the scopes the app belongs to.
pub type AppScopes = HashMap<String, Vec<String>>;

/// What the user wants to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action<'a> {
    Permission(Permission),
    /// Create an app from this blueprint: allowed by `create` or by
    /// `create:<blueprint>`.
    CreateFrom(&'a str),
}

impl From<Permission> for Action<'_> {
    fn from(permission: Permission) -> Self {
        Self::Permission(permission)
    }
}

impl<'a> Action<'a> {
    /// `create`, or creating from `blueprint` when the request qualifies for
    /// `create:<blueprint>`.
    pub fn create(blueprint: Option<&'a str>) -> Self {
        blueprint.map_or(Self::Permission(Permission::Create), Self::CreateFrom)
    }

    /// The refusal reason when the user lacks this action in the target's
    /// scopes.
    fn denial(self) -> DenyReason {
        match self {
            Self::Permission(p) => DenyReason::LacksPermission(p),
            Self::CreateFrom(bp) => DenyReason::LacksCreateFrom {
                blueprint: bp.to_string(),
            },
        }
    }
}

/// Where the action applies.
#[derive(Debug, Clone, Copy)]
pub enum Target<'a> {
    /// An app, through the scopes it belongs to. An app in no scope grants
    /// nothing.
    App(&'a str),
    /// At least one of these scopes (create, MCP scope targets).
    AnyOf(&'a [String]),
    /// Every one of these scopes, and at least one (replacing a multi-scope
    /// app).
    EveryOf(&'a [String]),
    /// Any scope the user holds (`admin_*`, cross-app operations).
    Global,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    /// Refused, with the reason to report.
    Deny(DenyReason),
}

/// Why [`Grants::decide`] refused. Its `Display` is the one wording every
/// enforcement point reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DenyReason {
    /// The app is unknown, or in none of the scopes the user holds anything
    /// in. One variant for both, so the reason does not reveal whether the
    /// app exists.
    NotFoundOrOutOfScope { app: String },
    /// The user holds a scope of the target, but not this permission there.
    LacksPermission(Permission),
    /// The user lacks `create` and `create:<blueprint>`.
    LacksCreateFrom { blueprint: String },
}

impl fmt::Display for DenyReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFoundOrOutOfScope { app } => {
                write!(f, "app `{app}` not found or not in any of your scopes")
            }
            Self::LacksPermission(p) => write!(f, "user lacks {} permission", p.as_str()),
            Self::LacksCreateFrom { blueprint } => {
                write!(f, "user lacks create permission (or create:{blueprint})")
            }
        }
    }
}

impl Decision {
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allow)
    }
}

impl ScopeGrant {
    pub fn allows(&self, action: Action<'_>) -> bool {
        match action {
            Action::Permission(p) => self.permissions.contains(p),
            Action::CreateFrom(bp) => {
                self.permissions.contains(Permission::Create) || self.blueprints.contains(bp)
            }
        }
    }
}

impl Grants {
    fn allows_in(&self, scope: &str, action: Action<'_>) -> bool {
        self.scopes().get(scope).is_some_and(|g| g.allows(action))
    }

    /// Decide `action` on `target` for the user these grants belong to.
    pub fn decide(&self, apps: &AppScopes, action: Action<'_>, target: Target<'_>) -> Decision {
        let allowed = match target {
            Target::App(app) => apps
                .get(app)
                .is_some_and(|scopes| scopes.iter().any(|s| self.allows_in(s, action))),
            Target::AnyOf(scopes) => scopes.iter().any(|s| self.allows_in(s, action)),
            Target::EveryOf(scopes) => {
                !scopes.is_empty() && scopes.iter().all(|s| self.allows_in(s, action))
            }
            Target::Global => self.scopes().values().any(|g| g.allows(action)),
        };
        if allowed {
            return Decision::Allow;
        }
        match target {
            // One wording for "unknown" and "in none of your scopes", so the
            // reason does not reveal whether the app exists.
            Target::App(app) if !self.holds_any(apps.get(app).map_or(&[], Vec::as_slice)) => {
                Decision::Deny(DenyReason::NotFoundOrOutOfScope {
                    app: app.to_string(),
                })
            }
            _ => Decision::Deny(action.denial()),
        }
    }
}

impl Policy {
    /// Decide `action` on `target` for `user`.
    pub fn decide(
        &self,
        apps: &AppScopes,
        user: &str,
        action: Action<'_>,
        target: Target<'_>,
    ) -> Decision {
        self.grants_for(user).decide(apps, action, target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::authorization::policy::tests::config;

    const POLICY: &str = r#"
scopes:
  alpha: { description: Alpha, created_at: 2024-01-01T00:00:00Z }
  beta: { description: Beta, created_at: 2024-01-01T00:00:00Z }
  gamma: { description: Gamma, created_at: 2024-01-01T00:00:00Z }
roles:
  dev: { permissions: [view, manage, create], description: list }
  viewer: { permissions: [view], description: view }
  publisher: { permissions: ['create:static-html'], description: blueprint }
assignments:
  ann@example.com:
    - { role: dev, scopes: [alpha] }
    - { role: viewer, scopes: [beta] }
  identifier:ci:
    - { role: publisher, scopes: [alpha] }
"#;

    const ANN: &str = "ann@example.com";
    const CI: &str = "identifier:ci";

    fn policy() -> Policy {
        Policy::compile(config(POLICY)).unwrap()
    }

    fn apps() -> AppScopes {
        AppScopes::from([
            ("app-a".into(), vec!["alpha".into()]),
            ("app-ab".into(), vec!["alpha".into(), "beta".into()]),
            ("app-none".into(), vec![]),
            ("app-b".into(), vec!["beta".into()]),
            ("app-c".into(), vec!["gamma".into()]),
            // An app named like a scope is still only in its own scopes.
            ("beta".into(), vec!["alpha".into()]),
        ])
    }

    fn scopes(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| s.to_string()).collect()
    }

    fn allowed(user: &str, action: Action<'_>, target: Target<'_>) -> bool {
        policy().decide(&apps(), user, action, target).is_allowed()
    }

    const MANAGE: Action<'static> = Action::Permission(Permission::Manage);
    const VIEW: Action<'static> = Action::Permission(Permission::View);

    #[test]
    fn app_target_uses_the_app_scopes() {
        assert!(allowed(ANN, MANAGE, Target::App("app-a")));
        assert!(allowed(ANN, MANAGE, Target::App("app-ab")));
        assert!(allowed(ANN, VIEW, Target::App("beta")));
        assert!(!allowed(
            ANN,
            Action::Permission(Permission::Destroy),
            Target::App("app-a")
        ));
    }

    #[test]
    fn app_in_no_scope_grants_nothing() {
        assert!(!allowed(ANN, VIEW, Target::App("app-none")));
        assert!(!allowed(ANN, VIEW, Target::App("unknown")));
        // Named like a scope the user holds, but not registered.
        assert!(!allowed(ANN, VIEW, Target::App("alpha")));
    }

    #[test]
    fn any_of_needs_one_scope() {
        let both = scopes(&["beta", "alpha"]);
        assert!(allowed(ANN, MANAGE, Target::AnyOf(&both)));
        assert!(!allowed(ANN, MANAGE, Target::AnyOf(&scopes(&["beta"]))));
        assert!(!allowed(ANN, VIEW, Target::AnyOf(&[])));
    }

    #[test]
    fn every_of_needs_every_scope_and_at_least_one() {
        assert!(allowed(
            ANN,
            VIEW,
            Target::EveryOf(&scopes(&["alpha", "beta"]))
        ));
        assert!(!allowed(
            ANN,
            MANAGE,
            Target::EveryOf(&scopes(&["alpha", "beta"]))
        ));
        assert!(!allowed(ANN, VIEW, Target::EveryOf(&[])));
    }

    #[test]
    fn blueprint_permissions_are_global() {
        let policy = Policy::compile(config(
            r#"
scopes:
  alpha: { description: Alpha, created_at: 2024-01-01T00:00:00Z }
roles:
  approver: { permissions: [blueprint_approve], description: approve }
assignments:
  bob@example.com:
    - { role: approver, scopes: [alpha] }
"#,
        ))
        .unwrap();
        let decide = |permission| {
            policy
                .decide(
                    &apps(),
                    "bob@example.com",
                    Action::Permission(permission),
                    Target::Global,
                )
                .is_allowed()
        };
        assert!(decide(Permission::BlueprintApprove));
        assert!(!decide(Permission::BlueprintManage));
    }

    #[test]
    fn global_means_in_any_scope() {
        assert!(allowed(ANN, MANAGE, Target::Global));
        assert!(!allowed(
            ANN,
            Action::Permission(Permission::AdminRead),
            Target::Global
        ));
        assert!(!allowed("nobody@example.com", VIEW, Target::Global));
    }

    #[test]
    fn create_from_blueprint_is_allowed_by_create_or_the_blueprint_grant() {
        let alpha = scopes(&["alpha"]);
        let target = Target::AnyOf(&alpha);
        assert!(allowed(ANN, Action::CreateFrom("anything"), target));
        assert!(allowed(CI, Action::CreateFrom("static-html"), target));
        assert!(!allowed(CI, Action::CreateFrom("other"), target));
        assert!(!allowed(CI, Action::Permission(Permission::Create), target));
        assert!(allowed(
            CI,
            Action::CreateFrom("static-html"),
            Target::Global
        ));
    }

    #[test]
    fn deny_reason_names_the_permission() {
        let deny = |action| policy().decide(&apps(), "nobody@example.com", action, Target::Global);
        assert_eq!(
            deny(MANAGE),
            Decision::Deny(DenyReason::LacksPermission(Permission::Manage))
        );
        assert_eq!(
            deny(Action::CreateFrom("static-html")),
            Decision::Deny(DenyReason::LacksCreateFrom {
                blueprint: "static-html".into()
            })
        );
    }

    #[test]
    fn deny_reason_wording() {
        assert_eq!(
            DenyReason::LacksPermission(Permission::Manage).to_string(),
            "user lacks manage permission"
        );
        assert_eq!(
            DenyReason::LacksCreateFrom {
                blueprint: "static-html".into()
            }
            .to_string(),
            "user lacks create permission (or create:static-html)"
        );
        assert_eq!(
            DenyReason::NotFoundOrOutOfScope { app: "foo".into() }.to_string(),
            "app `foo` not found or not in any of your scopes"
        );
    }

    #[test]
    fn deny_reason_for_an_app_outside_the_users_scopes_hides_whether_it_exists() {
        let reason = |app| match policy().decide(&apps(), ANN, MANAGE, Target::App(app)) {
            Decision::Deny(reason) => reason,
            Decision::Allow => panic!("{app} must be denied"),
        };
        // Unknown, in no scope, and in a scope Ann does not hold: one wording.
        for app in ["unknown", "app-none", "app-c"] {
            assert_eq!(
                reason(app),
                DenyReason::NotFoundOrOutOfScope { app: app.into() }
            );
        }
        // In a scope Ann holds, without the permission there.
        assert_eq!(
            policy().decide(
                &apps(),
                ANN,
                Action::Permission(Permission::Destroy),
                Target::App("app-a")
            ),
            Decision::Deny(DenyReason::LacksPermission(Permission::Destroy))
        );
        // Only `view` in beta, so `manage` on a beta-only app names the
        // permission.
        assert_eq!(
            policy().decide(&apps(), ANN, MANAGE, Target::App("app-b")),
            Decision::Deny(DenyReason::LacksPermission(Permission::Manage))
        );
    }

    #[test]
    fn permission_converts_into_an_action() {
        assert_eq!(Action::from(Permission::View), VIEW);
    }
}
