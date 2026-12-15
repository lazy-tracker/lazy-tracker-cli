use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::path::{Component, Path};

use rustix::fs::{AtFlags, FileType, Mode, OFlags, mkdirat, openat, renameat, statat, unlinkat};
use rustix::io::Errno;

use crate::skills::SKILL_FILE_NAME;
use crate::skills::remove::{open_dir, open_path};

/// Writes `content` to `<install_dir>/SKILL.md` through directory handles.
///
/// The file is written to an `O_EXCL` temporary file and renamed into place,
/// so a hard link planted at `SKILL.md` is replaced rather than written
/// through (`O_TRUNC` on the path would modify the link target's inode).
/// An existing target must still be a regular file with one link owned by the
/// current user; anything else is refused instead of silently replaced.
///
/// With `no_follow_from` set, every directory below that root is opened with
/// `O_NOFOLLOW` (and created if missing), and the root must be owned by the
/// current user. User and custom scopes pass `None` because dotfile managers
/// symlink directories there.
pub fn write_skill(
    install_dir: &Path,
    no_follow_from: Option<&Path>,
    content: &[u8],
) -> io::Result<()> {
    let dir_fd = open_install_dir(install_dir, no_follow_from)?;
    let name = OsStr::new(SKILL_FILE_NAME);
    check_existing_target(&dir_fd, name, install_dir)?;

    let tmp_name = format!(".{SKILL_FILE_NAME}.{}.tmp", std::process::id());
    let tmp = OsStr::new(&tmp_name);
    let fd = openat(
        &dir_fd,
        tmp,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o644),
    )?;
    let result = File::from(fd)
        .write_all(content)
        .and_then(|()| renameat(&dir_fd, tmp, &dir_fd, name).map_err(io::Error::from));
    if result.is_err() {
        let _ = unlinkat(&dir_fd, tmp, AtFlags::empty());
    }
    result
}

fn open_install_dir(install_dir: &Path, no_follow_from: Option<&Path>) -> io::Result<OwnedFd> {
    let Some(root) = no_follow_from else {
        std::fs::create_dir_all(install_dir)?;
        return open_path(install_dir);
    };
    let relative = install_dir
        .strip_prefix(root)
        .map_err(|_| io::Error::other("skill directory is outside the repository"))?;
    let mut fd = open_path(root)?;
    let root_stat = rustix::fs::fstat(&fd)?;
    if root_stat.st_uid != current_euid() {
        return Err(io::Error::other(format!(
            "Refusing to write into a repository owned by another user: {}",
            root.display()
        )));
    }
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return Err(io::Error::other("invalid skill directory"));
        };
        match mkdirat(&fd, part, Mode::from_raw_mode(0o755)) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(err) => return Err(err.into()),
        }
        fd = open_dir(&fd, part)?;
    }
    Ok(fd)
}

fn check_existing_target(dir_fd: &OwnedFd, name: &OsStr, install_dir: &Path) -> io::Result<()> {
    let stat = match statat(dir_fd, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(Errno::NOENT) => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    let path = install_dir.join(name);
    match FileType::from_raw_mode(stat.st_mode) {
        FileType::Symlink => Err(io::Error::other(format!(
            "Refusing to write through symlink: {}",
            path.display()
        ))),
        FileType::RegularFile if stat.st_nlink == 1 && stat.st_uid == current_euid() => Ok(()),
        FileType::RegularFile => Err(io::Error::other(format!(
            "Refusing to overwrite a file that is hard-linked or owned by another user: {}",
            path.display()
        ))),
        _ => Err(io::Error::other(format!(
            "Refusing to overwrite what is not a regular file: {}",
            path.display()
        ))),
    }
}

fn current_euid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, symlink};

    use super::*;

    fn skill_dir(root: &Path) -> std::path::PathBuf {
        root.join(".claude/skills/lazy-tracker-cli")
    }

    #[test]
    fn creates_missing_directories_and_writes_the_content() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = skill_dir(tmp.path());

        write_skill(&dir, Some(tmp.path()), b"new").unwrap();

        assert_eq!(fs::read(dir.join(SKILL_FILE_NAME)).unwrap(), b"new");
    }

    #[test]
    fn replaces_an_existing_regular_file_without_leaving_a_temporary_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = skill_dir(tmp.path());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(SKILL_FILE_NAME), "old").unwrap();

        write_skill(&dir, Some(tmp.path()), b"new").unwrap();

        assert_eq!(fs::read(dir.join(SKILL_FILE_NAME)).unwrap(), b"new");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[test]
    fn refuses_a_hard_linked_target_and_leaves_the_other_link_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = skill_dir(tmp.path());
        fs::create_dir_all(&dir).unwrap();
        let victim = tmp.path().join("victim");
        fs::write(&victim, "keep me").unwrap();
        fs::hard_link(&victim, dir.join(SKILL_FILE_NAME)).unwrap();

        let err = write_skill(&dir, Some(tmp.path()), b"new").unwrap_err();

        assert!(err.to_string().contains("hard-linked"));
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep me");
        assert_eq!(fs::metadata(&victim).unwrap().nlink(), 2);
    }

    #[test]
    fn refuses_a_symlinked_target() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = skill_dir(tmp.path());
        fs::create_dir_all(&dir).unwrap();
        let victim = tmp.path().join("victim");
        fs::write(&victim, "keep me").unwrap();
        symlink(&victim, dir.join(SKILL_FILE_NAME)).unwrap();

        let err = write_skill(&dir, None, b"new").unwrap_err();

        assert!(err.to_string().contains("symlink"));
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep me");
    }

    #[test]
    fn refuses_a_symlinked_directory_below_the_root() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        symlink(outside.path(), tmp.path().join(".claude")).unwrap();

        let result = write_skill(&skill_dir(tmp.path()), Some(tmp.path()), b"new");

        assert!(result.is_err());
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    }

    #[test]
    fn follows_a_symlinked_directory_when_no_root_is_given() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        fs::create_dir_all(&real).unwrap();
        let link = tmp.path().join("link");
        symlink(&real, &link).unwrap();

        write_skill(&link, None, b"new").unwrap();

        assert_eq!(fs::read(real.join(SKILL_FILE_NAME)).unwrap(), b"new");
    }
}
