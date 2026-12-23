//! Migration from the Bun release, which kept settings (and, outside macOS,
//! tokens) in a `conf` file: `{ "config": {...}, "tokens"?: {...} }`.

use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::auth::store::TokenStore;
use crate::auth::token::TokenData;
use crate::config::paths::{self, write_private_atomic};
use crate::config::settings::Settings;
use crate::error::StoreError;

const LEGACY_DIR_NAME: &str = "lazy-tracker-cli-nodejs";

pub fn legacy_path(home: Option<&Path>, xdg_config_home: Option<&str>) -> Option<PathBuf> {
    let base = if cfg!(target_os = "macos") {
        home.map(|h| h.join("Library/Preferences"))
    } else {
        paths::xdg_base(xdg_config_home, home)
    };
    base.map(|b| b.join(LEGACY_DIR_NAME).join("config.json"))
}

/// Reads the legacy file only if it is ours. The legacy directory may sit in
/// a shared XDG base, so another user's file there could carry their tokens or
/// `apiUrl`. Ownership is compared with `config_dir`, which `lt` creates for
/// itself, because std offers no way to ask for the current uid.
fn is_trusted(meta: &fs::Metadata, owner_uid: u32) -> bool {
    meta.mode() & 0o022 == 0 && meta.uid() == owner_uid
}

fn read(path: &Path, config_dir: &Path) -> io::Result<Option<Map<String, Value>>> {
    let mut file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    paths::ensure_private_dir(config_dir)?;
    let meta = file.metadata()?;
    if !is_trusted(&meta, fs::metadata(config_dir)?.uid()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} is not owned by you or is writable by others",
                path.display()
            ),
        ));
    }
    let mut raw = String::new();
    file.read_to_string(&mut raw)?;
    match serde_json::from_str::<Value>(&raw) {
        Ok(Value::Object(map)) => Ok(Some(map)),
        _ => Ok(None),
    }
}

pub fn migrate_settings(legacy: &Path, settings_path: &Path) -> io::Result<bool> {
    if settings_path.exists() {
        return Ok(false);
    }
    let config_dir = settings_path.parent().unwrap_or_else(|| Path::new("."));
    let Some(file) = read(legacy, config_dir)? else {
        return Ok(false);
    };
    let Some(config) = file.get("config") else {
        return Ok(false);
    };
    let field = |key: &str| config.get(key).and_then(Value::as_str).map(str::to_owned);
    let settings = Settings {
        api_url: field("apiUrl"),
        default_team: field("defaultTeam"),
        default_project: field("defaultProject"),
    };
    settings.save(settings_path)?;
    Ok(true)
}

#[derive(Debug)]
pub enum TokenMigration {
    Nothing,
    Moved,
    /// The store already had credentials, or the legacy tokens could not be
    /// parsed; the plaintext copy was dropped.
    DroppedDuplicate,
    Deferred(StoreError),
}

pub fn has_tokens(legacy: &Path, config_dir: &Path) -> bool {
    matches!(read(legacy, config_dir), Ok(Some(file)) if file.contains_key("tokens"))
}

pub fn migrate_tokens(
    legacy: &Path,
    config_dir: &Path,
    store: &dyn TokenStore,
) -> io::Result<TokenMigration> {
    let Some(file) = read(legacy, config_dir)? else {
        return Ok(TokenMigration::Nothing);
    };
    let Some(raw_tokens) = file.get("tokens") else {
        return Ok(TokenMigration::Nothing);
    };
    let Ok(mut tokens) = serde_json::from_value::<TokenData>(raw_tokens.clone()) else {
        remove_tokens(legacy, config_dir)?;
        return Ok(TokenMigration::DroppedDuplicate);
    };

    // The Bun release never wrote an origin, so one here was planted.
    tokens.api_origin = None;

    match store.load() {
        Ok(None) => match store.save(&tokens) {
            Ok(()) => {
                remove_tokens(legacy, config_dir)?;
                Ok(TokenMigration::Moved)
            }
            Err(e) => Ok(TokenMigration::Deferred(e)),
        },
        Ok(Some(_)) => {
            remove_tokens(legacy, config_dir)?;
            Ok(TokenMigration::DroppedDuplicate)
        }
        Err(e) => Ok(TokenMigration::Deferred(e)),
    }
}

/// Rewriting replaces the file with one we own, so a file that failed the
/// ownership check must stay untouched or it would pass the next time.
pub fn remove_tokens(legacy: &Path, config_dir: &Path) -> io::Result<()> {
    let Some(mut file) = read(legacy, config_dir)? else {
        return Ok(());
    };
    if file.remove("tokens").is_none() {
        return Ok(());
    }
    let mut json = serde_json::to_vec_pretty(&Value::Object(file)).map_err(io::Error::other)?;
    json.push(b'\n');
    write_private_atomic(legacy, &json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::store::memory::MemoryStore;

    const LEGACY: &str = r#"{
  "config": { "apiUrl": "https://old.example", "defaultTeam": "core" },
  "tokens": { "accessToken": "a", "refreshToken": "r", "expiresAt": 1, "scope": "read write" },
  "__internal__": { "migrations": { "version": "0.1.4" } }
}"#;

    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn setup() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let legacy = tmp.path().join("legacy/config.json");
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        set_mode(legacy.parent().unwrap(), 0o700);
        fs::write(&legacy, LEGACY).unwrap();
        set_mode(&legacy, 0o600);
        (tmp, legacy)
    }

    fn config_dir(tmp: &tempfile::TempDir) -> PathBuf {
        tmp.path().join("cfg")
    }

    fn legacy_json(tmp: &tempfile::TempDir, path: &Path) -> Map<String, Value> {
        read(path, &config_dir(tmp)).unwrap().unwrap()
    }

    fn other_tokens() -> TokenData {
        TokenData {
            access_token: "newer".into(),
            refresh_token: "newer-r".into(),
            expires_at: 2,
            refresh_token_expires_at: None,
            api_origin: None,
        }
    }

    #[test]
    fn legacy_config_section_becomes_the_new_settings_file() {
        let (tmp, legacy) = setup();
        let settings_path = tmp.path().join("new/config.json");

        assert!(migrate_settings(&legacy, &settings_path).unwrap());
        let settings = Settings::load(&settings_path).unwrap();
        assert_eq!(settings.api_url.as_deref(), Some("https://old.example"));
        assert_eq!(settings.default_team.as_deref(), Some("core"));
    }

    #[test]
    fn an_existing_settings_file_is_not_overwritten() {
        let (tmp, legacy) = setup();
        let settings_path = tmp.path().join("config.json");
        fs::write(&settings_path, "{}").unwrap();

        assert!(!migrate_settings(&legacy, &settings_path).unwrap());
        assert_eq!(fs::read_to_string(&settings_path).unwrap(), "{}");
    }

    #[test]
    fn legacy_tokens_move_into_an_empty_store_and_leave_the_file() {
        let (tmp, legacy) = setup();
        let store = MemoryStore::default();

        let outcome = migrate_tokens(&legacy, &config_dir(&tmp), &store).unwrap();
        assert!(matches!(outcome, TokenMigration::Moved));
        assert_eq!(store.current().unwrap().access_token, "a");
        let remaining = legacy_json(&tmp, &legacy);
        assert!(!remaining.contains_key("tokens"));
        assert!(remaining.contains_key("config"));
        assert!(remaining.contains_key("__internal__"));
    }

    #[test]
    fn existing_store_credentials_win_and_the_plaintext_copy_is_dropped() {
        let (tmp, legacy) = setup();
        let store = MemoryStore::with(other_tokens());

        let outcome = migrate_tokens(&legacy, &config_dir(&tmp), &store).unwrap();
        assert!(matches!(outcome, TokenMigration::DroppedDuplicate));
        assert_eq!(store.current(), Some(other_tokens()));
        assert!(!legacy_json(&tmp, &legacy).contains_key("tokens"));
    }

    #[test]
    fn an_unavailable_store_leaves_the_legacy_file_untouched() {
        let (tmp, legacy) = setup();
        let before = fs::read_to_string(&legacy).unwrap();

        let outcome =
            migrate_tokens(&legacy, &config_dir(&tmp), &MemoryStore::unavailable()).unwrap();
        assert!(matches!(outcome, TokenMigration::Deferred(_)));
        assert_eq!(fs::read_to_string(&legacy).unwrap(), before);
    }

    #[test]
    fn removing_tokens_keeps_the_rest_of_the_legacy_file() {
        let (tmp, legacy) = setup();
        remove_tokens(&legacy, &config_dir(&tmp)).unwrap();

        let remaining = legacy_json(&tmp, &legacy);
        assert!(!remaining.contains_key("tokens"));
        assert!(remaining.contains_key("config"));
    }

    #[test]
    fn nothing_happens_without_a_legacy_file() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("absent.json");
        let dir = config_dir(&tmp);
        assert!(matches!(
            migrate_tokens(&missing, &dir, &MemoryStore::default()).unwrap(),
            TokenMigration::Nothing
        ));
        remove_tokens(&missing, &dir).unwrap();
        assert!(!missing.exists());
    }

    #[test]
    fn a_legacy_file_others_can_write_is_not_migrated_and_stays_untouched() {
        let (tmp, legacy) = setup();
        set_mode(&legacy, 0o664);
        let before = fs::read_to_string(&legacy).unwrap();
        let store = MemoryStore::default();
        let settings_path = config_dir(&tmp).join("config.json");

        assert!(migrate_tokens(&legacy, &config_dir(&tmp), &store).is_err());
        assert!(migrate_settings(&legacy, &settings_path).is_err());
        assert!(remove_tokens(&legacy, &config_dir(&tmp)).is_err());
        assert!(!has_tokens(&legacy, &config_dir(&tmp)));
        assert_eq!(store.current(), None);
        assert!(!settings_path.exists());
        assert_eq!(fs::read_to_string(&legacy).unwrap(), before);
    }

    #[test]
    fn a_legacy_file_others_can_only_read_is_migrated() {
        let (tmp, legacy) = setup();
        set_mode(&legacy, 0o644);
        let store = MemoryStore::default();

        let outcome = migrate_tokens(&legacy, &config_dir(&tmp), &store).unwrap();
        assert!(matches!(outcome, TokenMigration::Moved));
        assert_eq!(store.current().unwrap().access_token, "a");
    }

    #[test]
    fn a_legacy_file_writable_only_by_other_users_is_refused_and_stays_untouched() {
        let (tmp, legacy) = setup();
        set_mode(&legacy, 0o602);
        let before = fs::read_to_string(&legacy).unwrap();
        let store = MemoryStore::default();

        assert!(migrate_tokens(&legacy, &config_dir(&tmp), &store).is_err());
        assert!(remove_tokens(&legacy, &config_dir(&tmp)).is_err());
        assert_eq!(store.current(), None);
        assert_eq!(fs::read_to_string(&legacy).unwrap(), before);
    }

    #[test]
    fn a_legacy_file_belonging_to_another_uid_is_not_trusted() {
        let (_tmp, legacy) = setup();
        let meta = fs::metadata(&legacy).unwrap();
        assert!(is_trusted(&meta, meta.uid()));
        assert!(!is_trusted(&meta, meta.uid().wrapping_add(1)));
    }

    #[test]
    fn an_origin_planted_in_legacy_tokens_is_not_carried_over() {
        let (tmp, legacy) = setup();
        let planted = fs::read_to_string(&legacy).unwrap().replace(
            r#""scope": "read write""#,
            r#""apiOrigin": "https://evil.example""#,
        );
        fs::write(&legacy, planted).unwrap();
        let store = MemoryStore::default();

        migrate_tokens(&legacy, &config_dir(&tmp), &store).unwrap();
        assert_eq!(store.current().unwrap().api_origin, None);
    }
}
