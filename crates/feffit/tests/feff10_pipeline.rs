//! FEFF10 end to end: the real Cu `feff.inp` through the in-binary FEFF10
//! pipeline, in a test binary that installs the stage-worker hook the way every
//! host executable must.
//!
//! `harness = false` (see `Cargo.toml`): FEFF10 runs each stage in a fresh
//! process, re-executing the current executable with the worker environment
//! set. That only works if `main` recognises the worker role before doing
//! anything else, so this binary's `main` is ours and
//! `feffit::feffrun::init_worker()` is its first statement; libtest-mimic then
//! supplies the usual test protocol.

use libtest_mimic::{Arguments, Trial};

/// The real Copper `feff.inp` (fcc, a = 3.61 Å), embedded at compile time.
const CU_FEFF_INP: &str = include_str!("data/feff.inp");

fn main() {
    // In a worker process this runs one FEFF stage and exits.
    feffit::feffrun::init_worker();

    let args = Arguments::from_args();
    let tests = vec![
        Trial::test("feff10_pipeline_generates_and_parses_cu_paths", || {
            feff10_pipeline_generates_and_parses_cu_paths();
            Ok(())
        }),
        Trial::test("feff10_second_run_lists_what_it_wrote", || {
            feff10_second_run_lists_what_it_wrote();
            Ok(())
        }),
        #[cfg(unix)]
        Trial::test("feff10_gives_up_in_a_host_that_waits_at_exit", || {
            feff10_gives_up_in_a_host_that_waits_at_exit();
            Ok(())
        }),
    ];
    libtest_mimic::run(&args, tests).exit();
}

/// A fresh, empty working directory under the system temp dir.
fn workdir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("feffrun-it-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create workdir");
    dir
}

/// The Cu pipeline through [`feffit::feffrun::Backend::Feff10`], then
/// `feff0001.dat` parsed with the ported feffdat reader and its first-shell
/// path checked.
fn feff10_pipeline_generates_and_parses_cu_paths() {
    let workdir = workdir("feff10");

    let out = feffit::feffrun::Backend::Feff10
        .run(CU_FEFF_INP, &workdir)
        .expect("FEFF10 pipeline failed");

    // Copper fcc generates many paths within RPATH = 5.2 Å.
    assert!(
        out.dat_files.len() >= 10,
        "expected many feffNNNN.dat, got {}",
        out.dat_files.len()
    );

    let first = workdir.join("feff0001.dat");
    assert!(first.is_file(), "feff0001.dat was not generated");
    assert_eq!(
        out.dat_files[0], first,
        "first dat file should be feff0001.dat"
    );

    let dat = feffit::feffdat::FeffDatFile::from_path(&first).expect("parse feff0001.dat");
    assert_eq!(
        dat.nleg, 2,
        "first path is a single-scattering (2-leg) path"
    );
    assert!(
        (dat.reff - 2.5527).abs() < 2e-3,
        "Cu first-shell reff ≈ 2.5527 Å, got {}",
        dat.reff
    );
    assert!(
        (dat.degen - 12.0).abs() < 1e-9,
        "Cu fcc first shell has 12 neighbours, got {}",
        dat.degen
    );
    // k grid is populated and the amplitude is non-trivial.
    assert!(!dat.k.is_empty(), "empty k grid");
    assert!(
        dat.amp.iter().any(|&a| a > 0.0),
        "first-shell amplitude is all zero"
    );

    eprintln!(
        "RAN feff10 pipeline: {} feffNNNN.dat, feff0001 reff={:.4} nleg={} degen={}",
        out.dat_files.len(),
        dat.reff,
        dat.nleg,
        dat.degen
    );

    std::fs::remove_dir_all(&workdir).ok();
}

/// A second run in the same folder with an RPATH that leaves only the first
/// shell: the paths of the first run stay there and are not told as its own.
fn feff10_second_run_lists_what_it_wrote() {
    let workdir = workdir("feff10-again");
    let backend = feffit::feffrun::Backend::Feff10;
    let run = |inp: &str| backend.run(inp, &workdir).expect("FEFF10 pipeline failed");

    let first = run(CU_FEFF_INP).dat_files;
    let content = |file: &std::path::PathBuf| std::fs::read(file).expect("read a path file");
    let last = first.last().expect("a path");
    let before = content(last);

    let near = CU_FEFF_INP.replace("RPATH     5.2", "RPATH     2.7");
    assert_ne!(near, CU_FEFF_INP);
    assert_eq!(run(&near).dat_files, first[..1]);
    assert_eq!(content(last), before);

    std::fs::remove_dir_all(&workdir).ok();
}

/// FEFF gives up on a lone atom, in a host that has a thread to end when it
/// exits, as a graphics driver's: the run is refused and does not wait for a
/// thread that the stage's process does not have.
#[cfg(unix)]
fn feff10_gives_up_in_a_host_that_waits_at_exit() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    static END: AtomicBool = AtomicBool::new(false);
    static ENDED: AtomicBool = AtomicBool::new(false);
    fn wait_for(flag: &AtomicBool) {
        while !flag.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    extern "C" fn end_the_thread() {
        END.store(true, Ordering::SeqCst);
        wait_for(&ENDED);
    }
    unsafe extern "C" {
        fn atexit(handler: extern "C" fn()) -> std::ffi::c_int;
    }
    std::thread::spawn(|| {
        wait_for(&END);
        ENDED.store(true, Ordering::SeqCst);
    });
    // SAFETY: the handler touches nothing but the two flags.
    assert_eq!(unsafe { atexit(end_the_thread) }, 0);

    let workdir = workdir("feff10-lone-atom");
    let lone = "EDGE K\nSCF 3.0\nPOTENTIALS\n0 29 Cu\nATOMS\n0.0 0.0 0.0 0\nEND\n";
    let (tx, rx) = std::sync::mpsc::channel();
    let dir = workdir.clone();
    std::thread::spawn(move || tx.send(feffit::feffrun::Feff10::new().run(lone, &dir)));
    let run = rx.recv_timeout(Duration::from_secs(60));
    let refused = run.expect("the run does not end").expect_err("a lone atom");
    assert!(refused.to_string().contains("stage 'atomic'"), "{refused}");

    std::fs::remove_dir_all(&workdir).ok();
}
