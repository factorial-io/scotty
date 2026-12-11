use std::{collections::HashMap, collections::HashSet, fs::File, io::BufReader, path::Path};

use anyhow;
use serde::{Deserialize, Serialize};
use serde_norway::Value;
use tracing::info;
use utoipa::{ToResponse, ToSchema};

use crate::{
    notification_types::NotificationReceiver,
    settings::{app_blueprint::AppBlueprintMap, apps::Apps, custom_action::CustomAction},
    utils::{domain_hash, secret::SecretHashMap},
};

use super::super::create_app_request::CustomDomainMapping;
use super::{service::ServicePortMapping, ttl::AppTtl};

fn default_scopes() -> Vec<String> {
    vec!["default".to_string()]
}

#[derive(Debug, Deserialize, Serialize, Clone, ToSchema, ToResponse)]
pub struct AppSettings {
    pub public_services: Vec<ServicePortMapping>,
    pub domain: String,
    pub time_to_live: AppTtl,
    #[serde(default)]
    pub destroy_on_ttl: bool,
    /// Start the app when a request with valid basic-auth credentials hits
    /// its domain while it is stopped. Requires `basic_auth`.
    #[serde(default)]
    pub autowake: bool,
    pub basic_auth: Option<(String, String)>,
    pub disallow_robots: bool,
    #[schema(value_type = HashMap<String, String>)]
    pub environment: SecretHashMap,
    pub registry: Option<String>,
    pub app_blueprint: Option<String>,
    #[serde(default)]
    pub notify: HashSet<NotificationReceiver>,
    #[serde(default)]
    pub middlewares: Vec<String>,
    #[serde(default = "default_scopes", alias = "groups")]
    pub scopes: Vec<String>,
    /// Custom actions defined for this app (action_name -> CustomAction)
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub custom_actions: HashMap<String, CustomAction>,
    /// Environment keys Scotty generated from the blueprint schema
    /// (`x-scotty-generate`). Their values are never returned by the API.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub generated_parameters: Vec<String>,
    /// Content hash of the templated blueprint the app was created from (D6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blueprint_hash: Option<String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        AppSettings {
            public_services: Vec::new(),
            domain: "".to_string(),
            time_to_live: AppTtl::Days(7),
            destroy_on_ttl: false,
            autowake: false,
            basic_auth: None,
            disallow_robots: true,
            environment: SecretHashMap::new(),
            registry: None,
            app_blueprint: None,
            notify: HashSet::new(),
            middlewares: Vec::new(),
            scopes: default_scopes(),
            custom_actions: HashMap::new(),
            generated_parameters: Vec::new(),
            blueprint_hash: None,
        }
    }
}

impl AppSettings {
    pub fn merge_with_global_settings(&self, setting: &Apps, app_name: &str) -> AppSettings {
        let safe_name = domain_hash::domain_safe_name(app_name);
        AppSettings {
            domain: format!(
                "{}.{}",
                safe_name,
                setting.domain_suffix_for(self.app_blueprint.as_deref())
            ),
            ..self.clone()
        }
    }

    pub fn apply_blueprint(&self, blueprints: &AppBlueprintMap) -> anyhow::Result<AppSettings> {
        if let Some(blueprint_name) = &self.app_blueprint {
            let bp = blueprints
                .get(blueprint_name)
                .ok_or_else(|| anyhow::anyhow!("Blueprint {} not found", blueprint_name))?;
            if let Some(public_services) = &bp.public_services {
                if self.public_services.is_empty() {
                    let mut new_settings = self.clone();
                    new_settings.public_services = public_services
                        .iter()
                        .map(|(service, port)| ServicePortMapping {
                            service: service.clone(),
                            port: *port as u32,
                            domains: vec![],
                        })
                        .collect();
                    return Ok(new_settings);
                }
            }
        }
        Ok(self.clone())
    }

    pub fn apply_custom_domains(
        &self,
        custom_domains: &Vec<CustomDomainMapping>,
    ) -> anyhow::Result<AppSettings> {
        let mut new_settings = self.clone();
        for custom_domain in custom_domains {
            let mut found = false;
            for service in &mut new_settings.public_services {
                if service.service == custom_domain.service {
                    service.domains.push(custom_domain.domain.clone());
                    found = true;
                }
            }
            if !found {
                return Err(anyhow::anyhow!(
                    "Service {} for custom domain {} not found",
                    custom_domain.service,
                    custom_domain.domain
                ));
            }
        }
        Ok(new_settings)
    }

    pub fn from_file(settings_path: &Path) -> anyhow::Result<Option<AppSettings>> {
        if settings_path.exists() {
            info!(
                "Trying to read app-settings from {}",
                &settings_path.display()
            );
            let file = File::open(settings_path).map_err(|e| {
                anyhow::anyhow!(
                    "Failed to open settings file {}: {}",
                    settings_path.display(),
                    e
                )
            })?;
            let reader = BufReader::new(file);
            let yaml: Value = serde_norway::from_reader(reader).map_err(|e| {
                anyhow::anyhow!(
                    "Failed to parse YAML from {}: {}",
                    settings_path.display(),
                    e
                )
            })?;
            let settings: AppSettings = serde_norway::from_value(yaml).map_err(|e| {
                anyhow::anyhow!(
                    "Failed to deserialize settings from {}: {}",
                    settings_path.display(),
                    e
                )
            })?;

            info!(
                "Successfully read app-settings from {}",
                &settings_path.display()
            );
            Ok(Some(settings))
        } else {
            info!("No settings file found at {}", &settings_path.display());
            Ok(None)
        }
    }

    #[cfg(test)]
    pub fn to_file(&self, settings_path: &Path) -> anyhow::Result<()> {
        let yaml = serde_norway::to_string(self)
            .map_err(|e| anyhow::anyhow!("Failed to serialize settings to YAML: {}", e))?;

        std::fs::write(settings_path, yaml).map_err(|e| {
            anyhow::anyhow!(
                "Failed to write settings to {}: {}",
                settings_path.display(),
                e
            )
        })?;

        Ok(())
    }

    /// Get a custom action by name
    pub fn get_custom_action(&self, name: &str) -> Option<&CustomAction> {
        self.custom_actions.get(name)
    }

    /// Get a mutable reference to a custom action by name
    pub fn get_custom_action_mut(&mut self, name: &str) -> Option<&mut CustomAction> {
        self.custom_actions.get_mut(name)
    }

    /// Add a custom action
    pub fn add_custom_action(&mut self, action: CustomAction) -> Result<(), String> {
        if self.custom_actions.contains_key(&action.name) {
            return Err(format!("Action '{}' already exists", action.name));
        }
        self.custom_actions.insert(action.name.clone(), action);
        Ok(())
    }

    /// Remove a custom action by name
    pub fn remove_custom_action(&mut self, name: &str) -> Option<CustomAction> {
        self.custom_actions.remove(name)
    }

    /// List all custom actions
    pub fn list_custom_actions(&self) -> Vec<&CustomAction> {
        self.custom_actions.values().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_suffix_resolution_order() {
        use crate::settings::app_blueprint::{AppBlueprint, BlueprintTemplate};
        let blueprint = |suffix: Option<&str>| AppBlueprint {
            name: "b".into(),
            description: "".into(),
            actions: HashMap::new(),
            required_services: vec![],
            public_services: None,
            template: Some(BlueprintTemplate {
                domain_suffix: suffix.map(Into::into),
                ..Default::default()
            }),
            templated: true,
            blocked_paths: vec![],
            revoked: false,
        };
        let mut apps = Apps {
            domain_suffix: "global.test".into(),
            ..Default::default()
        };
        apps.blueprints
            .insert("own".into(), blueprint(Some("own.test")));
        apps.blueprints.insert("plain".into(), blueprint(None));
        apps.blueprints
            .insert("overridden".into(), blueprint(Some("own.test")));
        apps.blueprint_domain_suffixes
            .insert("overridden".into(), "config.test".into());

        let domain = |bp: Option<&str>| {
            AppSettings {
                app_blueprint: bp.map(Into::into),
                ..Default::default()
            }
            .merge_with_global_settings(&apps, "report-x")
            .domain
        };
        let name = domain_hash::domain_safe_name("report-x");
        assert_eq!(domain(Some("overridden")), format!("{name}.config.test"));
        assert_eq!(domain(Some("own")), format!("{name}.own.test"));
        assert_eq!(domain(Some("plain")), format!("{name}.global.test"));
        assert_eq!(domain(None), format!("{name}.global.test"));
    }
    use crate::utils::sensitive_data::is_sensitive;
    use tempfile::tempdir;

    #[test]
    fn test_environment_vars_not_masked_in_yaml_file() {
        // Create AppSettings with sensitive environment variables
        let mut env_vars = SecretHashMap::new();
        env_vars.insert("API_KEY".to_string(), "secret-api-key-12345".to_string());
        env_vars.insert(
            "DATABASE_URL".to_string(),
            "postgres://user:password@localhost/db".to_string(),
        );
        env_vars.insert("NORMAL_VAR".to_string(), "not-sensitive".to_string());

        let settings = AppSettings {
            public_services: vec![],
            domain: "test.example.com".to_string(),
            time_to_live: AppTtl::Days(7),
            disallow_robots: true,
            environment: env_vars,
            ..Default::default()
        };

        // Create a temporary directory for the test
        let temp_dir = tempdir().expect("Failed to create temp dir");
        let settings_path = temp_dir.path().join(".scotty.yml");

        // Save settings to file
        settings
            .to_file(&settings_path)
            .expect("Failed to save settings");

        // Read the settings back from the file
        let loaded_settings = AppSettings::from_file(&settings_path)
            .expect("Failed to load settings")
            .expect("Settings should exist");

        // Verify sensitive environment variables are not masked
        assert_eq!(
            loaded_settings
                .environment
                .get("API_KEY")
                .unwrap()
                .expose_secret(),
            "secret-api-key-12345"
        );
        assert_eq!(
            loaded_settings
                .environment
                .get("DATABASE_URL")
                .unwrap()
                .expose_secret(),
            "postgres://user:password@localhost/db"
        );
        assert_eq!(
            loaded_settings
                .environment
                .get("NORMAL_VAR")
                .unwrap()
                .expose_secret(),
            "not-sensitive"
        );

        // Verify that if we were to mask them, they would be different
        let masked_env = settings.environment.to_masked_hashmap();
        assert_ne!(masked_env.get("API_KEY").unwrap(), "secret-api-key-12345");
        assert_ne!(
            masked_env.get("DATABASE_URL").unwrap(),
            "postgres://user:password@localhost/db"
        );

        // Verify that the sensitive detection is working correctly
        assert!(is_sensitive("API_KEY"));
        assert!(!is_sensitive("NORMAL_VAR"));
    }
}
