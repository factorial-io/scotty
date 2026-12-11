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
            if has_interpolation(opts) {
                deny(
                    None,
                    "volumes",
                    format!("volume `{name}` uses variables in `driver_opts`"),
                );
            }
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

    for key in ["secrets", "configs"] {
        let Some(entries) = compose.get(key).and_then(Value::as_mapping) else {
            continue;
        };
        for (name, entry) in entries {
            if let Some(file) = entry.get("file") {
                if let Some(detail) = path_violation(file) {
                    let name = name.as_str().unwrap_or("?");
                    deny(None, key, format!("`{name}`: {detail}"));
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

        for key in ["network_mode", "pid", "ipc", "userns_mode", "cgroup", "uts"] {
            if let Some(mode) = service.get(key).and_then(Value::as_str) {
                if mode == "host" || mode.starts_with("container:") || mode.contains('$') {
                    deny(svc, key, format!("`{mode}` is not allowed"));
                }
            }
        }

        if let Some(from) = service.get("volumes_from").and_then(Value::as_sequence) {
            for entry in from.iter().filter_map(Value::as_str) {
                if entry.starts_with("container:") || entry.contains('$') {
                    deny(svc, "volumes_from", format!("`{entry}` is not allowed"));
                }
            }
        }

        // The build context and env files are read from the host.
        for path in build_paths(service.get("build")) {
            if let Some(detail) = path_violation(path) {
                deny(svc, "build", detail);
            }
        }
        for path in env_file_paths(service.get("env_file")) {
            if let Some(detail) = path_violation(path) {
                deny(svc, "env_file", detail);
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

/// Compose interpolates `$VAR` from the app's environment, which callers
/// set through blueprint parameters, so a checked value could still become
/// a host path at `docker compose up`.
fn has_interpolation(value: &Value) -> bool {
    match value {
        Value::String(s) => s.contains('$'),
        Value::Sequence(seq) => seq.iter().any(has_interpolation),
        Value::Mapping(map) => map.values().any(has_interpolation),
        _ => false,
    }
}

/// A host file or directory Compose reads: refused when outside the app
/// directory or interpolated.
fn path_violation(path: &Value) -> Option<String> {
    let path = path.as_str()?;
    if path.contains('$') {
        Some(format!("variables in `{path}` are not allowed"))
    } else if is_host_path(path) {
        Some(format!("host path `{path}` is not allowed"))
    } else if escapes_app_dir(path) {
        Some(format!("`{path}` escapes the app directory"))
    } else {
        None
    }
}

/// `build: <context>` or `build: {context, dockerfile, additional_contexts}`.
/// Remote contexts (URLs) are not host paths and pass.
fn build_paths(build: Option<&Value>) -> Vec<&Value> {
    let Some(build) = build else { return vec![] };
    if build.is_string() {
        return vec![build].into_iter().filter(|v| !is_url(v)).collect();
    }
    let mut paths: Vec<&Value> = ["context", "dockerfile"]
        .iter()
        .filter_map(|k| build.get(*k))
        .collect();
    if let Some(extra) = build.get("additional_contexts") {
        match extra {
            Value::Mapping(m) => paths.extend(m.values()),
            Value::Sequence(s) => paths.extend(s.iter()),
            _ => {}
        }
    }
    paths.into_iter().filter(|v| !is_url(v)).collect()
}

fn is_url(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|s| s.contains("://") || s.starts_with("git@"))
}

/// `env_file: path`, a list of paths, or a list of `{path, required}`.
fn env_file_paths(env_file: Option<&Value>) -> Vec<&Value> {
    match env_file {
        Some(v @ Value::String(_)) => vec![v],
        Some(Value::Sequence(seq)) => seq
            .iter()
            .filter_map(|e| {
                if e.is_string() {
                    Some(e)
                } else {
                    e.get("path")
                }
            })
            .collect(),
        _ => vec![],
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
            if spec.contains('$') {
                return Some(format!("variables in volume `{spec}` are not allowed"));
            }
            // A single element (`/data`) is an anonymous volume, no host source.
            let (source, _) = spec.split_once(':')?;
            // Sources without a path prefix are named volumes.
            let is_bind = source.starts_with(['/', '.', '~']);
            is_bind.then(|| bind_violation(source)).flatten()
        }
        Value::Mapping(_) if has_interpolation(volume) => {
            Some("variables in volume definitions are not allowed".into())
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
    fn refuses_interpolated_host_access() {
        assert_eq!(
            refused("    volumes:\n      - \"${ROOT:-/}:/host\"\n"),
            ["volumes"]
        );
        assert_eq!(
            refused("    volumes:\n      - type: bind\n        source: ${PWD}/../..\n        target: /h\n"),
            ["volumes"]
        );
        assert_eq!(
            settings("services: {web: {image: x}}\nvolumes:\n  d:\n    driver_opts: {type: none, device: \"${D}\"}\n"),
            ["volumes"]
        );
    }

    #[test]
    fn refuses_host_files_read_by_compose() {
        assert_eq!(
            settings(
                "services: {web: {image: x, secrets: [s]}}\nsecrets:\n  s: {file: /etc/shadow}\n"
            ),
            ["secrets"]
        );
        assert_eq!(
            settings("services: {web: {image: x}}\nconfigs:\n  c: {file: ../../x}\n"),
            ["configs"]
        );
        assert_eq!(refused("    build: /\n"), ["build"]);
        assert_eq!(
            refused("    build: {context: ., dockerfile: /tmp/Dockerfile}\n"),
            ["build"]
        );
        assert_eq!(refused("    env_file: /etc/environment\n"), ["env_file"]);
        assert_eq!(refused("    env_file: [{path: ../x.env}]\n"), ["env_file"]);
        assert!(check("services: {web: {build: ., env_file: [app.env]}}\n").is_ok());
        assert!(check("services: {web: {build: \"https://github.com/x/y.git\"}}\n").is_ok());
    }

    #[test]
    fn refuses_other_namespaces_and_containers() {
        assert_eq!(refused("    cgroup: host\n"), ["cgroup"]);
        assert_eq!(refused("    uts: host\n"), ["uts"]);
        assert_eq!(
            refused("    network_mode: \"container:db\"\n"),
            ["network_mode"]
        );
        assert_eq!(
            refused("    volumes_from: [\"container:other\"]\n"),
            ["volumes_from"]
        );
        assert!(check("services: {web: {image: x, volumes_from: [db]}, db: {image: y}}\n").is_ok());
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
        assert!(check("services:\n  web:\n    network_mode: \"service:db\"\n").is_ok());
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
