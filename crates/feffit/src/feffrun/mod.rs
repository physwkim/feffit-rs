//! `feffrun` — drive the FEFF8L path generator (subprocess) to turn a
//! `feff.inp` into `feffNNNN.dat` files.
//!
//! feffit-rs ports the EXAFS *math* to Rust (`feffdat` → `feffit`) but keeps
//! FEFF path *generation* as the original Fortran. This crate is that boundary:
//! it runs FEFF8L (from the `feff85exafs` project) as a subprocess pipeline —
//! the same six modules larch's `feffrunner` runs, in order:
//!
//! ```text
//! feff8l_rdinp → feff8l_pot → feff8l_xsph → feff8l_pathfinder
//!     → feff8l_genfmt → feff8l_ff2x
//! ```
//!
//! The pipeline writes `feffNNNN.dat` into a working directory; parse them with
//! `crate::feffdat::FeffDatFile` (a dependency of the consumer, not of this crate).
//!
//! Subprocess rather than FFI is deliberate: the boundary stays at the
//! well-defined `feffNNNN.dat` file interface that `feffdat` already parses
//! bit-for-bit, and each module runs as its own process — so the native
//! executable's architecture is independent of this crate's (an arm64 build
//! drives the arm64 `feff8l_*` with no in-process arch coupling). The
//! `libfeff8lpath`/`libpotph` shared libraries are an alternative, per-path FFI
//! route not taken here.
//!
//! # Backends
//!
//! Two interchangeable backends produce the same `feffNNNN.dat` interface:
//!
//! - [`Feff8l`] — the FEFF8L subprocess pipeline described above; always
//!   available, needs the external `feff8l_*` executables.
//! - [`Feff10`] — the FEFF10 pipeline from the `feff10` crate, gated behind
//!   the **`feff10`** cargo feature, which is **on by default**. The FEFF10
//!   Fortran is compiled into the host binary, so it needs no external
//!   executables; each stage still runs in a fresh process (see
//!   [`init_worker`]). Build with `--no-default-features` to drop it and keep
//!   only [`Feff8l`].
//!
//! Pick one directly, or select at run time with [`Backend`] — whose
//! [`Default`] is [`Backend::Feff10`] in the default build. Both return a
//! [`RunOutput`] and write `feffNNNN.dat` into the working directory.
//!
//! # The FEFF10 stage worker
//!
//! FEFF's Fortran modules keep allocated state between stages, so [`Feff10`]
//! gives every stage its own process: a re-execution of the host executable as
//! a single-stage worker. That only works if the host recognises when it *is*
//! the worker, which is what [`init_worker`] does: every executable that runs
//! [`Feff10`] must call it as the first statement of `main()`. Without it a
//! stage is a `fork()` of the host where that is an option. On Windows, and on
//! macOS once AppKit is initialized (a forked GUI process aborts in the
//! Objective-C runtime), it is not, and the pipeline fails with a
//! configuration error before any stage runs. A forked stage that FEFF gives
//! up on also runs the host's exit handlers, without the host's threads: one
//! that waits for a thread, as a graphics driver's may, never ends.
//!
//! # Locating the executables
//!
//! [`Feff8l`] resolves each `feff8l_*` in this order: an explicit directory from
//! [`Feff8l::with_bin_dir`], then the [`BIN_DIR_ENV`] (`FEFF8L_DIR`) environment
//! variable, then `PATH` (only when neither of the former is configured).
//!
//! # Scope
//!
//! The full six-module pipeline is always run, i.e. the equivalent of a feff.inp
//! `CONTROL 1 1 1 1 1 1`. Honouring a partial `CONTROL` card (skipping modules
//! to reuse prior outputs) is not implemented.

use std::ffi::OsStr;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The six FEFF8L modules, in pipeline order.
pub const MODULES: [&str; 6] = [
    "feff8l_rdinp",
    "feff8l_pot",
    "feff8l_xsph",
    "feff8l_pathfinder",
    "feff8l_genfmt",
    "feff8l_ff2x",
];

/// Environment variable naming the directory that holds the `feff8l_*`
/// executables. Consulted when no explicit bin directory is configured.
pub const BIN_DIR_ENV: &str = "FEFF8L_DIR";

/// A FEFF8L runner: knows where the `feff8l_*` executables live.
#[derive(Debug, Clone, Default)]
pub struct Feff8l {
    bin_dir: Option<PathBuf>,
}

/// Result of a successful pipeline run, from either backend.
#[derive(Debug, Clone)]
pub struct RunOutput {
    /// The directory the pipeline ran in (holds `feff.inp` and all outputs).
    pub workdir: PathBuf,
    /// The `feffNNNN.dat` that this run wrote, sorted by file name. One of an
    /// earlier run in `workdir` stays there and is not among them.
    pub dat_files: Vec<PathBuf>,
}

/// Why a [`Feff8l`] run failed.
#[derive(Debug)]
pub enum FeffError {
    /// A module executable could not be found in any configured location.
    ExeNotFound {
        module: String,
        searched: Vec<PathBuf>,
    },
    /// The working directory does not contain a `feff.inp`.
    NoFeffInp(PathBuf),
    /// A module ran but exited non-zero.
    Module {
        module: String,
        code: Option<i32>,
        stderr: String,
    },
    /// The pipeline finished but wrote no `feffNNNN.dat`.
    NoOutput(PathBuf),
    /// A non-FEFF8L backend pipeline (e.g. FEFF10) failed.
    #[cfg(feature = "feff10")]
    Backend {
        /// Backend name, e.g. `"feff10"`.
        backend: &'static str,
        /// The backend's own error message.
        message: String,
    },
    /// An I/O error while spawning a module or handling the working directory.
    Io {
        action: String,
        source: std::io::Error,
    },
}

impl fmt::Display for FeffError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FeffError::ExeNotFound { module, searched } => {
                write!(f, "FEFF8L executable `{module}` not found; looked in")?;
                for p in searched {
                    write!(f, " {}", p.display())?;
                }
                Ok(())
            }
            FeffError::NoFeffInp(p) => write!(f, "no feff.inp at {}", p.display()),
            FeffError::Module {
                module,
                code,
                stderr,
            } => {
                let code = code.map_or_else(|| "signal".to_string(), |c| c.to_string());
                write!(f, "module `{module}` exited {code}: {}", stderr.trim())
            }
            FeffError::NoOutput(p) => {
                write!(f, "pipeline produced no feffNNNN.dat in {}", p.display())
            }
            #[cfg(feature = "feff10")]
            FeffError::Backend { backend, message } => {
                write!(f, "{backend} pipeline failed: {message}")
            }
            FeffError::Io { action, source } => write!(f, "{action}: {source}"),
        }
    }
}

impl std::error::Error for FeffError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            FeffError::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

impl Feff8l {
    /// A runner that resolves executables from [`BIN_DIR_ENV`] then `PATH`.
    pub fn new() -> Self {
        Self::default()
    }

    /// A runner that resolves executables from `dir` (falling back to neither
    /// the environment nor `PATH`).
    pub fn with_bin_dir(dir: impl Into<PathBuf>) -> Self {
        Self {
            bin_dir: Some(dir.into()),
        }
    }

    /// Build the [`Command`] for one module, resolving its executable path.
    fn command_for(&self, module: &str) -> Result<Command, FeffError> {
        // Configured directories, in precedence order. If any is set, the
        // executable must live in one of them.
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some(d) = &self.bin_dir {
            dirs.push(d.clone());
        } else if let Some(d) = std::env::var_os(BIN_DIR_ENV) {
            dirs.push(PathBuf::from(d));
        }

        if dirs.is_empty() {
            // Nothing configured: hand a bare name to the OS and let it search
            // PATH at spawn time (Windows' PATH search appends `.exe` itself).
            return Ok(Command::new(module));
        }
        // A configured directory holds the on-disk file, whose name carries the
        // platform executable suffix: `feff8l_pot.exe` on Windows, `feff8l_pot`
        // elsewhere (`EXE_SUFFIX` is empty on non-Windows).
        let file_name = format!("{module}{}", std::env::consts::EXE_SUFFIX);
        for d in &dirs {
            let p = d.join(&file_name);
            if p.is_file() {
                return Ok(Command::new(p));
            }
        }
        Err(FeffError::ExeNotFound {
            module: module.to_string(),
            searched: dirs.iter().map(|d| d.join(&file_name)).collect(),
        })
    }

    /// Run the full FEFF8L pipeline in `workdir`, which must already contain a
    /// `feff.inp`. Returns the generated `feffNNNN.dat` paths.
    pub fn run_in(&self, workdir: &Path) -> Result<RunOutput, FeffError> {
        let inp = workdir.join("feff.inp");
        if !inp.is_file() {
            return Err(FeffError::NoFeffInp(inp));
        }

        written_by(workdir, || {
            for module in MODULES {
                let mut cmd = self.command_for(module)?;
                cmd.current_dir(workdir);
                let output = cmd.output().map_err(|e| FeffError::Io {
                    action: format!("spawn {module}"),
                    source: e,
                })?;
                if !output.status.success() {
                    return Err(FeffError::Module {
                        module: module.to_string(),
                        code: output.status.code(),
                        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
                    });
                }
            }
            Ok(())
        })
    }

    /// Write `feff_inp` into `workdir/feff.inp` (creating `workdir` if needed),
    /// then run the pipeline there.
    pub fn run(&self, feff_inp: &str, workdir: &Path) -> Result<RunOutput, FeffError> {
        std::fs::create_dir_all(workdir).map_err(|e| FeffError::Io {
            action: format!("create {}", workdir.display()),
            source: e,
        })?;
        std::fs::write(workdir.join("feff.inp"), feff_inp).map_err(|e| FeffError::Io {
            action: "write feff.inp".to_string(),
            source: e,
        })?;
        self.run_in(workdir)
    }
}

/// A FEFF10 runner backed by the `feff10` crate.
///
/// Available only with the **`feff10`** cargo feature. Unlike [`Feff8l`],
/// FEFF10 needs no external executables: the `feff10` crate compiles the FEFF10
/// Fortran into this binary and runs each stage in a fresh process (a
/// re-execution of this binary as a stage worker), writing the same
/// `feffNNNN.dat` files into the working directory. The host executable must
/// call [`init_worker`] first thing in `main()`; see the module docs.
#[cfg(feature = "feff10")]
#[derive(Debug, Clone, Default)]
pub struct Feff10 {
    _priv: (),
}

/// Install the FEFF10 stage-worker hook. Call it as the first statement of
/// `main()` in every executable that runs [`Feff10`], before any GUI, logging
/// or other application set-up.
///
/// When the current process was spawned by [`Feff10`] as a stage worker, this
/// runs that single FEFF stage and exits — it never returns. Otherwise it
/// records that the hook is installed and returns at once. Without the hook,
/// [`Feff10`] forks the host, and fails with a configuration error wherever a
/// fork is not an option (Windows; macOS with AppKit initialized); see the
/// module docs. A no-op without the `feff10` feature.
pub fn init_worker() {
    #[cfg(feature = "feff10")]
    feff10::worker::init();
}

#[cfg(feature = "feff10")]
impl Feff10 {
    /// A FEFF10 runner.
    pub fn new() -> Self {
        Self::default()
    }

    /// Run the full FEFF10 pipeline in `workdir`, which must already contain a
    /// `feff.inp`. Returns the generated `feffNNNN.dat` paths.
    pub fn run_in(&self, workdir: &Path) -> Result<RunOutput, FeffError> {
        let inp = workdir.join("feff.inp");
        if !inp.is_file() {
            return Err(FeffError::NoFeffInp(inp));
        }
        // Lenient decode: a Korean-typed feff.inp TITLE can be CP949/EUC-KR,
        // which a strict UTF-8 read would reject before FEFF ever runs.
        let content = crate::textio::read_to_string_lenient(&inp).map_err(|e| FeffError::Io {
            action: format!("read {}", inp.display()),
            source: e,
        })?;
        // FEFF10 writes feffNNNN.dat only when asked via the PRINT card —
        // normalize the input so this runner's contract (the feffNNNN.dat
        // interface) holds for any feff.inp.
        let content = ensure_path_output(&content);
        written_by(workdir, || {
            use feff10::config::StageIsolation;
            let isolation = if feff10::worker::installed() {
                StageIsolation::Worker
            } else {
                StageIsolation::Auto
            };
            let run = feff10::FeffInput::parse(&content).and_then(|input| {
                let config = feff10::FeffConfigBuilder::new()
                    .work_dir(workdir)
                    .input(input)
                    .stage_isolation(isolation)
                    .build()?;
                feff10::FeffPipeline::new(config).run()
            });
            run.map(|_| ()).map_err(|e| FeffError::Backend {
                backend: "feff10",
                message: e.to_string(),
            })
        })
    }

    /// Write `feff_inp` into `workdir/feff.inp` (creating `workdir` if needed),
    /// then run the pipeline there.
    pub fn run(&self, feff_inp: &str, workdir: &Path) -> Result<RunOutput, FeffError> {
        std::fs::create_dir_all(workdir).map_err(|e| FeffError::Io {
            action: format!("create {}", workdir.display()),
            source: e,
        })?;
        std::fs::write(workdir.join("feff.inp"), feff_inp).map_err(|e| FeffError::Io {
            action: "write feff.inp".to_string(),
            source: e,
        })?;
        self.run_in(workdir)
    }
}

/// Which path-generator backend to drive.
///
/// A runtime selector over the available backends. [`Backend::Feff10`] exists
/// only with the `feff10` cargo feature (on by default). [`Default`] is
/// [`Backend::Feff10`] in the default build, falling back to [`Backend::Feff8l`]
/// when the feature is disabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Backend {
    /// The external FEFF8L subprocess pipeline ([`Feff8l`]). Always available;
    /// resolves executables from [`BIN_DIR_ENV`] then `PATH`.
    #[cfg_attr(not(feature = "feff10"), default)]
    Feff8l,
    /// The in-process FEFF10 pipeline ([`Feff10`]); the default backend.
    #[cfg(feature = "feff10")]
    #[default]
    Feff10,
}

impl Backend {
    /// Write `feff_inp` into `workdir/feff.inp` and run it with this backend,
    /// using each backend's default configuration.
    pub fn run(self, feff_inp: &str, workdir: &Path) -> Result<RunOutput, FeffError> {
        match self {
            Backend::Feff8l => Feff8l::new().run(feff_inp, workdir),
            #[cfg(feature = "feff10")]
            Backend::Feff10 => Feff10::new().run(feff_inp, workdir),
        }
    }
}

/// FEFF10 writes `feffNNNN.dat` only when the `PRINT` card's sixth (ff2chi)
/// field is at least 3, unlike FEFF8L whose genfmt always writes them. The
/// runner promises those files, so make the input keep that promise: raise
/// every lower ff2chi field, or prepend the card when absent.
#[cfg(feature = "feff10")]
fn ensure_path_output(inp: &str) -> String {
    use crate::feffinp::{card, words};

    let mut saw_print = false;
    let mut changed = false;
    let mut ended = false;
    let mut out = String::with_capacity(inp.len() + 24);
    for line in inp.lines() {
        let toks = words(line);
        let card = toks.first().and_then(|t| card(t));
        ended |= card == Some("END");
        if card == Some("PRIN") && !ended {
            saw_print = true;
            let ff2chi = toks.get(6).and_then(|t| t.parse::<i64>().ok());
            if ff2chi.is_some_and(|v| v >= 3) {
                out.push_str(line);
            } else {
                changed = true;
                let mut fields: Vec<&str> = toks[1..].iter().copied().take(6).collect();
                while fields.len() < 6 {
                    fields.push("0");
                }
                fields[5] = "3";
                out.push_str("PRINT ");
                out.push_str(&fields.join(" "));
            }
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    if !saw_print {
        return format!("PRINT 1 0 0 0 0 3\n{inp}");
    }
    if changed { out } else { inp.to_string() }
}

/// The `feffNNNN.dat` that `pipeline` writes in `workdir`.
fn written_by(
    workdir: &Path,
    pipeline: impl FnOnce() -> Result<(), FeffError>,
) -> Result<RunOutput, FeffError> {
    let earlier = Earlier::in_dir(workdir)?;
    pipeline()?;
    let mut dat_files = dat_files_in(workdir)?;
    dat_files.retain(|file| !earlier.kept(file));
    if dat_files.is_empty() {
        return Err(FeffError::NoOutput(workdir.to_path_buf()));
    }
    Ok(RunOutput {
        workdir: workdir.to_path_buf(),
        dat_files,
    })
}

/// The `feffNNNN.dat` that are in a folder before a run, which are to stay. Each
/// is dated back by a minute or two until the run is over: by its own date one
/// that is written again within what the clock tells apart would look the same.
struct Earlier(Vec<Dated>);

struct Dated {
    file: PathBuf,
    own: Option<SystemTime>,
    during: Option<SystemTime>,
}

fn date(file: &Path) -> Option<SystemTime> {
    std::fs::metadata(file).and_then(|m| m.modified()).ok()
}

fn set_date(file: &Path, to: SystemTime) -> std::io::Result<()> {
    let file = std::fs::File::options().append(true).open(file)?;
    file.set_modified(to)
}

impl Earlier {
    fn in_dir(workdir: &Path) -> Result<Earlier, FeffError> {
        let now = SystemTime::now();
        let dated = |file: PathBuf| {
            let own = date(&file);
            let since = own.and_then(|own| own.min(now).duration_since(UNIX_EPOCH).ok());
            // A whole minute is one that every file system keeps as it is.
            if let Some(minutes) = since.and_then(|d| (d.as_secs() / 60).checked_sub(1)) {
                // Without leave to write it, it keeps its own.
                let _ = set_date(&file, UNIX_EPOCH + Duration::from_secs(60 * minutes));
            }
            let during = date(&file);
            Dated { file, own, during }
        };
        Ok(Earlier(
            dat_files_in(workdir)?.into_iter().map(dated).collect(),
        ))
    }

    /// Whether `file` is one of these and was not written since.
    fn kept(&self, file: &Path) -> bool {
        let mut these = self.0.iter();
        these.any(|e| e.file == file && e.during == date(file))
    }
}

impl Drop for Earlier {
    fn drop(&mut self) {
        for e in self.0.iter().filter(|e| e.during == date(&e.file)) {
            if let Some(own) = e.own {
                let _ = set_date(&e.file, own);
            }
        }
    }
}

/// The `feffNNNN.dat` in `workdir`, sorted.
fn dat_files_in(workdir: &Path) -> Result<Vec<PathBuf>, FeffError> {
    let mut dat_files: Vec<PathBuf> = std::fs::read_dir(workdir)
        .map_err(|e| FeffError::Io {
            action: format!("read_dir {}", workdir.display()),
            source: e,
        })?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(OsStr::to_str)
                .is_some_and(is_feff_dat)
        })
        .collect();
    dat_files.sort();
    Ok(dat_files)
}

/// Does `name` match `feffNNNN.dat` with one or more digits?
fn is_feff_dat(name: &str) -> bool {
    match name
        .strip_prefix("feff")
        .and_then(|s| s.strip_suffix(".dat"))
    {
        Some(mid) => !mid.is_empty() && mid.bytes().all(|b| b.is_ascii_digit()),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::is_feff_dat;

    #[cfg(feature = "feff10")]
    #[test]
    fn ensure_path_output_rules() {
        use super::ensure_path_output;
        // Missing card: prepended.
        assert_eq!(
            ensure_path_output("TITLE t\nATOMS\nEND\n"),
            "PRINT 1 0 0 0 0 3\nTITLE t\nATOMS\nEND\n"
        );
        // ff2chi below 3: raised in place, other fields kept.
        assert_eq!(
            ensure_path_output("TITLE t\nPRINT     1 0 0 0 0 0\nATOMS\n"),
            "TITLE t\nPRINT 1 0 0 0 0 3\nATOMS\n"
        );
        // Short card: padded then raised.
        assert_eq!(
            ensure_path_output("print 2 1\nATOMS\n"),
            "PRINT 2 1 0 0 0 3\nATOMS\n"
        );
        // Already requesting path files: untouched.
        let ok = "TITLE t\nPRINT 1 0 0 0 0 3\nATOMS\n";
        assert_eq!(ensure_path_output(ok), ok);
        // The card as FEFF10 matches it: four letters, up to END.
        for print in ["PRIN 1 0 0 0 0 0", "PRINTS,1,0", "PRINT 1 0 * no paths"] {
            assert_eq!(
                ensure_path_output(&format!("{print}\nATOMS\n")),
                "PRINT 1 0 0 0 0 3\nATOMS\n",
                "{print}"
            );
        }
        assert_eq!(
            ensure_path_output("ATOMS\nEND\nPRINT 1 0 0 0 0 3\n"),
            "PRINT 1 0 0 0 0 3\nATOMS\nEND\nPRINT 1 0 0 0 0 3\n"
        );
    }

    #[test]
    fn feff_dat_name_matching() {
        assert!(is_feff_dat("feff0001.dat"));
        assert!(is_feff_dat("feff1.dat"));
        assert!(is_feff_dat("feff9999.dat"));
        assert!(!is_feff_dat("feff.dat")); // no digits
        assert!(!is_feff_dat("feffNNNN.dat")); // non-digits
        assert!(!is_feff_dat("chi.dat"));
        assert!(!is_feff_dat("feff0001.txt"));
        assert!(!is_feff_dat("xfeff0001.dat")); // wrong prefix
    }

    /// What a run lists that writes `again` where `earlier` are, and what is then
    /// in the folder with the dates that the files have had since before.
    #[test]
    fn a_run_lists_what_it_wrote() {
        use super::{FeffError, dat_files_in, date, set_date, written_by};
        use std::time::{Duration, SystemTime, UNIX_EPOCH};

        let dir = std::env::temp_dir().join(format!("feffrun-wrote-{}", std::process::id()));
        let now = SystemTime::now();
        let old = UNIX_EPOCH + Duration::from_millis(1_700_000_000_500);
        let ahead = now + Duration::from_secs(86_400);
        for own in [old, now, ahead, UNIX_EPOCH + Duration::from_secs(86_400)] {
            for (earlier, again) in [
                (vec![], vec![1]),
                (vec![1, 2], vec![1]),
                (vec![2, 3], vec![1, 2]),
                (vec![1, 2], vec![1, 2]),
                (vec![1, 2], vec![]),
                (vec![], vec![]),
            ] {
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::create_dir_all(&dir).unwrap();
                let file = |n: &i32| dir.join(format!("feff{n:04}.dat"));
                for n in &earlier {
                    std::fs::write(file(n), "path").unwrap();
                    set_date(&file(n), own).unwrap();
                }
                let dates = || earlier.iter().map(|n| date(&file(n))).collect::<Vec<_>>();
                let before = dates();
                // Dated as it was: a clock may not tell more apart.
                let write = || {
                    for n in &again {
                        std::fs::write(file(n), "path").unwrap();
                        set_date(&file(n), own).unwrap();
                    }
                };
                let run = written_by(&dir, || {
                    write();
                    Ok(())
                });
                let case = format!("{own:?} {earlier:?} {again:?}");
                let wrote: Vec<_> = again.iter().map(file).collect();
                match run {
                    Ok(out) => assert_eq!(out.dat_files, wrote, "{case}"),
                    Err(FeffError::NoOutput(at)) => {
                        assert!(wrote.is_empty() && at == dir, "{case}");
                    }
                    Err(e) => panic!("{case}: {e}"),
                }
                assert_eq!(dates(), before, "{case}");

                let failed = written_by(&dir, || Err(FeffError::NoFeffInp(dir.clone())));
                assert!(matches!(failed, Err(FeffError::NoFeffInp(_))), "{case}");
                assert_eq!(dates(), before, "{case}");
                let mut all = [earlier.clone(), again.clone()].concat();
                all.sort_unstable();
                all.dedup();
                let all: Vec<_> = all.iter().map(file).collect();
                assert_eq!(dat_files_in(&dir).unwrap(), all, "{case}");
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
