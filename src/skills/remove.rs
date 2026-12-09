use std::io;
use std::os::fd::OwnedFd;
use std::path::{Component, Path};

use rustix::fs::{AtFlags, Dir, Mode, OFlags, openat, unlinkat};

use crate::skills::SKILL_FILE_NAME;

#[derive(Debug, PartialEq, Eq)]
pub enum Removed {
    /// The skill directory held only the skill file and was removed with it.
    Directory,
    /// Other files shared the directory, so only the skill file was removed.
    FileOnly,
}

/// Removes the skill file, and its directory if nothing else is in it,
/// through directory handles instead of path names.
///
/// With `no_follow_from` set, every directory from that root down to
/// `install_dir` is opened with `O_NOFOLLOW`, so a component swapped for a
/// symlink after the caller's checks (while the confirmation prompt was
/// waiting, say) fails the open instead of redirecting the removal. A path
/// re-check just before `remove_dir_all` would only narrow that window.
pub fn remove_skill(install_dir: &Path, no_follow_from: Option<&Path>) -> io::Result<Removed> {
    let (Some(parent), Some(name)) = (install_dir.parent(), install_dir.file_name()) else {
        return Err(io::Error::other("invalid skill directory"));
    };
    let parent_fd = open_parent(parent, no_follow_from)?;
    let dir_fd = open_dir(&parent_fd, name)?;

    let mut only_skill_file = true;
    for entry in Dir::read_from(&dir_fd)? {
        let entry = entry?;
        let entry_name = entry.file_name().to_bytes();
        if entry_name == b"." || entry_name == b".." {
            continue;
        }
        only_skill_file &= entry_name == SKILL_FILE_NAME.as_bytes();
    }

    unlinkat(&dir_fd, SKILL_FILE_NAME, AtFlags::empty())?;
    if !only_skill_file {
        return Ok(Removed::FileOnly);
    }
    unlinkat(&parent_fd, name, AtFlags::REMOVEDIR)?;
    Ok(Removed::Directory)
}

fn open_parent(parent: &Path, no_follow_from: Option<&Path>) -> io::Result<OwnedFd> {
    let Some(root) = no_follow_from.filter(|root| parent.starts_with(root)) else {
        return open_path(parent);
    };
    let mut fd = open_path(root)?;
    for component in parent.strip_prefix(root).unwrap_or(parent).components() {
        let Component::Normal(part) = component else {
            return Err(io::Error::other("invalid skill directory"));
        };
        fd = open_dir(&fd, part)?;
    }
    Ok(fd)
}

fn open_path(path: &Path) -> io::Result<OwnedFd> {
    Ok(rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?)
}

fn open_dir(parent: &OwnedFd, name: &std::ffi::OsStr) -> io::Result<OwnedFd> {
    Ok(openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;

    fn skill_dir(root: &Path) -> std::path::PathBuf {
        root.join(".claude/skills/lazy-tracker-cli")
    }

    #[test]
    fn removes_the_directory_when_only_the_skill_file_is_in_it() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = skill_dir(tmp.path());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(SKILL_FILE_NAME), "x").unwrap();

        let removed = remove_skill(&dir, Some(tmp.path())).unwrap();

        assert_eq!(removed, Removed::Directory);
        assert!(!dir.exists());
    }

    #[test]
    fn keeps_the_directory_when_other_files_are_in_it() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = skill_dir(tmp.path());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(SKILL_FILE_NAME), "x").unwrap();
        fs::write(dir.join("other.md"), "y").unwrap();

        let removed = remove_skill(&dir, Some(tmp.path())).unwrap();

        assert_eq!(removed, Removed::FileOnly);
        assert!(!dir.join(SKILL_FILE_NAME).exists());
        assert!(dir.join("other.md").exists());
    }

    #[test]
    fn refuses_a_symlinked_ancestor_and_leaves_its_target_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let victim = outside.path().join("skills/lazy-tracker-cli");
        fs::create_dir_all(&victim).unwrap();
        fs::write(victim.join(SKILL_FILE_NAME), "x").unwrap();
        symlink(outside.path(), tmp.path().join(".claude")).unwrap();

        let result = remove_skill(&skill_dir(tmp.path()), Some(tmp.path()));

        assert!(result.is_err());
        assert!(victim.join(SKILL_FILE_NAME).exists());
    }

    #[test]
    fn refuses_a_symlinked_skill_directory_and_leaves_its_target_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join(SKILL_FILE_NAME), "x").unwrap();
        fs::create_dir_all(tmp.path().join(".claude/skills")).unwrap();
        symlink(outside.path(), skill_dir(tmp.path())).unwrap();

        let result = remove_skill(&skill_dir(tmp.path()), Some(tmp.path()));

        assert!(result.is_err());
        assert!(outside.path().join(SKILL_FILE_NAME).exists());
    }

    #[test]
    fn follows_symlinks_above_the_no_follow_root() {
        let real = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let dir = skill_dir(real.path());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(SKILL_FILE_NAME), "x").unwrap();
        symlink(real.path().join(".claude"), home.path().join(".claude")).unwrap();

        let removed = remove_skill(&skill_dir(home.path()), None).unwrap();

        assert_eq!(removed, Removed::Directory);
        assert!(!dir.exists());
    }
}
