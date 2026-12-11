//! Uploaded blueprints on disk: `<dir>/<name>/meta.yaml` plus an `approved/`
//! and a `pending/` version, each a normal templated blueprint directory.
//!
//! shortcut: plain blocking `std::fs` under a mutex. Uploads are rare admin
//! operations on small trees; move to `spawn_blocking` if they ever grow.

use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use jiff::Timestamp;
use scotty_core::apps::file_list::File;
use scotty_core::settings::app_blueprint::{load_blueprint_dir, AppBlueprintMap};
use scotty_core::utils::compose::find_config_file_in_dir;
use scotty_types::time;
use serde::{Deserialize, Serialize};
use tracing::{error, info};

use crate::api::error::AppError;
use crate::docker::blueprint_template::check_template;
use crate::docker::compose_policy::check_compose_denylist;

const META: &str = "meta.yaml";
const APPROVED: &str = "approved";
const PENDING: &str = "pending";

/// One uploaded version and its latest review.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct BlueprintVersion {
    pub uploaded_by: String,
    #[serde(with = "time::utc")]
    #[schema(value_type = String, format = DateTime)]
    pub uploaded_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_by: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::utc_opt"
    )]
    #[schema(value_type = Option<String>, format = DateTime)]
    pub reviewed_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_comment: Option<String>,
    #[serde(default)]
    pub revoked: bool,
}

impl BlueprintVersion {
    fn new(user: &str) -> Self {
        Self {
            uploaded_by: user.to_string(),
            uploaded_at: Timestamp::now(),
            reviewed_by: None,
            reviewed_at: None,
            review_comment: None,
            revoked: false,
        }
    }

    fn reviewed(mut self, user: &str, comment: Option<String>) -> Self {
        self.reviewed_by = Some(user.to_string());
        self.reviewed_at = Some(Timestamp::now());
        self.review_comment = comment;
        self
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, utoipa::ToSchema)]
pub struct BlueprintMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<BlueprintVersion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<BlueprintVersion>,
    /// The last rejected version, kept for the record; its files are gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejected: Option<BlueprintVersion>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UploadStatus {
    Pending,
    Approved,
    Rejected,
    Revoked,
}

impl BlueprintMeta {
    fn usable(&self) -> bool {
        self.approved.as_ref().is_some_and(|v| !v.revoked)
    }

    pub fn status(&self) -> UploadStatus {
        if self.usable() {
            UploadStatus::Approved
        } else if self.approved.is_some() {
            UploadStatus::Revoked
        } else if self.pending.is_some() {
            UploadStatus::Pending
        } else {
            UploadStatus::Rejected
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Review {
    Approve,
    Reject,
    Revoke,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum VersionKind {
    Approved,
    Pending,
}

#[derive(Debug)]
pub struct BlueprintStore {
    dir: PathBuf,
    lock: Mutex<()>,
}

/// Name rule shared with `create:<blueprint>`: ASCII letters, digits, `-`, `_`.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn safe_relative(name: &str) -> bool {
    let path = Path::new(name);
    !name.is_empty()
        && !name.contains('\\')
        && path.components().all(|c| matches!(c, Component::Normal(_)))
}

fn io(e: std::io::Error) -> AppError {
    AppError::InternalServerError(e.to_string())
}

/// Checks a blueprint directory like an upload: the startup checks plus the
/// compose deny list.
fn check_dir(dir: &Path) -> Result<scotty_core::settings::app_blueprint::AppBlueprint, String> {
    let blueprint = load_blueprint_dir(dir)?;
    if let Some(t) = &blueprint.template {
        check_template(t)?;
    }
    let compose_path = find_config_file_in_dir(dir).ok_or("no compose file")?;
    let compose: serde_norway::Value =
        serde_norway::from_slice(&std::fs::read(&compose_path).map_err(|e| e.to_string())?)
            .map_err(|e| format!("invalid compose file: {e}"))?;
    check_compose_denylist(&compose).map_err(|violations| {
        violations
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ")
    })?;
    Ok(blueprint)
}

/// What needs re-approval: the compose file (line endings normalized) and
/// the `actions` of `blueprint.yaml` (parsed, so formatting does not count).
fn reviewed_parts(dir: &Path) -> Option<(Vec<u8>, serde_norway::Value)> {
    let compose = std::fs::read(find_config_file_in_dir(dir)?).ok()?;
    let compose = String::from_utf8_lossy(&compose)
        .replace("\r\n", "\n")
        .into_bytes();
    let yaml: serde_norway::Value =
        serde_norway::from_slice(&std::fs::read(dir.join("blueprint.yaml")).ok()?).ok()?;
    let actions = yaml.get("actions").cloned().unwrap_or_default();
    Some((compose, actions))
}

/// Replace `target` with `source` (both directories under the same parent).
fn replace_dir(source: &Path, target: &Path) -> std::io::Result<()> {
    if target.exists() {
        std::fs::remove_dir_all(target)?;
    }
    std::fs::rename(source, target)
}

impl BlueprintStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            lock: Mutex::new(()),
        }
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn name_dir(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn read_meta(&self, name: &str) -> Result<Option<BlueprintMeta>, AppError> {
        let path = self.name_dir(name).join(META);
        if !path.exists() {
            return Ok(None);
        }
        let bytes = std::fs::read(&path).map_err(io)?;
        serde_norway::from_slice(&bytes)
            .map(Some)
            .map_err(|e| AppError::InternalServerError(format!("{}: {e}", path.display())))
    }

    fn write_meta(&self, name: &str, meta: &BlueprintMeta) -> Result<(), AppError> {
        let dir = self.name_dir(name);
        let yaml = serde_norway::to_string(meta)
            .map_err(|e| AppError::InternalServerError(e.to_string()))?;
        let tmp = dir.join(format!(".{META}.tmp"));
        std::fs::write(&tmp, yaml).map_err(io)?;
        std::fs::rename(tmp, dir.join(META)).map_err(io)
    }

    fn meta(&self, name: &str) -> Result<BlueprintMeta, AppError> {
        self.read_meta(name)?.ok_or(AppError::NotFound)
    }

    /// Store `files` as a new version of `name` uploaded by `user`. Returns the
    /// blueprint's status afterwards.
    pub fn upload(&self, name: &str, files: &[File], user: &str) -> Result<UploadStatus, AppError> {
        if !valid_name(name) {
            return Err(AppError::BadRequest(format!(
                "invalid blueprint name {name:?}: use ASCII letters, digits, - and _"
            )));
        }
        if let Some(bad) = files.iter().find(|f| !safe_relative(&f.name)) {
            return Err(AppError::BadRequest(format!(
                "invalid file path {:?}",
                bad.name
            )));
        }
        let _guard = self.guard();
        let name_dir = self.name_dir(name);
        std::fs::create_dir_all(&name_dir).map_err(io)?;
        let tmp = name_dir.join(format!(".upload-{}", uuid::Uuid::new_v4()));
        let result = self.upload_from(name, files, user, &tmp);
        if tmp.exists() {
            let _ = std::fs::remove_dir_all(&tmp);
        }
        if result.is_err() && self.read_meta(name).ok().flatten().is_none() {
            let _ = std::fs::remove_dir_all(&name_dir);
        }
        result
    }

    fn upload_from(
        &self,
        name: &str,
        files: &[File],
        user: &str,
        tmp: &Path,
    ) -> Result<UploadStatus, AppError> {
        for file in files {
            let path = tmp.join(&file.name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(io)?;
            }
            std::fs::write(&path, &*file.content).map_err(io)?;
        }
        check_dir(tmp).map_err(|e| AppError::BadRequest(format!("blueprint {name}: {e}")))?;

        let name_dir = self.name_dir(name);
        let mut meta = self.read_meta(name)?.unwrap_or_default();
        let unchanged = meta.usable()
            && reviewed_parts(tmp).is_some()
            && reviewed_parts(tmp) == reviewed_parts(&name_dir.join(APPROVED));
        if unchanged {
            replace_dir(tmp, &name_dir.join(APPROVED)).map_err(io)?;
            if let Some(approved) = meta.approved.as_mut() {
                approved.uploaded_by = user.to_string();
                approved.uploaded_at = Timestamp::now();
            }
            if meta.pending.take().is_some() {
                std::fs::remove_dir_all(name_dir.join(PENDING)).map_err(io)?;
            }
        } else {
            replace_dir(tmp, &name_dir.join(PENDING)).map_err(io)?;
            meta.pending = Some(BlueprintVersion::new(user));
        }
        self.write_meta(name, &meta)?;
        info!(blueprint = name, user, unchanged, "blueprint uploaded");
        Ok(meta.status())
    }

    /// Approve or reject the pending version, or revoke the approved one.
    pub fn review(
        &self,
        name: &str,
        review: Review,
        user: &str,
        comment: Option<String>,
    ) -> Result<BlueprintMeta, AppError> {
        let _guard = self.guard();
        let mut meta = self.meta(name)?;
        let name_dir = self.name_dir(name);
        match review {
            Review::Approve | Review::Reject => {
                let pending = meta.pending.take().ok_or_else(|| {
                    AppError::BadRequest(format!("blueprint {name} has no pending version"))
                })?;
                if pending.uploaded_by == user {
                    return Err(AppError::ScopeAccessDenied(format!(
                        "you uploaded this version of {name}; another user must review it"
                    )));
                }
                let reviewed = pending.reviewed(user, comment);
                if review == Review::Approve {
                    replace_dir(&name_dir.join(PENDING), &name_dir.join(APPROVED)).map_err(io)?;
                    meta.approved = Some(reviewed);
                } else {
                    std::fs::remove_dir_all(name_dir.join(PENDING)).map_err(io)?;
                    meta.rejected = Some(reviewed);
                }
            }
            Review::Revoke => {
                if !meta.usable() {
                    return Err(AppError::BadRequest(format!(
                        "blueprint {name} has no approved version to revoke"
                    )));
                }
                let approved = meta.approved.take().expect("usable");
                meta.approved = Some(BlueprintVersion {
                    revoked: true,
                    ..approved.reviewed(user, comment)
                });
            }
        }
        self.write_meta(name, &meta)?;
        info!(blueprint = name, user, ?review, "blueprint reviewed");
        Ok(meta)
    }

    pub fn delete(&self, name: &str) -> Result<(), AppError> {
        let _guard = self.guard();
        self.meta(name)?;
        std::fs::remove_dir_all(self.name_dir(name)).map_err(io)
    }

    pub fn get(&self, name: &str) -> Result<BlueprintMeta, AppError> {
        self.meta(name)
    }

    /// Every uploaded blueprint, sorted by name.
    pub fn list(&self) -> Vec<(String, BlueprintMeta)> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return vec![];
        };
        let mut list: Vec<_> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                valid_name(&name)
                    .then(|| self.read_meta(&name).ok().flatten().map(|m| (name, m)))
                    .flatten()
            })
            .collect();
        list.sort_by(|a, b| a.0.cmp(&b.0));
        list
    }

    /// The files of one version of `name`, for review.
    pub fn files(&self, name: &str, kind: VersionKind) -> Result<Vec<File>, AppError> {
        let dir = self.name_dir(name).join(match kind {
            VersionKind::Approved => APPROVED,
            VersionKind::Pending => PENDING,
        });
        if !dir.is_dir() {
            return Err(AppError::NotFound);
        }
        let mut files = vec![];
        for entry in walkdir::WalkDir::new(&dir).sort_by_file_name() {
            let entry = entry.map_err(|e| AppError::InternalServerError(e.to_string()))?;
            if entry.file_type().is_file() {
                let rel = entry.path().strip_prefix(&dir).expect("below root");
                files.push(File {
                    name: rel.to_string_lossy().to_string(),
                    content: std::fs::read(entry.path()).map_err(io)?.into(),
                    compressed: false,
                });
            }
        }
        Ok(files)
    }

    /// The approved (and revoked) versions, as blueprints. A version that no
    /// longer passes the checks is left out and logged.
    pub fn load(&self) -> AppBlueprintMap {
        let mut map = AppBlueprintMap::new();
        for (name, meta) in self.list() {
            let Some(approved) = &meta.approved else {
                continue;
            };
            match check_dir(&self.name_dir(&name).join(APPROVED)) {
                Ok(mut blueprint) => {
                    blueprint.revoked = approved.revoked;
                    map.insert(name, blueprint);
                }
                Err(e) => error!(blueprint = name, "uploaded blueprint left out: {e}"),
            }
        }
        map
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMPOSE: &str = "services:\n  web:\n    image: nginx\n";
    const YAML: &str = "name: Hugo\ndescription: d\nrequired_services: [web]\n\
                        public_services: {web: 80}\nactions: {}\ntemplate: {}\n";

    fn file(name: &str, content: &str) -> File {
        File {
            name: name.into(),
            content: content.as_bytes().to_vec().into(),
            compressed: false,
        }
    }

    fn files(yaml: &str, compose: &str) -> Vec<File> {
        vec![
            file("blueprint.yaml", yaml),
            file("docker-compose.yml", compose),
            file("conf/site.conf", "x"),
        ]
    }

    fn store() -> (tempfile::TempDir, BlueprintStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = BlueprintStore::new(dir.path());
        (dir, store)
    }

    fn approve(store: &BlueprintStore) {
        store.review("hugo", Review::Approve, "bob", None).unwrap();
    }

    #[test]
    fn revoked_wins_over_a_pending_re_upload() {
        let (_dir, store) = store();
        store.upload("hugo", &files(YAML, COMPOSE), "ann").unwrap();
        approve(&store);
        let changed = "services:\n  web:\n    image: nginx:alpine\n";
        store.upload("hugo", &files(YAML, changed), "ann").unwrap();
        store.review("hugo", Review::Revoke, "bob", None).unwrap();
        let meta = store.get("hugo").unwrap();
        assert_eq!(meta.status(), UploadStatus::Revoked);
        assert!(meta.pending.is_some());
    }

    #[test]
    fn upload_is_pending_until_approved_and_survives_a_new_store() {
        let (dir, store) = store();
        let status = store.upload("hugo", &files(YAML, COMPOSE), "ann").unwrap();
        assert_eq!(status, UploadStatus::Pending);
        assert!(store.load().is_empty());
        approve(&store);

        let reopened = BlueprintStore::new(dir.path());
        let loaded = reopened.load();
        assert!(loaded.contains_key("hugo") && !loaded["hugo"].revoked);
        assert_eq!(
            reopened.get("hugo").unwrap().status(),
            UploadStatus::Approved
        );
    }

    #[test]
    fn uploader_cannot_review_own_version() {
        let (_dir, store) = store();
        store.upload("hugo", &files(YAML, COMPOSE), "ann").unwrap();
        let err = store
            .review("hugo", Review::Approve, "ann", None)
            .unwrap_err();
        assert!(matches!(err, AppError::ScopeAccessDenied(_)));
        assert_eq!(store.get("hugo").unwrap().status(), UploadStatus::Pending);
    }

    #[test]
    fn denied_compose_and_bad_names_store_nothing() {
        let (_dir, store) = store();
        let privileged = "services:\n  web:\n    image: nginx\n    privileged: true\n";
        assert!(store
            .upload("hugo", &files(YAML, privileged), "ann")
            .is_err());
        assert!(store.upload("../x", &files(YAML, COMPOSE), "ann").is_err());
        let mut escaping = files(YAML, COMPOSE);
        escaping.push(file("../evil", "x"));
        assert!(store.upload("hugo", &escaping, "ann").is_err());
        assert!(store.list().is_empty());
    }

    #[test]
    fn compose_change_needs_approval_and_keeps_old_version() {
        let (_dir, store) = store();
        store.upload("hugo", &files(YAML, COMPOSE), "ann").unwrap();
        approve(&store);
        let changed = "services:\n  web:\n    image: caddy\n";
        let status = store.upload("hugo", &files(YAML, changed), "ann").unwrap();
        assert_eq!(status, UploadStatus::Approved);
        let meta = store.get("hugo").unwrap();
        assert!(meta.pending.is_some());
        let approved = store.files("hugo", VersionKind::Approved).unwrap();
        let compose = approved
            .iter()
            .find(|f| f.name == "docker-compose.yml")
            .unwrap();
        assert_eq!(&*compose.content, COMPOSE.as_bytes());
    }

    #[test]
    fn action_change_needs_approval() {
        let (_dir, store) = store();
        store.upload("hugo", &files(YAML, COMPOSE), "ann").unwrap();
        approve(&store);
        let yaml = YAML.replace(
            "actions: {}",
            "actions: {post_create: {description: d, commands: {web: [ls]}}}",
        );
        store.upload("hugo", &files(&yaml, COMPOSE), "ann").unwrap();
        assert!(store.get("hugo").unwrap().pending.is_some());
    }

    #[test]
    fn other_changes_take_effect_at_once() {
        let (_dir, store) = store();
        store.upload("hugo", &files(YAML, COMPOSE), "ann").unwrap();
        approve(&store);
        let yaml = YAML.replace("description: d", "description: new");
        store
            .upload("hugo", &files(&yaml, COMPOSE), "carl")
            .unwrap();
        let meta = store.get("hugo").unwrap();
        assert!(meta.pending.is_none());
        assert_eq!(meta.status(), UploadStatus::Approved);
        assert_eq!(store.load()["hugo"].description, "new");
    }

    #[test]
    fn newer_upload_replaces_pending() {
        let (_dir, store) = store();
        store.upload("hugo", &files(YAML, COMPOSE), "ann").unwrap();
        store
            .upload(
                "hugo",
                &files(YAML, "services:\n  web:\n    image: caddy\n"),
                "carl",
            )
            .unwrap();
        assert_eq!(
            store.get("hugo").unwrap().pending.unwrap().uploaded_by,
            "carl"
        );
    }

    #[test]
    fn revoked_stays_loaded_and_flagged() {
        let (_dir, store) = store();
        store.upload("hugo", &files(YAML, COMPOSE), "ann").unwrap();
        approve(&store);
        store.review("hugo", Review::Revoke, "bob", None).unwrap();
        assert!(store.load()["hugo"].revoked);
        assert_eq!(store.get("hugo").unwrap().status(), UploadStatus::Revoked);
        assert!(store.review("hugo", Review::Revoke, "bob", None).is_err());
    }

    #[test]
    fn invalid_stored_version_is_skipped_at_load() {
        let (dir, store) = store();
        store.upload("hugo", &files(YAML, COMPOSE), "ann").unwrap();
        approve(&store);
        std::fs::write(
            dir.path().join("hugo/approved/docker-compose.yml"),
            "services:\n  web:\n    image: x\n    privileged: true\n",
        )
        .unwrap();
        assert!(store.load().is_empty());
    }
}
