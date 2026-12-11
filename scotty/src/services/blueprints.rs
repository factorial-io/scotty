//! The blueprints in use: the built-in ones from `config/blueprints/` plus the
//! approved (or revoked) uploads, swapped as a whole when uploads change.

use std::sync::Arc;

use arc_swap::ArcSwap;
use scotty_core::settings::app_blueprint::AppBlueprintMap;
use scotty_core::settings::apps::Apps;

use super::blueprint_store::BlueprintStore;

#[derive(Debug)]
pub struct BlueprintRegistry {
    builtin: AppBlueprintMap,
    current: ArcSwap<AppBlueprintMap>,
    store: Option<BlueprintStore>,
}

impl BlueprintRegistry {
    pub fn new(builtin: AppBlueprintMap) -> Self {
        Self {
            current: ArcSwap::from_pointee(builtin.clone()),
            builtin,
            store: None,
        }
    }

    /// The built-in blueprints of `apps` plus the uploads stored under its
    /// `blueprint_upload_dir`.
    pub fn from_settings(apps: &Apps) -> Self {
        let registry = Self {
            store: Some(BlueprintStore::new(&apps.blueprint_upload_dir)),
            ..Self::new(apps.blueprints.clone())
        };
        registry.reload();
        registry
    }

    pub fn store(&self) -> Option<&BlueprintStore> {
        self.store.as_ref()
    }

    /// Re-read the uploads after the store changed.
    pub fn reload(&self) {
        if let Some(store) = &self.store {
            self.set_uploaded(store.load());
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
