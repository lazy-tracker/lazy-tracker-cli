use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::config::settings::Settings;
use crate::error::CliError;

pub const PROJECT_FILE_NAME: &str = ".lazy-tracker.json";

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PartialProject {
    pub team: Option<String>,
    pub project: Option<String>,
    pub path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamProject {
    pub team: String,
    pub project: String,
    pub from_file: Option<PathBuf>,
}

const MAX_PROJECT_FILE_BYTES: u64 = 64 * 1024;

/// Only `team` and `project` are read. The API URL is deliberately ignored so
/// a committed file cannot redirect where the bearer token is sent.
///
/// With `owner`, the file must belong to that user and be closed to writes by
/// everyone; this is checked on the opened handle, before the content is
/// parsed, so a planted broken file is reported as untrusted.
fn read_project_file(path: &Path, owner: Option<u32>) -> Result<Option<PartialProject>, CliError> {
    let broken = |reason: String| {
        CliError::usage(format!(
            "Cannot use {}: {reason}. Fix or remove the file.",
            path.display()
        ))
    };
    // O_NONBLOCK: opening a FIFO would otherwise block until a writer shows up.
    let file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(broken(e.to_string())),
    };
    let metadata = file.metadata().map_err(|e| broken(e.to_string()))?;
    if !metadata.is_file() {
        return Err(broken("not a regular file".to_owned()));
    }
    if owner.is_some_and(|owner| !is_trusted(&metadata, owner)) {
        return Err(untrusted(path));
    }
    let mut content = String::new();
    file.take(MAX_PROJECT_FILE_BYTES + 1)
        .read_to_string(&mut content)
        .map_err(|e| broken(e.to_string()))?;
    if content.len() as u64 > MAX_PROJECT_FILE_BYTES {
        return Err(broken("larger than 64 KiB".to_owned()));
    }
    let parsed: Value = serde_json::from_str(&content).map_err(|e| broken(e.to_string()))?;
    let field = |key: &str| match parsed.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(broken(format!("\"{key}\" must be a string"))),
    };
    let found = PartialProject {
        team: field("team")?,
        project: field("project")?,
        path: Some(path.to_path_buf()),
    };
    Ok((found.team.is_some() || found.project.is_some()).then_some(found))
}

pub struct ProjectFileSearch<'a> {
    pub cwd: &'a Path,
    pub home: Option<&'a Path>,
    pub explicit: Option<&'a Path>,
    /// The effective uid: files and directories found by the search must be its own.
    pub user: u32,
}

/// Group write is allowed, as in `ensure_private_dir`: umask 002 gives it to
/// every checkout, and rejecting it would refuse most repositories.
fn is_trusted(meta: &fs::Metadata, user: u32) -> bool {
    meta.uid() == user && meta.mode() & 0o002 == 0
}

fn untrusted(path: &Path) -> CliError {
    CliError::usage(format!(
        "Refusing {}: it or the directory holding it belongs to another user or is writable by everyone, or it is hard-linked. Pass --team and --project, or set LT_PROJECT_FILE.",
        path.display()
    ))
}

fn trusted_dir(dir: &Path, user: u32) -> bool {
    fs::metadata(dir).is_ok_and(|meta| is_trusted(&meta, user))
}

/// Walks up to the git root, or HOME outside a repository. A file in a parent
/// of the repository is never picked up implicitly, because anyone who can
/// write there (a shared `/tmp`, an enclosing checkout) would otherwise choose
/// the project that updates and deletes act on.
///
/// A `.git` or project file that another user could have placed (it, or the
/// directory holding it, is not the user's own or is writable by everyone) is
/// refused loudly: skipping it would silently move the boundary or fall back
/// to the default project.
pub fn find_project_file(search: &ProjectFileSearch) -> Result<Option<PartialProject>, CliError> {
    if let Some(path) = search.explicit {
        return match read_project_file(path, None)? {
            Some(found) => Ok(Some(found)),
            None if path.exists() => Ok(None),
            None => Err(CliError::usage(format!(
                "LT_PROJECT_FILE points to a missing file: {}",
                path.display()
            ))),
        };
    }
    let mut boundary = search.cwd;
    for dir in search.cwd.ancestors() {
        let git_path = dir.join(".git");
        if let Ok(git) = fs::symlink_metadata(&git_path) {
            // A hard link keeps the owner of the file it points to, so the
            // owner check alone would accept a link to one of the user's files.
            let hard_linked = git.is_file() && git.nlink() > 1;
            if git.uid() != search.user || hard_linked || !trusted_dir(dir, search.user) {
                return Err(untrusted(&git_path));
            }
            boundary = dir;
            break;
        }
        if Some(dir) == search.home {
            boundary = dir;
            break;
        }
    }
    for dir in search.cwd.ancestors() {
        let path = dir.join(PROJECT_FILE_NAME);
        if fs::symlink_metadata(&path).is_ok() && !trusted_dir(dir, search.user) {
            return Err(untrusted(&path));
        }
        if let Some(found) = read_project_file(&path, Some(search.user))? {
            return Ok(Some(found));
        }
        if dir == boundary {
            break;
        }
    }
    Ok(None)
}

pub fn resolve_team_project(
    team: Option<&str>,
    project: Option<&str>,
    search: &ProjectFileSearch,
    settings: &Settings,
) -> Result<Option<TeamProject>, CliError> {
    let given = |value: Option<&str>| value.is_some_and(|v| !v.is_empty());
    // The file cannot change the outcome here, so a broken or refused one
    // (such as a `.git` planted in a shared /tmp) must not block the command.
    let file = if given(team) && given(project) {
        PartialProject::default()
    } else {
        find_project_file(search)?.unwrap_or_default()
    };
    let pick = |cli: Option<&str>, file: Option<&String>, global: Option<&String>| {
        [
            (cli, false),
            (file.map(String::as_str), true),
            (global.map(String::as_str), false),
        ]
        .into_iter()
        .find_map(|(value, from_file)| value.filter(|v| !v.is_empty()).map(|v| (v, from_file)))
        .map(|(value, from_file)| (value.to_owned(), from_file))
    };
    let team = pick(team, file.team.as_ref(), settings.default_team.as_ref());
    let project = pick(
        project,
        file.project.as_ref(),
        settings.default_project.as_ref(),
    );
    Ok(team
        .zip(project)
        .map(
            |((team, team_from_file), (project, project_from_file))| TeamProject {
                team,
                project,
                from_file: (team_from_file || project_from_file)
                    .then(|| file.path.clone())
                    .flatten(),
            },
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::paths::current_euid;
    use std::os::unix::fs::PermissionsExt;

    fn write(dir: &Path, content: &str) {
        fs::write(dir.join(PROJECT_FILE_NAME), content).unwrap();
    }

    fn search(cwd: &Path) -> ProjectFileSearch<'_> {
        ProjectFileSearch {
            cwd,
            home: None,
            explicit: None,
            user: current_euid(),
        }
    }

    fn repo(root: &Path) -> std::path::PathBuf {
        let repo = root.join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        repo
    }

    #[test]
    fn the_nearest_ancestor_file_inside_the_repository_is_used() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path());
        let nested = repo.join("a/b");
        fs::create_dir_all(&nested).unwrap();
        write(&repo, r#"{"team":"root-team","project":"root-proj"}"#);
        write(&repo.join("a"), r#"{"team":"a-team"}"#);

        let found = find_project_file(&search(&nested)).unwrap().unwrap();
        assert_eq!(found.team.as_deref(), Some("a-team"));
        assert_eq!(found.project, None);
    }

    #[test]
    fn a_file_above_the_git_root_is_not_picked_up() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path());
        write(root.path(), r#"{"team":"outer","project":"outer"}"#);

        assert_eq!(find_project_file(&search(&repo)).unwrap(), None);
    }

    #[test]
    fn outside_a_repository_the_search_stops_at_home() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let work = home.join("work");
        fs::create_dir_all(&work).unwrap();
        write(root.path(), r#"{"team":"above-home","project":"p"}"#);
        write(&home, r#"{"team":"home","project":"p"}"#);

        let search = ProjectFileSearch {
            cwd: &work,
            home: Some(&home),
            explicit: None,
            user: current_euid(),
        };
        let found = find_project_file(&search).unwrap().unwrap();
        assert_eq!(found.team.as_deref(), Some("home"));
    }

    #[test]
    fn outside_a_repository_and_home_only_the_current_directory_is_read() {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("tmp/work");
        fs::create_dir_all(&cwd).unwrap();
        write(
            &root.path().join("tmp"),
            r#"{"team":"planted","project":"p"}"#,
        );

        assert_eq!(find_project_file(&search(&cwd)).unwrap(), None);
    }

    #[test]
    fn an_explicit_file_outside_the_repository_is_used() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path());
        write(root.path(), r#"{"team":"shared","project":"mono"}"#);
        let explicit = root.path().join(PROJECT_FILE_NAME);

        let search = ProjectFileSearch {
            cwd: &repo,
            home: None,
            explicit: Some(&explicit),
            user: current_euid(),
        };
        let found = find_project_file(&search).unwrap().unwrap();
        assert_eq!(found.project.as_deref(), Some("mono"));
    }

    #[test]
    fn an_explicit_file_that_does_not_exist_is_an_error() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("nope.json");
        let search = ProjectFileSearch {
            cwd: root.path(),
            home: None,
            explicit: Some(&missing),
            user: current_euid(),
        };
        assert!(matches!(
            find_project_file(&search),
            Err(CliError::Usage(_))
        ));
    }

    #[test]
    fn a_broken_file_is_an_error_naming_the_file() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path());
        write(&repo, "{not json");

        let err = find_project_file(&search(&repo)).unwrap_err();
        let message = err.to_string();
        assert!(message.contains(PROJECT_FILE_NAME));
        assert!(message.contains("Fix or remove the file"));
    }

    #[test]
    fn the_repository_boundary_does_not_depend_on_who_owns_home() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path());
        let sub = repo.join("sub");
        fs::create_dir_all(&sub).unwrap();
        write(&repo, r#"{"team":"t","project":"p"}"#);

        let search = ProjectFileSearch {
            cwd: &sub,
            home: Some(Path::new("/")),
            explicit: None,
            user: current_euid(),
        };
        let found = find_project_file(&search).unwrap().unwrap();
        assert_eq!(found.team.as_deref(), Some("t"));
    }

    #[test]
    fn a_non_string_team_or_project_is_an_error_instead_of_being_ignored() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path());
        write(&repo, r#"{"team":123,"project":"p"}"#);

        let err = find_project_file(&search(&repo)).unwrap_err();
        assert!(err.to_string().contains("\"team\" must be a string"));
    }

    #[test]
    fn a_project_file_that_is_not_a_regular_file_is_refused_without_reading_it() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path());
        fs::create_dir(repo.join(PROJECT_FILE_NAME)).unwrap();

        let err = find_project_file(&search(&repo)).unwrap_err();
        assert!(err.to_string().contains("not a regular file"));
    }

    #[test]
    fn an_oversized_project_file_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path());
        write(&repo, &format!(r#"{{"team":"{}"}}"#, "x".repeat(70_000)));

        let err = find_project_file(&search(&repo)).unwrap_err();
        assert!(err.to_string().contains("larger than 64 KiB"));
    }

    fn as_user(cwd: &Path, user: u32) -> ProjectFileSearch<'_> {
        ProjectFileSearch {
            user,
            ..search(cwd)
        }
    }

    fn chmod(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn a_project_file_another_user_placed_is_refused_before_it_is_parsed() {
        let root = tempfile::tempdir().unwrap();
        write(root.path(), "{not json");

        let err = find_project_file(&as_user(root.path(), current_euid() + 1)).unwrap_err();
        assert!(err.to_string().contains("belongs to another user"));
        assert!(!err.to_string().contains("Fix or remove the file"));
    }

    #[test]
    fn a_project_file_in_a_directory_anyone_can_write_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let shared = root.path().join("tmp");
        fs::create_dir(&shared).unwrap();
        write(&shared, r#"{"team":"planted","project":"p"}"#);
        chmod(&shared, 0o777);

        let err = find_project_file(&search(&shared)).unwrap_err();
        assert!(err.to_string().contains(PROJECT_FILE_NAME));
        assert!(err.to_string().contains("LT_PROJECT_FILE"));
    }

    #[test]
    fn a_project_file_anyone_can_write_is_refused_before_it_is_parsed() {
        let root = tempfile::tempdir().unwrap();
        write(root.path(), "{not json");
        chmod(&root.path().join(PROJECT_FILE_NAME), 0o666);

        let err = find_project_file(&search(root.path())).unwrap_err();
        assert!(err.to_string().contains("writable by everyone"));
        assert!(!err.to_string().contains("Fix or remove the file"));
    }

    #[test]
    fn a_directory_anyone_can_write_without_a_project_file_is_not_an_error() {
        let root = tempfile::tempdir().unwrap();
        let shared = root.path().join("tmp");
        fs::create_dir(&shared).unwrap();
        chmod(&shared, 0o777);

        assert_eq!(find_project_file(&search(&shared)).unwrap(), None);
    }

    #[test]
    fn a_group_writable_checkout_is_trusted() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path());
        write(&repo, r#"{"team":"t","project":"p"}"#);
        chmod(&repo, 0o775);
        chmod(&repo.join(PROJECT_FILE_NAME), 0o664);

        let found = find_project_file(&search(&repo)).unwrap().unwrap();
        assert_eq!(found.team.as_deref(), Some("t"));
    }

    #[test]
    fn an_explicit_file_is_used_whoever_owns_it_and_its_directory() {
        let root = tempfile::tempdir().unwrap();
        let shared = root.path().join("tmp");
        fs::create_dir(&shared).unwrap();
        write(&shared, r#"{"team":"t","project":"p"}"#);
        chmod(&shared, 0o777);
        let explicit = shared.join(PROJECT_FILE_NAME);

        let search = ProjectFileSearch {
            explicit: Some(&explicit),
            ..as_user(root.path(), current_euid() + 1)
        };
        let found = find_project_file(&search).unwrap().unwrap();
        assert_eq!(found.project.as_deref(), Some("p"));
    }

    #[test]
    fn a_git_entry_owned_by_another_user_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path());

        let err = find_project_file(&as_user(&repo, current_euid() + 1)).unwrap_err();
        assert!(err.to_string().contains(".git"));
    }

    #[test]
    fn a_git_entry_in_a_directory_anyone_can_write_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let shared = root.path().join("tmp");
        let work = shared.join("work");
        fs::create_dir_all(shared.join(".git")).unwrap();
        fs::create_dir(&work).unwrap();
        chmod(&shared, 0o777);

        let err = find_project_file(&search(&work)).unwrap_err();
        assert!(err.to_string().contains(".git"));
    }

    #[test]
    fn a_hard_linked_git_file_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let shared = root.path().join("shared");
        let work = shared.join("work");
        fs::create_dir_all(&work).unwrap();
        let elsewhere = root.path().join("some-file");
        fs::write(&elsewhere, "").unwrap();
        fs::hard_link(&elsewhere, shared.join(".git")).unwrap();
        write(&shared, r#"{"team":"t","project":"p"}"#);

        let err = find_project_file(&search(&work)).unwrap_err();
        assert!(err.to_string().contains(".git"));
    }

    #[test]
    fn a_refused_project_file_does_not_block_a_command_given_both_team_and_project() {
        let root = tempfile::tempdir().unwrap();
        let shared = root.path().join("tmp");
        fs::create_dir(&shared).unwrap();
        write(&shared, r#"{"team":"planted","project":"p"}"#);
        chmod(&shared, 0o777);

        let resolved =
            resolve_team_project(Some("t"), Some("p"), &search(&shared), &Settings::default())
                .unwrap()
                .unwrap();
        assert_eq!(resolved.project, "p");
        assert_eq!(resolved.from_file, None);
    }

    #[test]
    fn the_resolved_scope_names_the_project_file_it_came_from() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path());
        write(&repo, r#"{"team":"t","project":"p"}"#);
        let settings = Settings::default();

        let from_file = resolve_team_project(None, None, &search(&repo), &settings)
            .unwrap()
            .unwrap();
        let from_cli = resolve_team_project(Some("t"), Some("p"), &search(&repo), &settings)
            .unwrap()
            .unwrap();
        assert_eq!(from_file.from_file, Some(repo.join(PROJECT_FILE_NAME)));
        assert_eq!(from_cli.from_file, None);
    }

    #[test]
    fn the_api_url_in_a_project_file_is_ignored() {
        let root = tempfile::tempdir().unwrap();
        write(root.path(), r#"{"apiUrl":"https://evil.example"}"#);
        assert_eq!(find_project_file(&search(root.path())).unwrap(), None);
    }

    #[test]
    fn fields_merge_with_cli_over_file_over_settings() {
        let root = tempfile::tempdir().unwrap();
        write(root.path(), r#"{"project":"file-proj"}"#);
        let settings = Settings {
            default_team: Some("global-team".into()),
            default_project: Some("global-proj".into()),
            ..Settings::default()
        };

        let resolved = resolve_team_project(None, None, &search(root.path()), &settings)
            .unwrap()
            .unwrap();
        assert_eq!(resolved.team, "global-team");
        assert_eq!(resolved.project, "file-proj");

        let resolved =
            resolve_team_project(Some("cli-team"), None, &search(root.path()), &settings)
                .unwrap()
                .unwrap();
        assert_eq!(resolved.team, "cli-team");
    }

    #[test]
    fn a_project_file_is_not_consulted_when_cli_gives_both_team_and_project() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path());
        write(&repo, "{not json");

        let resolved =
            resolve_team_project(Some("t"), Some("p"), &search(&repo), &Settings::default())
                .unwrap()
                .unwrap();
        assert_eq!(
            (resolved.team.as_str(), resolved.project.as_str()),
            ("t", "p")
        );
        assert_eq!(resolved.from_file, None);
    }

    #[test]
    fn a_project_file_is_still_consulted_when_cli_gives_only_one_field_or_empty_values() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path());
        write(&repo, "{not json");

        for (team, project) in [(Some("t"), None), (None, Some("p")), (Some(""), Some(""))] {
            assert!(
                resolve_team_project(team, project, &search(&repo), &Settings::default()).is_err(),
                "team={team:?} project={project:?}"
            );
        }
    }

    #[test]
    fn resolution_fails_when_either_field_is_missing() {
        let root = tempfile::tempdir().unwrap();
        let resolved = resolve_team_project(
            Some("team"),
            None,
            &search(root.path()),
            &Settings::default(),
        );
        assert_eq!(resolved.unwrap(), None);
    }
}
