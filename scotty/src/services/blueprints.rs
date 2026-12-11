//! The blueprints in use: the built-in ones from `config/blueprints/` plus the
//! approved (or revoked) uploads, swapped as a whole when uploads change.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use scotty_core::settings::app_blueprint::AppBlueprintMap;
use scotty_core::settings::apps::{Apps, LiveBlueprints};

use super::blueprint_store::BlueprintStore;
use crate::api::error::AppError;

type Claims = Arc<Mutex<HashMap<String, usize>>>;

#[derive(Debug)]
pub struct BlueprintRegistry {
    builtin: AppBlueprintMap,
    current: LiveBlueprints,
    store: Option<BlueprintStore>,
    /// Creates in flight, per blueprint; see [`Self::claim`].
    claims: Claims,
    /// Taken by [`Self::claim`] and by deletes, so a delete never sees "no
    /// create running" while one is about to start.
    deleting: tokio::sync::Mutex<()>,
}

/// Held by a create from blueprint `name` until the app's settings are on
/// disk, so the blueprint is not deleted in between.
#[derive(Debug)]
pub struct BlueprintClaim {
    claims: Claims,
    name: String,
}

impl Drop for BlueprintClaim {
    fn drop(&mut self) {
        let mut claims = self.claims.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = claims.get_mut(&self.name) {
            *count -= 1;
            if *count == 0 {
                claims.remove(&self.name);
            }
        }
    }
}

impl BlueprintRegistry {
    #[cfg(test)]
    pub fn new(builtin: AppBlueprintMap) -> Self {
        Self::with_live(builtin, LiveBlueprints::default())
    }

    fn with_live(builtin: AppBlueprintMap, current: LiveBlueprints) -> Self {
        current.store(Arc::new(builtin.clone()));
        Self {
            current,
            builtin,
            store: None,
            claims: Claims::default(),
            deleting: tokio::sync::Mutex::new(()),
        }
    }

    /// The built-in blueprints of `apps` plus the uploads stored under its
    /// `blueprint_upload_dir`. Keeps `apps.live_blueprints` current, so the
    /// settings' own lookups (domain suffix, blocked paths) see uploads.
    pub fn from_settings(apps: &Apps) -> Self {
        let registry = Self {
            store: Some(BlueprintStore::new(&apps.blueprint_upload_dir)),
            ..Self::with_live(apps.blueprints.clone(), apps.live_blueprints.clone())
        };
        registry.reload();
        registry
    }

    /// Claim usable (approved, not revoked) blueprint `name` for a create.
    pub async fn claim(&self, name: &str) -> Result<BlueprintClaim, AppError> {
        let _deleting = self.deleting.lock().await;
        if !self.snapshot().get(name).is_some_and(|b| !b.revoked) {
            return Err(AppError::AppBlueprintNotFound(name.to_string()));
        }
        *self
            .claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(name.to_string())
            .or_default() += 1;
        Ok(BlueprintClaim {
            claims: self.claims.clone(),
            name: name.to_string(),
        })
    }

    /// Hold while checking that `name` is unused and deleting it: no create
    /// can claim it meanwhile.
    pub async fn exclusive(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.deleting.lock().await
    }

    /// A create from `name` is in flight.
    pub fn claimed(&self, name: &str) -> bool {
        self.claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(name)
    }

    pub fn store(&self) -> Option<&BlueprintStore> {
        self.store.as_ref()
    }

    /// Re-read the uploads after the store changed.
    pub fn reload(&self) {
        if let Some(store) = &self.store {
            store.load_with(|uploaded| self.set_uploaded(uploaded));
        }
    }

    /// Every blueprint, revoked uploads included. Take one snapshot per
    /// operation so it never sees two versions of a blueprint.
    pub fn snapshot(&self) -> Arc<AppBlueprintMap> {
        self.current.load_full()
    }

    pub fn is_builtin(&self, name: &str) -> bool {
        self.builtin.contains_key(name)
    }

    /// Replace the uploaded blueprints. Built-ins always win a name clash.
    pub fn set_uploaded(&self, uploaded: AppBlueprintMap) {
        let mut all = uploaded;
        all.extend(self.builtin.clone());
        self.current.store(Arc::new(all));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scotty_core::settings::app_blueprint::AppBlueprint;

    fn bp(name: &str) -> AppBlueprint {
        serde_norway::from_str(&format!(
            "{{name: {name}, description: d, actions: {{}}, required_services: []}}"
        ))
        .unwrap()
    }

    #[test]
    fn uploads_join_builtins_and_cannot_shadow_them() {
        let registry = BlueprintRegistry::new(AppBlueprintMap::from([("a".into(), bp("a"))]));
        let before = registry.snapshot();
        registry.set_uploaded(AppBlueprintMap::from([
            ("a".into(), bp("shadow")),
            ("b".into(), bp("b")),
        ]));
        let after = registry.snapshot();
        assert_eq!(after["a"].name, "a");
        assert!(after.contains_key("b"));
        assert!(!before.contains_key("b"), "old snapshots stay unchanged");
        assert!(registry.is_builtin("a") && !registry.is_builtin("b"));
    }
}
