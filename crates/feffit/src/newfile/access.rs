//! Who may open the file that a save puts in the place of another: whoever
//! could open that one, as far as the system lets it, and nobody else.

use std::fs::{self, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, chown};
use std::path::Path;

/// Has the file made with `options` open to its owner alone.
pub(crate) fn private(options: &mut OpenOptions) {
    options.mode(0o600);
}

/// Opens the file at `new`, so far a [`private`] one, to those the one at
/// `old` is open to. Returns what to say where the system does not let it.
pub(crate) fn share(new: &Path, old: &Path) -> Option<String> {
    let lacks = match give(new, old) {
        Ok(lacks) if lacks.is_empty() => return None,
        Ok(lacks) => lacks.join(" and the "),
        Err(e) => format!("permissions ({e})"),
    };
    Some(format!(
        "the new file could not be given the {lacks} of the one it replaced: \
         some who could read or write that one may not be able to now"
    ))
}

/// Who may open a file.
#[derive(Clone)]
struct Access {
    owner: u32,
    group: u32,
    /// Its access list, as the system keeps it, if it has one.
    list: Option<Vec<u8>>,
    mode: u32,
}

impl Access {
    fn of(path: &Path) -> io::Result<Access> {
        let found = fs::metadata(path)?;
        Ok(Access {
            owner: found.uid(),
            group: found.gid(),
            list: list::of(path)?,
            mode: found.mode() & 0o777,
        })
    }

    /// The mode under which a file with the group and the list of `new` is open
    /// to nobody this one is not open to.
    fn mode_with(&self, new: &Access) -> u32 {
        if (new.group, &new.list) == (self.group, &self.list) {
            return self.mode;
        }
        let owner = self.mode & 0o700;
        if new.list.is_some() {
            return owner;
        }
        // Who was in the group or the list can be anybody now, and the reverse.
        let listed = self.list.iter().flat_map(|list| list::but_owner(list));
        let least = listed.fold(self.mode >> 3 & self.mode & 7, |least, may| least & may);
        owner | least << 3 | least
    }
}

/// Gives the file at `new` the access of the one at `old`, and returns what of
/// it the file has not got.
fn give(new: &Path, old: &Path) -> io::Result<Vec<&'static str>> {
    let old = Access::of(old)?;
    // Whether the system refused anything shows in what the file has after it.
    let mut now = Access::of(new)?;
    if now.group != old.group {
        _ = chown(new, None, Some(old.group));
        now = Access::of(new)?;
    }
    // The file can have got a list from its folder.
    let list = old.list.as_deref().filter(|_| now.group == old.group);
    if now.list.as_deref() != list {
        _ = list::set(new, list);
        now = Access::of(new)?;
    }
    let mode = old.mode_with(&now);
    if now.mode != mode {
        _ = fs::set_permissions(new, Permissions::from_mode(mode));
    }
    if now.owner != old.owner {
        _ = chown(new, Some(old.owner), None);
    }
    let now = Access::of(new)?;
    let same = [
        ("owner", now.owner == old.owner),
        ("group", now.group == old.group),
        ("access list", now.list == old.list),
        ("permissions", now.mode == old.mode),
    ];
    let lacks = same.into_iter().filter(|(_, same)| !same);
    Ok(lacks.map(|(what, _)| what).collect())
}

/// The POSIX access list of a file.
#[cfg(target_os = "linux")]
mod list {
    use std::io;
    use std::path::Path;

    use rustix::buffer::spare_capacity;
    use rustix::fs::{XattrFlags, getxattr, removexattr, setxattr};
    use rustix::io::Errno;

    const NAME: &str = "system.posix_acl_access";

    pub(super) fn of(path: &Path) -> io::Result<Option<Vec<u8>>> {
        // As much as an attribute of a file can hold.
        let mut list = Vec::with_capacity(1 << 16);
        match getxattr(path, NAME, spare_capacity(&mut list)) {
            Ok(_) => Ok(Some(list)),
            // The file has none, or its file system knows none.
            Err(Errno::NODATA | Errno::NOTSUP) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub(super) fn set(path: &Path, list: Option<&[u8]>) -> io::Result<()> {
        match list {
            Some(list) => setxattr(path, NAME, list, XattrFlags::empty())?,
            None => removexattr(path, NAME)?,
        }
        Ok(())
    }

    /// What each entry of `list` but the owner's allows. After a word for the
    /// version, one is its kind, what it allows and whom, of 2, 2 and 4 bytes.
    pub(super) fn but_owner(list: &[u8]) -> impl Iterator<Item = u32> {
        const OWNER: u8 = 1;
        let (entries, _) = list.get(4..).unwrap_or_default().as_chunks::<8>();
        let others = entries.iter().filter(|entry| entry[0] != OWNER);
        others.map(|entry| entry[2].into())
    }
}

/// No access list can be seen here.
#[cfg(not(target_os = "linux"))]
mod list {
    use std::io;
    use std::path::Path;

    pub(super) fn of(_: &Path) -> io::Result<Option<Vec<u8>>> {
        Ok(None)
    }

    pub(super) fn set(_: &Path, _: Option<&[u8]>) -> io::Result<()> {
        Ok(())
    }

    pub(super) fn but_owner(_: &[u8]) -> impl Iterator<Item = u32> {
        std::iter::empty()
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::project::{Group, save};
    use rustix::fs::{XattrFlags, setxattr};
    use std::path::PathBuf;

    const OWNER: u16 = 1;
    const USER: u16 = 2;
    const OF_GROUP: u16 = 4;
    const GROUP: u16 = 8;
    const MASK: u16 = 0x10;
    const OTHER: u16 = 0x20;

    fn list(entries: &[(u16, u16, u32)]) -> Vec<u8> {
        let mut list = 2_u32.to_le_bytes().to_vec();
        for (kind, may, whom) in entries {
            list.extend(kind.to_le_bytes());
            list.extend(may.to_le_bytes());
            list.extend(whom.to_le_bytes());
        }
        list
    }

    /// Lets the user 12345 read and write, the group only read.
    fn with_a_user() -> Vec<u8> {
        let nobody = u32::MAX;
        list(&[
            (OWNER, 6, nobody),
            (USER, 6, 12345),
            (OF_GROUP, 4, nobody),
            (MASK, 6, nobody),
            (OTHER, 0, nobody),
        ])
    }

    /// Gives `test` a project in a folder of its own, unless the file system
    /// there knows no access lists.
    fn with_a_project(name: &str, test: impl FnOnce(PathBuf)) {
        let folder = format!("feffit_access_{name}_{}", std::process::id());
        let folder = std::env::temp_dir().join(folder);
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("a.h5");
        assert_eq!(saved(&path), None);
        match list::set(&path, Some(&with_a_user())) {
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                eprintln!("{}: no access lists", folder.display());
            }
            set => {
                set.unwrap();
                test(path);
            }
        }
        fs::remove_dir_all(&folder).unwrap();
    }

    fn saved(path: &Path) -> Option<String> {
        let (_, note) = save(path, &Group::default(), "a test", "1", None).unwrap();
        note
    }

    #[test]
    fn a_save_keeps_the_access_list() {
        with_a_project("kept", |path| {
            assert_eq!(saved(&path), None);
            assert_eq!(list::of(&path).unwrap(), Some(with_a_user()));
            assert_eq!(Access::of(&path).unwrap().mode, 0o660);
        });
    }

    #[test]
    fn a_list_from_the_folder_does_not_open_the_new_file() {
        with_a_project("folder", |path| {
            list::set(&path, None).unwrap();
            fs::set_permissions(&path, Permissions::from_mode(0o640)).unwrap();
            let folder = path.parent().unwrap();
            let default = "system.posix_acl_default";
            setxattr(folder, default, &with_a_user(), XattrFlags::empty()).unwrap();
            assert_eq!(saved(&path), None);
            assert_eq!(list::of(&path).unwrap(), None);
            assert_eq!(Access::of(&path).unwrap().mode, 0o640);
        });
    }

    #[test]
    fn a_file_without_the_group_or_the_list_is_open_to_nobody_new() {
        let old = |mode, list| Access {
            owner: 1,
            group: 10,
            list,
            mode,
        };
        let nobody = u32::MAX;
        let but_one_group = list(&[
            (OWNER, 6, nobody),
            (OF_GROUP, 6, nobody),
            (GROUP, 0, 54321),
            (MASK, 6, nobody),
            (OTHER, 4, nobody),
        ]);
        for (old, kept, group_lost, list_lost) in [
            (old(0o644, None), 0o644, 0o644, 0o600),
            (old(0o664, None), 0o664, 0o644, 0o600),
            (old(0o660, None), 0o660, 0o600, 0o600),
            // Everybody but the group.
            (old(0o604, None), 0o604, 0o600, 0o600),
            (old(0o660, Some(with_a_user())), 0o660, 0o600, 0o600),
            (old(0o664, Some(but_one_group)), 0o664, 0o600, 0o600),
        ] {
            let new = |group, list: &Option<Vec<u8>>| Access {
                owner: 2,
                group,
                list: list.clone(),
                mode: 0o600,
            };
            assert_eq!(old.mode_with(&new(10, &old.list)), kept);
            assert_eq!(old.mode_with(&new(20, &None)), group_lost);
            // A list that is not the old one's.
            let other = Some(list(&[(OWNER, 6, nobody), (OTHER, 6, nobody)]));
            assert_eq!(old.mode_with(&new(10, &other)), list_lost);
        }
    }

    #[test]
    fn what_the_system_refuses_is_said() {
        // The modes there, which nobody can change.
        let [open, private] = ["/proc/self/status", "/proc/self/environ"].map(Path::new);
        assert_eq!(share(private, private), None);
        let note = share(private, open).unwrap();
        assert!(note.contains("the permissions of the one"), "{note}");

        let of_root = Path::new("/proc/version");
        let note = share(open, of_root);
        if Access::of(open).unwrap().owner == Access::of(of_root).unwrap().owner {
            return assert_eq!(note, None);
        }
        let note = note.unwrap();
        assert!(
            note.contains("the owner and the group of the one"),
            "{note}"
        );
    }
}
