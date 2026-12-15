use std::io;
use std::os::fd::OwnedFd;
use std::path::{Component, Path};

use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, openat, statat, unlinkat};

use crate::skills::SKILL_FILE_NAME;

#[derive(Debug, PartialEq, Eq)]
pub enum Removed {
    Directory,
    FileOnly,
}

/// Removes through directory handles because re-checking the path just before
/// removing would only narrow the swap window, not close it.
///
/// With `no_follow_from` set, every directory below that root down to
/// `install_dir` is opened with `O_NOFOLLOW`, so a component swapped for a
/// symlink after the caller's checks fails the open instead of redirecting the
/// removal. The root itself and the components above it are followed, so the
/// root must be trusted. User and custom scopes pass `None` because dotfile
/// managers symlink directories there.
pub fn remove_skill(install_dir: &Path, no_follow_from: Option<&Path>) -> io::Result<Removed> {
    let (Some(parent), Some(name)) = (install_dir.parent(), install_dir.file_name()) else {
        return Err(io::Error::other("invalid skill directory"));
    };
    let parent_fd = open_parent(parent, no_follow_from)?;
    let is_link = no_follow_from.is_none() && is_symlink_at(&parent_fd, name);
    let dir_fd = if is_link {
        openat(
            &parent_fd,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?
    } else {
        open_dir(&parent_fd, name)?
    };

    let mut only_skill_file = true;
    for entry in Dir::read_from(&dir_fd)? {
        let entry = entry?;
        let entry_name = entry.file_name().to_bytes();
        if entry_name == b"." || entry_name == b".." {
            continue;
        }
        only_skill_file &= entry_name == SKILL_FILE_NAME.as_bytes();
    }

    if !only_skill_file {
        unlinkat(&dir_fd, SKILL_FILE_NAME, AtFlags::empty())?;
        return Ok(Removed::FileOnly);
    }
    if is_link {
        unlinkat(&parent_fd, name, AtFlags::empty())?;
    } else {
        unlinkat(&dir_fd, SKILL_FILE_NAME, AtFlags::empty())?;
        unlinkat(&parent_fd, name, AtFlags::REMOVEDIR)?;
    }
    Ok(Removed::Directory)
}

fn is_symlink_at(parent: &OwnedFd, name: &std::ffi::OsStr) -> bool {
    statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)
        .is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::Symlink)
}

fn open_parent(parent: &Path, no_follow_from: Option<&Path>) -> io::Result<OwnedFd> {
    let Some(root) = no_follow_from else {
        return open_path(parent);
    };
    let relative = parent
        .strip_prefix(root)
        .map_err(|_| io::Error::other("skill directory is outside the repository"))?;
    let mut fd = open_path(root)?;
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return Err(io::Error::other("invalid skill directory"));
        };
        fd = open_dir(&fd, part)?;
    }
    Ok(fd)
}

pub(super) fn open_path(path: &Path) -> io::Result<OwnedFd> {
    Ok(rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?)
}

pub(super) fn open_dir(parent: &OwnedFd, name: &std::ffi::OsStr) -> io::Result<OwnedFd> {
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

    #[test]
    fn unlinks_a_symlinked_skill_directory_and_keeps_its_target() {
        let home = tempfile::tempdir().unwrap();
        let dotfiles = tempfile::tempdir().unwrap();
        fs::write(dotfiles.path().join(SKILL_FILE_NAME), "x").unwrap();
        fs::create_dir_all(home.path().join(".claude/skills")).unwrap();
        symlink(dotfiles.path(), skill_dir(home.path())).unwrap();

        let removed = remove_skill(&skill_dir(home.path()), None).unwrap();

        assert_eq!(removed, Removed::Directory);
        assert!(!skill_dir(home.path()).exists());
        assert!(dotfiles.path().join(SKILL_FILE_NAME).exists());
    }

    #[test]
    fn removes_only_the_skill_file_through_a_symlinked_directory_with_other_files() {
        let home = tempfile::tempdir().unwrap();
        let dotfiles = tempfile::tempdir().unwrap();
        fs::write(dotfiles.path().join(SKILL_FILE_NAME), "x").unwrap();
        fs::write(dotfiles.path().join("other.md"), "y").unwrap();
        fs::create_dir_all(home.path().join(".claude/skills")).unwrap();
        symlink(dotfiles.path(), skill_dir(home.path())).unwrap();

        let removed = remove_skill(&skill_dir(home.path()), None).unwrap();

        assert_eq!(removed, Removed::FileOnly);
        assert!(!dotfiles.path().join(SKILL_FILE_NAME).exists());
        assert!(dotfiles.path().join("other.md").exists());
    }

    #[test]
    fn refuses_when_the_no_follow_root_does_not_contain_the_skill_directory() {
        let repo = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let dir = skill_dir(elsewhere.path());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(SKILL_FILE_NAME), "x").unwrap();

        let result = remove_skill(&dir, Some(repo.path()));

        assert!(result.is_err());
        assert!(dir.join(SKILL_FILE_NAME).exists());
    }
}
