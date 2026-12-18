#![allow(dead_code)]

use config::{Config, ConfigError, Environment, File};
use scotty_core::settings::{
    api_server::ApiServer,
    apps::Apps,
    docker::{DockerConnectOptions, DockerSettings},
    files::FilesSettings,
    loadbalancer::{HaproxyConfigSettings, LoadBalancerType, TraefikSettings},
    notification_services::NotificationServiceSettings,
    output::OutputSettings,
    scheduler_interval::SchedulerInterval,
    shell::ShellSettings,
};
use serde::Deserialize;
use std::{collections::HashMap, env};

#[derive(Debug, Deserialize, Clone)]
#[allow(unused)]
#[readonly::make]
pub struct Scheduler {
    pub running_app_check: SchedulerInterval,
    pub ttl_check: SchedulerInterval,
    pub task_cleanup: SchedulerInterval,
}

#[derive(Debug, Deserialize, Clone)]
#[allow(unused)]
pub struct OnePasswordSettings {
    pub jwt_token: String,
    pub server: String,
}

#[derive(Debug, Deserialize, Clone)]
#[allow(unused)]
pub struct Settings {
    pub debug: bool,
    pub telemetry: Option<String>,
    pub api: ApiServer,
    pub scheduler: Scheduler,
    pub apps: Apps,
    pub docker: DockerSettings,
    pub load_balancer_type: LoadBalancerType,
    pub traefik: TraefikSettings,
    pub haproxy: HaproxyConfigSettings,
    #[serde(default)]
    pub onepassword: HashMap<String, OnePasswordSettings>,
    #[serde(default)]
    pub notification_services: NotificationServiceSettings,
    #[serde(default)]
    pub output: OutputSettings,
    #[serde(default)]
    pub shell: ShellSettings,
    #[serde(default)]
    pub files: FilesSettings,
}
impl Default for Settings {
    fn default() -> Self {
        Settings {
            debug: false,
            telemetry: None,
            api: ApiServer::default(),
            scheduler: Scheduler {
                running_app_check: SchedulerInterval::Minutes(1),
                ttl_check: SchedulerInterval::Hours(1),
                task_cleanup: SchedulerInterval::Minutes(1),
            },
            apps: Apps::default(),
            docker: DockerSettings {
                connection: DockerConnectOptions::Local,
                registries: HashMap::new(),
            },
            load_balancer_type: LoadBalancerType::Traefik,
            traefik: TraefikSettings {
                network: "proxy".to_string(),
                ..Default::default()
            },
            haproxy: HaproxyConfigSettings { use_tls: false },
            onepassword: HashMap::new(),
            notification_services: NotificationServiceSettings::default(),
            output: OutputSettings::default(),
            shell: ShellSettings::default(),
            files: FilesSettings::default(),
        }
    }
}

impl Settings {
    pub fn get_environment() -> Environment {
        Environment::default()
            .prefix("SCOTTY")
            .prefix_separator("__")
            .separator("__")
            .try_parsing(true)
    }

    pub fn new() -> Result<Self, ConfigError> {
        let run_mode = env::var("SCOTTY_RUN_MODE").unwrap_or_else(|_| "development".into());

        let mut builder = Config::builder()
            .set_default("api.bind_address", "0.0.0.0:8080")?
            .set_default("api.create_app_max_size", 10 * 1024 * 1024)?
            .set_default("apps.max_depth", 3u32)?
            .set_default("docker.connection", "local")?
            // Start off by merging in the "default" configuration file
            .add_source(File::with_name("config/default"));

        // Add every file in config/blueprints to the configuration.
        if let Ok(entries) = std::fs::read_dir("config/blueprints") {
            for entry in entries.into_iter().flatten() {
                let path = entry.path();
                if let Some(ext) = path.extension() {
                    if ext == "yaml" || ext == "yml" {
                        builder = builder.add_source(File::from(path));
                    }
                }
            }
        }

        // Add the rest of the configuration files.
        builder = builder
            .add_source(File::with_name(&format!("config/{run_mode}")).required(false))
            .add_source(File::with_name("config/local").required(false))
            .add_source(Self::get_environment());

        let s = builder.build()?;

        let mut settings: Settings = s.try_deserialize()?;

        // Directory blueprints carry file trees, so they bypass `config` (D1).
        scotty_core::settings::app_blueprint::load_blueprint_dirs(
            std::path::Path::new("config/blueprints"),
            &mut settings.apps.blueprints,
        )
        .map_err(ConfigError::Message)?;
        for (name, blueprint) in &settings.apps.blueprints {
            if let Some(t) = &blueprint.template {
                crate::docker::blueprint_template::check_template(t)
                    .map_err(|e| ConfigError::Message(format!("blueprint {name}: {e}")))?;
            }
        }

        settings
            .apps
            .check_blocked_paths()
            .map_err(ConfigError::Message)?;

        // Check if we should serve the frontend.
        // We check for special strings here, so we can override and disable
        // config via environment variables, even if set in the default config
        settings.telemetry = settings.check_if_optional(&settings.telemetry);
        settings.apps.root_folder = std::fs::canonicalize(&settings.apps.root_folder)
            .map_err(|e| {
                ConfigError::Message(format!("Failed to get realpath of apps.root_folder: {e}"))
            })?
            .to_str()
            .ok_or_else(|| {
                ConfigError::Message(
                    "Failed to convert realpath of apps.root_folder to string".into(),
                )
            })?
            .to_string();

        // Validate rate limiting configuration
        settings
            .api
            .rate_limiting
            .validate()
            .map_err(|e| ConfigError::Message(e.to_string()))?;

        settings
            .api
            .validate_oauth()
            .map_err(ConfigError::Message)?;

        // The per-app proxy network is named `<traefik.network>--<app>`, so a
        // base network containing `--` makes the derived name non-unique across
        // apps (base `a--b` + app `c` collides with base `a` + app `b--c`).
        if settings.load_balancer_type == LoadBalancerType::Traefik
            && settings.traefik.network.contains("--")
        {
            return Err(ConfigError::Message(format!(
                "traefik.network must not contain '--' (got {:?}); it is the base for per-app network names",
                settings.traefik.network
            )));
        }

        settings
            .check_max_operation_duration()
            .map_err(ConfigError::Message)?;

        Ok(settings)
    }

    /// A zero limit would abort every operation as soon as it starts.
    fn check_max_operation_duration(&self) -> Result<(), String> {
        let limit = &self.apps.max_operation_duration;
        if std::time::Duration::from(limit.clone()).is_zero() {
            return Err(format!(
                "apps.max_operation_duration must be greater than zero (got {limit})"
            ));
        }
        Ok(())
    }

    fn check_if_optional(&self, s: &Option<String>) -> Option<String> {
        match s {
            None => None,
            Some(s) => match s.to_lowercase().as_str() {
                "no" | "false" | "0" => None,
                _ => Some(s.to_string()),
            },
        }
    }
}

#[cfg(test)]
mod tests {

    use scotty_core::settings::app_blueprint::ActionName;
    use secrecy::ExposeSecret;

    use super::*;
    use std::env;

    #[test]
    fn test_docker_registry_password_from_env() {
        env::set_var(
            "SCOTTY__DOCKER__REGISTRIES__TEST__PASSWORD",
            "test_password",
        );

        env::set_var("SCOTTY__ONEPASSWARD__TEST__JWT_TOKEN", "test_jwt");

        let builder = Config::builder()
            // Add in `./Settings.toml`
            .add_source(config::File::with_name(
                "tests/test_docker_registry_password.yaml",
            ))
            .add_source(Settings::get_environment());

        let settings: Settings = builder.build().unwrap().try_deserialize().unwrap();
        assert_eq!(
            settings
                .docker
                .registries
                .get("test")
                .unwrap()
                .password
                .expose_secret(),
            "test_password"
        );
        assert_eq!(
            &settings.onepassword.get("test").unwrap().jwt_token,
            "test_jwt"
        );

        env::remove_var("SCOTTY__DOCKER__REGISTRIES__TEST__PASSWORD");
        env::remove_var("SCOTTY__ONEPASSWORD__TEST__JWT_TOKEN");

        let blueprint = settings.apps.blueprints.get("nginx-lagoon").unwrap();
        assert_eq!(blueprint.name, "NGINX using lagoon base images");
        let script = blueprint
            .get_commands_for_service(&ActionName::PostCreate, "nginx")
            .unwrap();
        assert_eq!(script[0], "echo \"Hello, World!\"".to_string());
    }

    #[test]
    fn test_blueprint_domain_suffix_from_env() {
        env::set_var(
            "SCOTTY__APPS__BLUEPRINT_DOMAIN_SUFFIXES__STATIC-HTML",
            "artifacts.example.net",
        );
        let settings: Settings = Config::builder()
            .add_source(config::File::with_name(
                "tests/test_docker_registry_password.yaml",
            ))
            .add_source(Settings::get_environment())
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        env::remove_var("SCOTTY__APPS__BLUEPRINT_DOMAIN_SUFFIXES__STATIC-HTML");
        assert_eq!(
            settings.apps.domain_suffix_for(Some("static-html")),
            "artifacts.example.net"
        );
    }

    #[test]
    fn test_drupal_kraut_blueprint_mirrors_drupal_lagoon() {
        use scotty_core::settings::app_blueprint::AppBlueprint;
        let load = |name: &str| -> AppBlueprint {
            Config::builder()
                .add_source(File::with_name(&format!(
                    "../config/blueprints/{name}.yaml"
                )))
                .build()
                .unwrap()
                .get(&format!("apps.blueprints.{name}"))
                .unwrap()
        };
        let lagoon = load("drupal-lagoon");
        let kraut = load("drupal-kraut");

        assert_eq!(kraut.required_services, lagoon.required_services);
        assert_eq!(kraut.public_services, lagoon.public_services);
        assert_eq!(kraut.blocked_paths, lagoon.blocked_paths);
        let names = |b: &AppBlueprint| {
            let mut n: Vec<String> = b.actions.keys().cloned().map(String::from).collect();
            n.sort();
            n
        };
        assert_eq!(names(&kraut), names(&lagoon));

        // Every action runs drush from the Kraut app root as www-data, and
        // otherwise reads exactly like its drupal-lagoon counterpart.
        let drush = "drush() { setpriv --reuid=www-data --regid=www-data --init-groups \
                     /var/www/html/vendor/bin/drush \"$@\"; }";
        for (name, action) in &kraut.actions {
            let script = action.get_commands_for_service("cli").unwrap();
            assert_eq!(script[0], drush, "{name:?}");
            let lagoon_script = lagoon.actions[name].get_commands_for_service("cli");
            assert_eq!(&script[1..], &lagoon_script.unwrap()[..], "{name:?}");
        }
    }

    #[test]
    fn test_max_operation_duration_defaults_to_1h_and_env_overrides_it() {
        // The shipped default config on top of a complete test config. The
        // environment is a fixed map, so env vars set by parallel tests can't
        // leak in.
        let load = |vars: &[(&str, &str)]| -> Settings {
            let vars = vars
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            Config::builder()
                .add_source(config::File::with_name("tests/test_bearer_auth"))
                .add_source(config::File::with_name("../config/default"))
                .add_source(Settings::get_environment().source(Some(vars)))
                .build()
                .unwrap()
                .try_deserialize()
                .unwrap()
        };
        let duration = |s: Settings| std::time::Duration::from(s.apps.max_operation_duration);
        assert_eq!(duration(load(&[])), std::time::Duration::from_secs(3600));

        let overridden = load(&[("SCOTTY__APPS__MAX_OPERATION_DURATION", "2h")]);
        assert_eq!(overridden.apps.max_operation_duration.to_string(), "2h");
        assert_eq!(duration(overridden), std::time::Duration::from_secs(7200));

        // Config files that predate the setting get the default.
        let without: Settings = Config::builder()
            .add_source(config::File::with_name("tests/test_bearer_auth"))
            .build()
            .unwrap()
            .try_deserialize()
            .unwrap();
        assert_eq!(without.apps.max_operation_duration.to_string(), "1h");
    }

    #[test]
    fn test_zero_max_operation_duration_is_refused() {
        let load = |value: &str| -> Settings {
            Config::builder()
                .add_source(config::File::with_name("tests/test_bearer_auth"))
                .set_override("apps.max_operation_duration", value)
                .unwrap()
                .build()
                .unwrap()
                .try_deserialize()
                .unwrap()
        };
        let err = load("0s").check_max_operation_duration().unwrap_err();
        assert!(
            err.contains("apps.max_operation_duration must be greater than zero"),
            "{err}"
        );
        assert!(load("1s").check_max_operation_duration().is_ok());
    }

    #[test]
    fn test_notificaction_service_settings() {
        let builder = Config::builder()
            // Add in `./Settings.toml`
            .add_source(config::File::with_name(
                "tests/test_docker_registry_password.yaml",
            ))
            .add_source(Settings::get_environment());

        let settings: Settings = builder.build().unwrap().try_deserialize().unwrap();

        let mattermost_settings = settings
            .notification_services
            .get_mattermost("test-mattermost");
        assert!(mattermost_settings.is_some());
        let mattermost_settings = mattermost_settings.unwrap();
        assert_eq!(mattermost_settings.host, "https://mattermost.example.com");
        assert_eq!(
            mattermost_settings.hook_id.expose_secret(),
            "my-mattermost-hook"
        );

        let gitlab_settings = settings.notification_services.get_gitlab("test-gitlab");
        assert!(gitlab_settings.is_some());
        let gitlab_settings = gitlab_settings.unwrap();
        assert_eq!(gitlab_settings.host, "https://gitlab.example.com");
        assert_eq!(
            gitlab_settings.token.expose_secret(),
            "my-secret-gitlab-token"
        );
    }

    #[test]
    fn test_oauth_configuration() {
        // Test that OAuth configuration is loaded correctly from config file
        // Don't use environment variables at all to avoid interference
        let builder = Config::builder().add_source(config::File::with_name(
            "tests/test_docker_registry_password.yaml",
        ));
        // Removed environment source to test config file only

        let settings: Settings = builder.build().unwrap().try_deserialize().unwrap();

        // Check auth mode
        use scotty_core::settings::api_server::AuthMode;
        assert!(matches!(settings.api.auth_mode, AuthMode::OAuth));

        // Check OAuth configuration
        let oauth_config = &settings.api.oauth;
        assert_eq!(oauth_config.client_id, Some("test_client_id".to_string()));
        assert_eq!(
            oauth_config
                .client_secret
                .as_ref()
                .map(|s| s.expose_secret()),
            Some("test_client_secret")
        );
        assert_eq!(
            oauth_config.oidc_issuer_url,
            Some("https://source.factorial.io".to_string())
        );
        assert!(oauth_config.device_flow_enabled);

        // No `api.jwt_secret` in that file: oauth mode refuses to start.
        assert!(settings.api.validate_oauth().is_err());
        assert_eq!(settings.api.database_path, "data/scotty.sqlite");
        assert!(settings.api.jwt_secret.is_none());
    }

    #[test]
    fn test_oauth_configuration_with_env_vars() {
        // Test that OAuth configuration can be overridden with environment variables
        env::set_var("SCOTTY__API__OAUTH__CLIENT_ID", "env_client_id");
        env::set_var("SCOTTY__API__OAUTH__CLIENT_SECRET", "env_client_secret");
        env::set_var(
            "SCOTTY__API__OAUTH__OIDC_ISSUER_URL",
            "https://gitlab.env.example.com",
        );
        env::set_var("SCOTTY__API__OAUTH__DEVICE_FLOW_ENABLED", "false");

        let builder = Config::builder()
            .add_source(config::File::with_name(
                "tests/test_docker_registry_password.yaml",
            ))
            .add_source(Settings::get_environment());

        let settings: Settings = builder.build().unwrap().try_deserialize().unwrap();

        // Check OAuth configuration from environment variables
        let oauth_config = &settings.api.oauth;
        assert_eq!(oauth_config.client_id, Some("env_client_id".to_string()));
        assert_eq!(
            oauth_config
                .client_secret
                .as_ref()
                .map(|s| s.expose_secret()),
            Some("env_client_secret")
        );
        assert_eq!(
            oauth_config.oidc_issuer_url,
            Some("https://gitlab.env.example.com".to_string())
        );
        assert!(!oauth_config.device_flow_enabled);

        // Clean up environment variables
        env::remove_var("SCOTTY__API__OAUTH__CLIENT_ID");
        env::remove_var("SCOTTY__API__OAUTH__CLIENT_SECRET");
        env::remove_var("SCOTTY__API__OAUTH__OIDC_ISSUER_URL");
        env::remove_var("SCOTTY__API__OAUTH__DEVICE_FLOW_ENABLED");
    }
}
