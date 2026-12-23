//! Who may open the file that a save puts in the place of another.

use std::fs::{self, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// Has the file made with `options` open to its owner alone.
pub(super) fn private(options: &mut OpenOptions) {
    options.mode(0o600);
}

/// Opens the file at `new`, so far a [`private`] one, to those the one at
/// `old` is open to. Returns what to say where the system does not let it.
pub(super) fn share(new: &Path, old: &Path) -> Option<String> {
    let lacks = match give(new, old) {
        Ok(true) => return None,
        Ok(false) => "permissions".to_owned(),
        Err(e) => format!("permissions ({e})"),
    };
    Some(format!(
        "the new file could not be given the {lacks} of the one it replaced: \
         some who could read or write that one may not be able to now"
    ))
}

fn give(new: &Path, old: &Path) -> io::Result<bool> {
    let mode = |path: &Path| fs::metadata(path).map(|found| found.mode() & 0o777);
    let wanted = mode(old)?;
    if mode(new)? != wanted {
        // Whether it was refused shows below.
        _ = fs::set_permissions(new, Permissions::from_mode(wanted));
    }
    Ok(mode(new)? == wanted)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn what_the_system_refuses_is_said() {
        // The modes there, which nobody can change.
        let [open, private] = ["/proc/self/status", "/proc/self/environ"].map(Path::new);
        assert_eq!(share(private, private), None);
        let note = share(private, open).unwrap();
        assert!(note.contains("the permissions of the one"), "{note}");
    }
}
