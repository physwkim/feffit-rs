//! A second run in the folder of a first, through the six `feff8l_*` as shell
//! scripts: they write what the case says and nothing of FEFF.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use feffit::feffrun::{Feff8l, FeffError, MODULES};

/// Each module does what the lines of `feff.inp` that begin with its name say.
fn modules(bin: &Path) -> Feff8l {
    fs::create_dir_all(bin).unwrap();
    for module in MODULES {
        let file = bin.join(module);
        let script = format!("#!/bin/sh\nsed -n 's/^{module} //p' feff.inp > run.sh\n. ./run.sh\n");
        fs::write(&file, script).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    Feff8l::with_bin_dir(bin)
}

fn date(file: &Path) -> SystemTime {
    fs::metadata(file).unwrap().modified().unwrap()
}

// One test: a script that is still open for writing in one thread cannot be run
// from another.
#[test]
fn a_second_run_lists_what_it_wrote() {
    let top = std::env::temp_dir().join(format!("feffrun-again-{}", std::process::id()));
    let _ = fs::remove_dir_all(&top);
    let feff = modules(&top.join("bin"));
    let work = top.join("work");
    let path = |n: usize| work.join(format!("feff{n:04}.dat"));
    let paths = |of: &[usize]| of.iter().map(|&n| path(n)).collect::<Vec<PathBuf>>();
    let writes = |of: &[usize], what: &str| {
        let line = |n: &usize| format!("feff8l_genfmt printf '{what}' > feff{n:04}.dat\n");
        of.iter().map(line).collect::<String>()
    };
    let run = |inp: &str| feff.run(inp, &work).map(|out| out.dat_files);

    assert_eq!(
        run(&writes(&[1, 2, 3], "first")).unwrap(),
        paths(&[1, 2, 3])
    );

    // A smaller RPATH, and what is there already written again.
    let before = date(&path(3));
    assert_eq!(run(&writes(&[1, 2], "first")).unwrap(), paths(&[1, 2]));
    assert_eq!(date(&path(3)), before);

    // The same bytes with the same date, as within what a clock tells apart.
    let dated = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let again = "feff8l_genfmt TZ=UTC0 touch -t 202311142213.20 feff0002.dat\n";
    for n in [1, 2, 3] {
        let file = fs::File::options().append(true).open(path(n)).unwrap();
        file.set_modified(dated).unwrap();
    }
    let inp = writes(&[2], "first") + again;
    assert_eq!(run(&inp).unwrap(), paths(&[2]));
    assert_eq!([1, 2, 3].map(|n| date(&path(n))), [dated; 3]);

    // None is written, by a run to its end and by one that fails.
    assert!(matches!(run(""), Err(FeffError::NoOutput(dir)) if dir == work));
    let failed = run("feff8l_pot exit 3\n");
    assert!(matches!(
        failed,
        Err(FeffError::Module { code: Some(3), .. })
    ));
    for n in [1, 2, 3] {
        assert_eq!(fs::read(path(n)).unwrap(), b"first");
        assert_eq!(date(&path(n)), dated);
    }

    // One that cannot be dated: it is not written either.
    let read_only = |yes| {
        let mode = if yes { 0o444 } else { 0o644 };
        fs::set_permissions(path(3), fs::Permissions::from_mode(mode)).unwrap();
    };
    read_only(true);
    assert_eq!(run(&writes(&[1], "second")).unwrap(), paths(&[1]));
    read_only(false);
    assert_eq!(fs::read(path(1)).unwrap(), b"second");

    fs::remove_dir_all(&top).unwrap();
}
