//! Deny-list check for user-supplied docker-compose files.
//!
//! Refuses settings that would let a container escape its sandbox or reach
//! host resources outside the app directory. Images are not restricted.

use std::fmt;

use serde_norway::Value;

/// A single compose setting that the policy refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// Service the setting belongs to, `None` for compose-level settings.
    pub service: Option<String>,
    pub setting: String,
    pub detail: String,
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.service {
            Some(service) => write!(f, "service `{service}`: ")?,
            None => write!(f, "compose: ")?,
        }
        write!(f, "{}: {}", self.setting, self.detail)
    }
}

/// Checks `compose` against the deny-list and returns every violation found.
pub fn check_compose_denylist(compose: &Value) -> Result<(), Vec<Violation>> {
    let mut violations = Vec::new();
    let mut deny = |service: Option<&str>, setting: &str, detail: String| {
        violations.push(Violation {
            service: service.map(str::to_owned),
            setting: setting.to_owned(),
            detail,
        });
    };

    if compose.get("include").is_some() {
        deny(
            None,
            "include",
            "including other compose files is not allowed".into(),
        );
    }

    if let Some(volumes) = compose.get("volumes").and_then(Value::as_mapping) {
        for (name, volume) in volumes {
            let name = name.as_str().unwrap_or("?");
            let Some(opts) = volume.get("driver_opts") else {
                continue;
            };
            if let Some(o) = opts.get("o").and_then(Value::as_str) {
                if o.contains("bind") {
                    deny(
                        None,
                        "volumes",
                        format!("volume `{name}` uses bind option `{o}`"),
                    );
                }
            }
            if let Some(device) = opts.get("device").and_then(Value::as_str) {
                if is_host_path(device) || device.contains("docker.sock") {
                    deny(
                        None,
                        "volumes",
                        format!("volume `{name}` uses host device `{device}`"),
                    );
                }
            }
        }
    }

    let Some(services) = compose.get("services").and_then(Value::as_mapping) else {
        return finish(violations);
    };

    for (name, service) in services {
        let svc = Some(name.as_str().unwrap_or("?"));

        if matches!(service.get("privileged"), Some(Value::Bool(true)))
            || service.get("privileged").and_then(Value::as_str) == Some("true")
        {
            deny(
                svc,
                "privileged",
                "privileged containers are not allowed".into(),
            );
        }

        for key in ["network_mode", "pid", "ipc", "userns_mode"] {
            if service.get(key).and_then(Value::as_str) == Some("host") {
                deny(svc, key, "`host` mode is not allowed".into());
            }
        }

        for key in ["cap_add", "devices"] {
            if service.get(key).is_some_and(is_non_empty) {
                deny(svc, key, "not allowed".into());
            }
        }

        if let Some(opts) = service.get("security_opt").and_then(Value::as_sequence) {
            for opt in opts.iter().filter_map(Value::as_str) {
                if opt.contains("unconfined")
                    || opt.contains("label:disable")
                    || opt.contains("label=disable")
                {
                    deny(svc, "security_opt", format!("`{opt}` is not allowed"));
                }
            }
        }

        if service.get("extends").and_then(|e| e.get("file")).is_some() {
            deny(
                svc,
                "extends",
                "extending from another file is not allowed".into(),
            );
        }

        if let Some(volumes) = service.get("volumes").and_then(Value::as_sequence) {
            for volume in volumes {
                if let Some(detail) = volume_violation(volume) {
                    deny(svc, "volumes", detail);
                }
            }
        }
    }

    finish(violations)
}

fn finish(violations: Vec<Violation>) -> Result<(), Vec<Violation>> {
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

fn is_non_empty(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Sequence(seq) => !seq.is_empty(),
        Value::Mapping(map) => !map.is_empty(),
        _ => true,
    }
}

/// Absolute or home-relative paths point outside the app directory.
fn is_host_path(path: &str) -> bool {
    path.starts_with('/') || path.starts_with('~')
}

/// True if a relative path climbs above its starting directory via `..`.
fn escapes_app_dir(path: &str) -> bool {
    let mut depth = 0i32;
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                depth -= 1;
                if depth < 0 {
                    return true;
                }
            }
            _ => depth += 1,
        }
    }
    false
}

fn contains_docker_sock(value: &Value) -> bool {
    match value {
        Value::String(s) => s.contains("docker.sock"),
        Value::Sequence(seq) => seq.iter().any(contains_docker_sock),
        Value::Mapping(map) => map
            .iter()
            .any(|(k, v)| contains_docker_sock(k) || contains_docker_sock(v)),
        _ => false,
    }
}

fn bind_violation(source: &str) -> Option<String> {
    if is_host_path(source) {
        Some(format!("bind mount of host path `{source}` is not allowed"))
    } else if escapes_app_dir(source) {
        Some(format!("bind mount `{source}` escapes the app directory"))
    } else {
        None
    }
}

/// Checks one entry of a service's `volumes` list (short or long syntax).
fn volume_violation(volume: &Value) -> Option<String> {
    if contains_docker_sock(volume) {
        return Some("mounting the docker socket is not allowed".into());
    }
    match volume {
        Value::String(spec) => {
            // A single element (`/data`) is an anonymous volume, no host source.
            let (source, _) = spec.split_once(':')?;
            // Sources without a path prefix are named volumes.
            let is_bind = source.starts_with(['/', '.', '~']);
            is_bind.then(|| bind_violation(source)).flatten()
        }
        Value::Mapping(_) => match volume.get("type").and_then(Value::as_str) {
            Some("npipe") => Some("npipe mounts are not allowed".into()),
            Some("bind") => bind_violation(volume.get("source")?.as_str()?),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(yaml: &str) -> Result<(), Vec<Violation>> {
        check_compose_denylist(&serde_norway::from_str(yaml).expect("valid yaml"))
    }

    fn settings(yaml: &str) -> Vec<String> {
        check(yaml)
            .expect_err("expected violations")
            .into_iter()
            .map(|v| v.setting)
            .collect()
    }

    fn refused(service_body: &str) -> Vec<String> {
        settings(&format!("services:\n  web:\n    image: x\n{service_body}"))
    }

    #[test]
    fn refuses_privileged() {
        assert_eq!(refused("    privileged: true\n"), ["privileged"]);
    }

    #[test]
    fn refuses_host_namespaces() {
        for key in ["network_mode", "pid", "ipc", "userns_mode"] {
            assert_eq!(refused(&format!("    {key}: host\n")), [key]);
        }
        assert!(check("services:\n  web:\n    network_mode: \"container:db\"\n").is_ok());
    }

    #[test]
    fn refuses_cap_add_and_devices() {
        assert_eq!(refused("    cap_add: [NET_ADMIN]\n"), ["cap_add"]);
        assert_eq!(
            refused("    devices: [\"/dev/fuse:/dev/fuse\"]\n"),
            ["devices"]
        );
        assert!(check("services:\n  web:\n    cap_add: []\n").is_ok());
    }

    #[test]
    fn refuses_unsafe_security_opt() {
        for opt in [
            "apparmor:unconfined",
            "seccomp=unconfined",
            "label:disable",
            "label=disable",
        ] {
            assert_eq!(
                refused(&format!("    security_opt: [\"{opt}\"]\n")),
                ["security_opt"],
                "{opt}"
            );
        }
        assert!(
            check("services:\n  web:\n    security_opt: [\"no-new-privileges:true\"]\n").is_ok()
        );
    }

    #[test]
    fn refuses_host_bind_mounts_short_syntax() {
        for src in ["/etc", "~/secrets", "../x", "./a/../../x", "./.."] {
            assert_eq!(
                refused(&format!("    volumes: [\"{src}:/data\"]\n")),
                ["volumes"],
                "{src}"
            );
        }
    }

    #[test]
    fn refuses_host_bind_mounts_long_syntax() {
        assert_eq!(
            refused("    volumes:\n      - type: bind\n        source: /etc\n        target: /x\n"),
            ["volumes"]
        );
        assert_eq!(
            refused(
                "    volumes:\n      - type: bind\n        source: ../up\n        target: /x\n"
            ),
            ["volumes"]
        );
        assert_eq!(
            refused(
                "    volumes:\n      - type: npipe\n        source: pipe\n        target: /x\n"
            ),
            ["volumes"]
        );
    }

    #[test]
    fn refuses_docker_socket_even_relative() {
        assert_eq!(
            refused("    volumes: [\"./docker.sock:/var/run/docker.sock\"]\n"),
            ["volumes"]
        );
        assert_eq!(
            refused("    volumes:\n      - type: bind\n        source: ./run/docker.sock\n        target: /s\n"),
            ["volumes"]
        );
    }

    #[test]
    fn refuses_top_level_volume_host_driver_opts() {
        let yaml = "volumes:\n  data:\n    driver_opts:\n      type: none\n      o: bind\n      device: /srv\n";
        assert_eq!(settings(yaml), ["volumes", "volumes"]);
        let yaml = "volumes:\n  data:\n    driver_opts:\n      device: ~/x\n";
        assert_eq!(settings(yaml), ["volumes"]);
        let yaml = "volumes:\n  data:\n    driver_opts:\n      type: tmpfs\n      device: tmpfs\n";
        assert!(check(yaml).is_ok());
    }

    #[test]
    fn refuses_include() {
        assert_eq!(
            settings("include:\n  - other.yml\nservices: {}\n"),
            ["include"]
        );
    }

    #[test]
    fn refuses_extends_with_file() {
        assert_eq!(
            refused("    extends:\n      file: ../other.yml\n      service: base\n"),
            ["extends"]
        );
        assert!(check(
            "services:\n  web:\n    extends:\n      service: base\n  base:\n    image: x\n"
        )
        .is_ok());
    }

    #[test]
    fn allows_safe_volumes() {
        let yaml = r#"
services:
  web:
    image: x
    volumes:
      - ./sws.toml:/etc/sws.toml:ro
      - ./html:/public:ro
      - ./a/../b:/b
      - db-data:/var/lib/postgresql/data
      - /anonymous
      - type: volume
        source: db-data
        target: /data
      - type: tmpfs
        target: /tmp
      - type: bind
        source: html
        target: /html
volumes:
  db-data:
"#;
        assert_eq!(check(yaml), Ok(()));
    }

    #[test]
    fn collects_all_violations() {
        let yaml = r#"
include: [x.yml]
services:
  a:
    privileged: true
    pid: host
  b:
    cap_add: [ALL]
    volumes: ["/:/host"]
"#;
        let violations = check(yaml).expect_err("expected violations");
        assert_eq!(violations.len(), 5);
        assert_eq!(
            violations[0].to_string(),
            "compose: include: including other compose files is not allowed"
        );
        assert_eq!(
            violations[1].to_string(),
            "service `a`: privileged: privileged containers are not allowed"
        );
    }

    #[test]
    fn builtin_blueprints_pass() {
        let config = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../config/blueprints");
        for blueprint in ["static-html", "atelier"] {
            let path = config.join(blueprint).join("docker-compose.yml");
            let yaml = std::fs::read_to_string(&path).expect("read blueprint compose");
            assert_eq!(check(&yaml), Ok(()), "{}", path.display());
        }
    }
}
