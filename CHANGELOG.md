# Changelog

All notable changes to **XAFSView** (the `xafsview` application) are recorded
here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/);
the release version tracks the `xafsview` binary. The `feffit` library crate is
versioned independently.

## [Unreleased]

## [0.6.3] - 2026-12-31

### Changed

- The Feff step, and the MCP tool `run_feff`, run FEFF8L by default. FEFF10 is the
  other choice, and stays the default where no FEFF8L is found, as in a build
  from crates.io. A project keeps the one it was saved with.
- The data watcher, with no standard picked, aligns each scan to the first
  group at the scan's own edge; the first scan of an edge nobody has loaded is
  the standard for those after it.
- A file read, by *Open data*, the watcher or the MCP tool `load_data`, always
  finds its own E₀ and edge step. An E₀ or edge step set for a group stays that
  group's, and the two fields go back to auto when the group is left for one not
  reduced yet, or removed.

### Fixed

- The data watcher moved scans of one element onto a group of another, by
  thousands of eV, and only a line in the log told it. A scan that a picked
  standard would move by more than 50 eV is now left as it is, and the window
  and the MCP tool's `status` name it.
- A FEFF10 run repeated with the same input goes to the folder it is in already.
  It made another `feff_N` each time, as FEFF10 writes unset memory to four of its
  scratch files; the path files were the same.
- A merge that leaves out so many short scans that fewer than two remain names
  them, where it said only that one group was given.

## [0.6.2] - 2026-12-31

### Changed

- Building from source needs Rust 1.101.

### Fixed

- On Windows, a FEFF run that ends in the same folder and at the same time as
  another could still fail with "Access is denied"; 0.6.1 did not wait in every
  step.

## [0.6.1] - 2026-12-30

### Fixed

- On Windows, a FEFF run or a save that writes to a folder in the instant
  another one there is finishing waits for it, where it could fail with
  "Access is denied".

## [0.6.0] - 2026-12-30

### Changed

- **The main window goes by steps**: the tabs across the top are now a list
  down the left side, in the order of the work: Folders, Data, Normalize,
  Background, FT, Atoms, Feff, Paths, Fit. The graph stays in the middle
  and the values of the step in front are at its right, in a panel that
  folds away. A mark at each step says whether the current group has its
  result, or that something in it is to be looked at. The fit's result and
  its report are in a drawer under the graph, on any step. The current
  group and *Data…* are over the graph on every step.
- The MCP tool `set_tab` takes the names of the steps, and "Result" and
  "Report" for the drawer; it still takes "Autobk", "Feffit" and
  "Fit report". It and the tools that switch the window answer with
  `step = "…"` in place of `tab = "…"`.
- Project files are read and written with `rust-hdf5` 0.8.8, in which a file
  saved while FEFF8L starts is no longer left locked.
- The crate on crates.io comes without the FEFF8L programs, which are over
  its size limit: a build from there runs FEFF10, and FEFF8L from
  `FEFF8L_DIR` or `PATH`. The Windows zip still carries them.

### Fixed

- A side panel no longer shows a horizontal scroll bar when everything in it
  fits.
- The whole Tools menu shows in the window at its default size; its last
  entries were below the window's edge. In a lower window a long menu
  scrolls.
- Plot Data's 3D lines and surface keep their room when many files or groups
  are drawn: the list of names under them scrolls. With the 66 scans of a
  series it had left the picture a narrow strip.
- A number and its name stay on one line in the names under Plot Data's 3D
  views and in the atoms' key of Plot Sites.
- The legend of a graph with the k or R range drawn starts below the name of
  that range, "FT window"; in the default window the two were written over
  each other.

## [0.5.0] - 2026-12-29

### Added

- **In-situ map in 3D**: a 2D map / 3D surface switch over the map draws the
  scans as a surface, x across, scan number in depth and the value up, in the
  map's own colours; the reference, Autoscale and min / max apply to it.
- **Athena projects**: File → Open Athena project reads a Demeter /
  Larch `.prj` (gzipped or plain) and reduces each record with the
  settings it holds; File → Save as Athena project writes the checked
  groups, each with the settings it was reduced with, keeping an
  imported record's other entries and its project's journal and other
  statements. Settings are read as Athena reduces with them: Nnorm
  counts terms (order + 1), clamp words take Athena's values, and
  nclamp is Athena's 5. Each record is computed as Athena does for its
  kind: XANES records are normalized only, a record of no kind is left
  as read, and a background standard naming another record of the
  project is reduced first and its χ(k) used, for a XANES record once
  it is made μ(E); it is saved as that link when its group is saved
  too. A group with no background of its own (XANES, χ(k)) is saved
  with its record's settings and kind. An I0, signal or stddev that
  Athena left at another length than its cut spectrum is not read.
  Both the Perl and the JSON form are read; projects are written in
  the Perl form. A reference record ('Ref …') is read into its partner
  as that group's reference foil, and a group's foil is written back
  as a reference record tied to it. Each record names the file its
  group was read from. What cannot be carried over is named in the
  log, and the save message names what else of the session the file
  does not hold: groups not checked, fits, FEFF paths, results of the
  windows. The MCP tool `athena` does both.
- **Athena's group tools** (Tools menu, MCP `merge`, `align`, `difference`,
  `self_absorption`), each computing as Demeter does:
  - **Merge** of μ(E), normalized μ(E) or χ(k) on the standard's grid,
    weighted by importance (Athena's, 1 unless a project sets another) or
    by edge step, with the spread of the scans kept as
    the group's stddev (saved in Athena projects, for χ(k) too, as a merge
    of its space, whose spread Athena then plots). The merged
    group has the first scan's importance, as Athena's is a copy of it. A
    scan more than 10 points shorter than the standard is left out and named,
    as is a scan whose reference foil the merge does without.
  - **Align** by a fit of shifted, scaled dμ/dE to the standard's, of μ(E)
    or of the reference foil measured with each scan, smoothed as Athena's
    default "smoothed deriv(E)" does or not, over Athena's −20 to +50 eV
    about the standard's E0 or a range of one's own, for a foil whose signal
    carries the sample's edge; the fitted shifts can be edited before they
    are applied. A fitted shift keeps its uncertainty (Athena's
    `bkg_delta_eshift`, saved in Athena projects and read back); one edited
    by hand has none, as Athena zeroes it. A
    group read with an Iref column keeps its foil, ln(It/Iref), which moves
    with it. **Calibrate** moves a point on the edge to a tabulated edge
    energy, which becomes E0, or a point on the foil's edge to the foil's,
    the group following with the E0 its settings give, as Athena does.
  - **Difference** spectra in seven forms of μ(E), with the area under them
    (Romberg on a natural spline, as Athena), made into a group on request
    (of μ(E) a μ(E) group, of any other form XANES normalized already);
    **Log-ratio / phase-difference** fits of ΔR, Δσ², ΔC3 and ΔC4 of one
    shell, on Ifeffit's model of the log of the amplitude ratio.
  - **Self-absorption** corrections by Fluo, Booth (thick and thin), Tröger
    and Atoms, on xraydb's Elam cross sections; Atoms sums its self, McMaster
    and I0 σ² as Atoms does.
  - A group made by these tools fits its own edge step; a step fixed for its
    source fixes only a merge of μ(E), the one still on that scale.
  - **Rebin** (MCP `rebin`) of μ(E) onto Athena's three-region grid
    (pre-edge, XANES and even-k steps about E0), each point first smoothed
    over 3, for quick and fly scans; the rebinned group keeps its source's
    data type, settings, importance, I0 and reference foil, and finds its E0
    again. The
    grid stays within the data's energies, where Demeter's turns back past
    data that ends below E0 + 50 eV.
  - **Set E0** (MCP `set_e0`, and a right-click on Autobk's Eo): the
    current, checked or every group's E0 set as Athena sets it, to larch's
    default, the absorber's tabulated edge (the K or L edge nearest E0, or
    a nearer M5 edge where none of those is within 25 eV, but for Athena's
    exceptions for edges rarely measured; of an Athena project, also for a
    group made of its groups, the edge it names where E0 is within 25 eV of
    it, or of no edge and the data reach it, or that element's edge within
    25 eV), a fraction of the edge step, the zero crossing of the second
    derivative or the white line's peak, and each group computed again with
    it. An E0 outside its data is refused, and so is a zero crossing whose
    search meets an energy measured three times, or twice at an end: the
    energy is named.
  - **Data type** (MCP `data_type`): the current, checked or every group
    made μ(E), XANES (normalized only) or norm(E) (normalized already: its
    μ(E) is its normalization, edge step 1), and computed again as it; saved
    in Athena projects as `is_xanes` / `is_nor` and read back. Autobk
    normalizes a XANES group only and writes no χ for it.
  - **Peak fit** (MCP `peak_fit`) of flattened or normalized XANES with a
    sum of steps (arctan, error function, logistic) and peaks (Gaussian,
    Lorentzian, Voigt, pseudo-Voigt, Pearson7, Student's t), each value free
    or fixed, weighted by the group's stddev, as Demeter fits it with larch,
    but with each width and fourth value kept to lmfit's range for its shape;
    the checked groups fit in turn, each from the last, into a table. The
    peaks are lmfit's, called by name: Demeter's template passes them in
    larch 0.9's order, and larch now takes the amplitude first.
  - **Data watcher** (MCP `watcher`): a folder watched while a series is
    measured, by file basename or wildcard; each scan is imported with the
    columns chosen in Open data once a newer one has appeared and it has
    stopped changing, and the one under way on Stop, as Athena does; each
    can be aligned to a standard, by the foils when both have one, else by
    μ(E), as Athena aligns on import, and the watch can stop after N scans.
  - **Group values** (MCP `group_values`): the E0, edge step, energy shift
    with its alignment's uncertainty and white-line position of the checked
    or every group, with their average and sample standard deviation, as
    Athena's parameter tables give them, one plotted against the groups'
    order, saved as tab-separated text. The white line is Athena's first
    maximum of μ(E) above E0 refined on the flattened μ(E) on a 0.02 eV
    grid, at the grid point itself, where Demeter's template, written for
    Ifeffit's 1-based index, reports the one below it.
  A group a tool makes or shifts is computed with the settings of the group
  it came from, and a merge or a correction is of its source's data type. A
  saved Athena project says what a tool made a group of ("merge of a, b"), as
  the record's source, and so do the group's output files, which
  only the same group in the same session replaces.
- **LCF uncertainties and series** (MCP `lcf` `bounded`, `series`,
  `save`): each weight's uncertainty, lmfit's stderr, the last weight's
  taken from the covariance exactly (lmfit's numerical derivative steps
  below rounding for a weight near 0); and Athena's LCF sequence, each
  checked group fit alone with the same standards over the same range,
  the weights plotted against the groups' order with error bars, saved
  as tab-separated text.
- Autobk's fixed edge step (step: auto or a value), spline kmax on auto (to
  the end of each group's data) and clamp count (nclamp) fields, also MCP
  `set_params` `edge_step`, `edge_step_auto`, `spline_kmax_auto` and
  `nclamp`.
- Open data has an **Energy unit** beside the energy column (MCP
  `open_data` `energy_unit`): auto, which goes by each file's own
  numbers and labels and shows what it takes the file for, eV or keV. A
  unit chosen by hand holds for every file read with that format, the
  watcher's too.
- **File → Write text files** writes the `.xmu`, χ, `.bkg`, `.dat` and
  `.fit` files of every group there is, as the runs write them (MCP
  `folders` `write_text_files`).
- **Project files**: File → Save project writes the whole session (groups
  with their settings and results, the fits, the Atoms and Feff tabs, the
  analysis windows and the in-situ map) to one HDF5 file, and File → Open
  project goes on from it; File → Add groups from project… takes the
  groups alone. Saving and opening run beside the work. Work that is in no
  file is asked about before a project takes its place or the window
  closes, also where the file it was saved to is gone or was changed since,
  and so is a fit or FEFF run that is still going when the window closes.
  A file that another program has changed since is not replaced by
  Save project, and one that is no project not at all. Unsaved work is
  kept in a recovery file in the program's own folder, renewed every two to
  four minutes while work goes on (less often in a session so large that
  gathering it takes over a second), and offered at the next start after a
  crash or a power cut. Over MCP: `project`, which needs `drop_unsaved` to
  replace unsaved work.
- Library: `XasGroup::edits` says what was done to the μ(E) since it was
  read or made (points removed, smoothing, energy shifts), and
  `file_number` is the number an import gives the names of the files of
  a group.
- Library: `feffit_check` refuses, without the search, what `feffit`
  refuses before its first step, and `FitError::Path` says with
  `PathExpr` which expression of the path it is about.
- Library: `xasdata::xdi::XdiFields` reads what the header of an XDI file
  says of a scan (absorber and edge, reference, sample, ring, crystal,
  times), each only where the field has a value that can be one.
- The header of an `.xmu` file lists what was done to its μ(E) since it
  was read, such as smoothing or an alignment, one line each.
- **NXxas export**: File → Export as NXxas writes the μ(E) of the
  checked groups, else of the current one, to a NeXus file (`.nxs`) for
  other programs, each with its reference foil. A window shows the
  element, the edge, the sample name and the provenance of each
  spectrum: as the data file tells them, else guessed from the edge
  energy and the label and marked as a guess, in the file too unless
  "Accept the guesses" is pressed. The provenance is never guessed; one
  choice of measured, calculated or reconstructed serves all whose file
  does not tell it. A group without μ(E), a difference spectrum and a
  group that lacks one of the four are left out, and the status line
  names them and why. The MCP tool `nxxas` does the same. The NXxas
  definition is still a proposal to NeXus and may change.

### Changed

- LCF keeps every weight between 0 and 1 by default, as Athena does, and
  solves for the weights of least misfit, where larch's search can stop
  short of them. The weights always sum to 1, so the order of the
  standards does not matter: larch clips the last weight, 1 minus the
  others, and its sum can pass 1; Athena leaves that weight free to be
  negative. "Weights between 0 and 1" turns the bounds off.
- Every fit that follows lmfit stops after lmfit's 2000·(variables + 1)
  evaluations: the EXAFS fit ran to 4000·(n + 1), and LCF, MBACK, Align,
  Log-ratio and Peak fit to 200 000. A fit that converges is unchanged. At
  the cap it keeps its best point and error bars, where lmfit aborts with
  its last trial point and none.
- The background spline has its own k range, k-weight, dk and window
  (Autobk's Spline column, MCP `spline_*`), apart from the forward FT
  window, so moving the FT window no longer refits the background. The
  defaults are the values both shared before. The back FT has its own
  window.
- The Autobk fields, the Theory standard among them, show the settings the
  current group was reduced with when the current group changes, unless
  they hold settings no group was reduced with yet (such as ones set over
  MCP), which stay for the next run.
- The E range of the LCF and PCA windows starts as Athena's: from 20 eV
  below to 30 eV above the target's E₀ for LCF, to 80 eV above the first
  training spectrum's E₀ for PCA, instead of the whole spectrum. A fit
  whose range was left alone therefore gives other weights and another
  R-factor than before; type the ends to fit the whole spectrum. An LCF
  range left alone follows the target's E₀ when that changes.
- `reduce_group` refuses a background `ek0` or `edge_step` that is not the
  normalization's, by name; `autobk_group` still takes any.
- A column file's points measured again at the same energy are left out
  on reading, the first with a value kept (Athena keeps the first), and
  the log says how many and at which energies. Until now they were kept
  and spread by 0.5 meV: a scan that dwells on one energy could not be
  reduced, and energies doubled above the edge could make χ(k) many
  times too large. Plot Data draws μ(E) files the same way. Projects are
  read as before.
- Library: `LmResult::x` is private. `LmResult::best` gives the values
  with whether the search gave up, and none where it found none.
- Library: the energy of a `MuSpec` is an `EnergyColumn`, a column with
  its unit; `EnergyColumn::guessed(index)` goes by the file.
- **The work is kept in a project file, and runs write no text files by
  themselves**: an import, AUTOBK, a fit and the Data watcher put no
  `.xmu`, `.chi`, `.bkg`, `.dat` or `.fit` file into the folders any
  more, and need no folder. Settings → Keep the work as brings them back
  (Text files, or Both); the choice is remembered. File → Write text
  files writes them at any time. FEFF's files and what a button writes
  are as before. MCP: `saving` of `folders`.
- The message of an import, AUTOBK and a fit names the folder its files
  went to.
- The χ, background and FEFFIT files of a group, and those of one Save
  Items, are written together or not at all: where one of them cannot be
  written the earlier files stay as they were, and the message names the
  one in the way. The others were replaced before, which left files of
  two runs under one name. A full disk or a program stopped while it
  writes leaves no empty or cut file, and an empty file of such a name
  counts as free.
- The messages of AUTOBK, a fit, Batch μ(E) and a save count files as
  files and groups as groups, and name both ("saved 8 χ file(s) of 2
  group(s)"); one number stood for groups in one place and for files in
  another.
- **Every group keeps its last Feffit fit**, from the Feffit tab or its
  batch, with the paths, variables and ranges it was made with, until
  the group is fitted again or removed; the project file holds them all.
  Making another group the current one shows its own fit; for a group
  that has none, the fit shown stays and the Results box says whose it
  is. "Show all fits" draws the fits of the last run, "Clear results" of
  the batch window empties its table only, a fit that fails takes the
  place of the group's earlier one and says why, and a `feffit.inp` that
  is loaded leaves the fits, marked as made with other settings. Only
  the last run was kept before.

### Fixed

- **rsplot 0.9.1.** Graph titles, axis labels and legends in Korean (or any
  script the plot font lacks) are drawn in the app's font instead of as
  boxes.
- A setting read from a file or set over MCP that lies outside a number
  field's drag range (Autobk's fields, the Feffit tab's FT window, and every
  tool window's) is no longer cut to the range when the field is drawn.
- The In-situ window's reference combo, peaks-max field and XANES grid
  fields, and the Settings menu's font-size slider, are named by their labels
  for screen readers.
- An E0 set between two measured energies (Autobk's E0 field, Calibrate's
  edge energy) is kept as set when a group is normalized, as larch keeps
  it; it was moved to the nearest measured energy.
- A file scanned down in energy is read with its points in ascending
  energy, as Athena reads it, and its `.xmu` is written that way;
  normalization and the group tools assumed rising energies.
- Finding glitches on a spectrum with a point that is not a number no longer
  ends the program: such a point is a glitch itself. Smoothing one is
  refused; it turned the whole spectrum into NaN.
- MCP `run_fit` names each group it fitted and returns each one's report,
  also when another group's fit failed; it returned one report, without
  saying whose. It also names each group it skipped for having no χ(k), as
  the log does.
- A variable used only through a definition that depends on the path
  (`%set drcorr = alpha*reff`) is fitted; the fit was refused, naming the
  variable as not used by any path.
- Plot Data drops the caught peaks when G_kweight changes the curve of
  an added group or "Average (5 points)" is switched; it went on listing
  and marking the peaks of the earlier curves.
- Open data no longer reads the staged files with the columns of a file
  that is no longer staged, when the new first file cannot be read; the
  window says that it cannot, and the log says so once.
- A Feffit batch that loses a group, removed while it runs, is reported
  as failed.
- Groups of the same name keep output files of their own, whichever
  button writes them: a scan loaded later, or Autobk Start or a fit on
  one group, wrote over the files of the other.
- An error in the MBACK, LCF or PCA window goes once a group it was met
  on changes or is removed; it stayed on the window until the next run.
- Smoothing μ(E) over MCP with a width of 0, or one far below the energy
  step, replaced the whole spectrum with NaN and reported success. A
  width of 0 or less is refused, and a very small one leaves μ(E) as it
  is.
- Loading a scan no longer writes its `.xmu` over a raw `.xmu` or over
  that of another scan of the same name, and χ and FEFFIT files no
  longer replace a file a loaded group was read from; the output takes
  `_2`, `_3` instead.
- The MCP replies of a Feffit batch and of AUTOBK name each group whose
  result was dropped, and the log names those of a Feffit batch.
- The MCP tools `set_params` and `edit_mu` refuse a value outside its
  field's range.
- AUTOBK and FEFFIT outputs no longer replace a `.chi`, `.bkg`, `.dat`
  or `.fit` file that was not written for the same group and source;
  they take `_2`, `_3`, … instead. A name typed into Output file goes
  over files XAFSView wrote alone, and is refused over any other.
- Save Items no longer replaces a table that holds groups not in the
  current run; it writes `save_items_2_*.txt` instead.
- A FEFF10 run that FEFF gives up on ends with its error on Linux too; it
  could wait without end, and any FEFF run after it.
- A FEFF run no longer replaces other files in the Atoms folder, nor
  lists path files left there by an earlier run; a run with different
  results goes to a `feff_2`, `feff_3`, … folder inside it.
- A spectrum reaching past the transform's k range is refused by AUTOBK
  instead of being cut.
- Extreme settings no longer panic: a kmax of 50 Å⁻¹ or more, an Rbkg or
  taper beyond the transform, a fit with rmin above rmax, and a
  convolution or deconvolution width needing too long a grid are
  computed or refused with a reason.
- An in-situ map with more points than the graphics card's largest
  texture is drawn instead of ending the app.
- Over MCP, `build_feff_inp` refuses a site coordinate outside -1 to 2,
  as the Atoms tab's fields do.
- Over MCP, `insitu_map` and `time_resolved` refuse a save path that is
  a folder or lies in a missing folder before they change the window.
- Over MCP, `open_data` refuses to unstage a file that is not staged.
- Over MCP, `time_resolved` refuses a file that does not exist instead
  of listing it without a time.
- MCP replies of `run_autobk`, `run_multi_autobk`, `load_data` and the
  other tools that work on several items name each item skipped or
  failed, with its reason, instead of only counting them.
- A group label or typed name with `/`, `\`, `..` or characters Windows
  refuses can no longer put output files outside the output folder or
  make names Windows cannot open.
- The Feff tab says when feff.inp could not be saved or loaded.
- An Only FT run whose data differ from an earlier fit's no longer
  replaces that fit's .dat files; its own go to the next number, so a
  set of files on disk always describes one run.
- A name typed into Output file keeps what follows its dots: "scan.001"
  and "scan.002" no longer both write "scank.chi"; only .chi and .bkg
  are dropped.
- Adding a .dat file that holds no FEFF path no longer ends the program;
  the message names the part the file lacks, also for one cut short.
- A line break or tab in a group's label or a file's name is written as
  `\n` or `\t` in output files, where it broke the header or the
  columns.
- Open data's Autobk Start names the staged files that are already
  loaded; when all were, it closed the window without a word.
- Loading staged files, deleting files and auto-deglitching the checked
  groups say which items were left out and why, not only how many.
- A fit whose R range lies past the end of the R grid is refused; in
  q-space it fitted nothing and reported an R-factor of NaN.
- Normalization lowers Nnorm to what the points of the post-edge range
  determine also when they are just too few; the edge step came out in
  the thousands, or not a number.
- A fit of χ(k) data that are 0 through the k range says so instead of
  blaming the model's parameters.
- A fit names the path whose fixed e0, ΔR, σ² or cumulant leaves no
  χ(k); it blamed the variables.
- A very wide convolution or smoothing no longer holds the window for
  minutes: it is computed through a transform, or refused.
- Results of the LCF, PCA, MBACK, peak fit, in-situ map and wavelet
  windows stay once a group they were computed from changes or is
  removed, marked with the groups' names on the screen, in the saved
  file and in the MCP reply; they stayed as if they were of the new
  data. The XANES window's readouts go.
- Glitch markers are drawn only on the spectrum that was searched; they
  stayed on the graph of the next group.
- Edit μ(E) takes the energy range of the group on screen also when two
  groups have the same name, and after a trim.
- The Feffit tab, its graph and the batch table mark a fit as stale once
  its group was reduced again, and the files saved from it describe the
  reduction it was fitted on; they were written as fits of the new one.
- The wavelet window, its log line and its MCP reply name the group,
  k-weight, σ and R range of the map.
- A parameter's expression of more than 400 numbers, names and signs is
  refused; one of some thousands ended the program.
- LCF over an empty energy range is refused; it reported an R-factor of
  NaN.
- PCA suggests a number of components also when the training spectra
  depend on each other, as three mixtures of two species do; its IND was
  NaN there and the suggestion none.
- A fit names the parameter whose value is infinite or not a number, as
  1/0 is; it blamed the model.
- Unit-cell angles that close no cell, as 120, 120, 120, are named;
  building feff.inp never finished.
- An end of the PCA window's E range that was typed, or set over MCP,
  stays when the training set changes; the range went back to that of
  the first training spectrum.
- A FEFF path with a half length below 0.05 Å is refused; the χ(k) it
  gave was not its own.
- FEFF paths whose tables end at different k are summed up to the
  shortest; the sum could end the program.
- `DataSet::enable_refine_bkg` takes effect also after the data set was
  prepared.
- A feff.inp or feffNNNN.dat with an atom coordinate that is no number
  is refused; the atom was put at 0, or it and the atoms after it were
  dropped.
- A feff.inp built with coordinates of -1000 Å or 10000 Å and beyond
  keeps its columns apart.
- The 3D cluster window no longer freezes on a feff.inp whose potential
  index is very large.
- The columns of a saved batch-fit or time-resolved table stay apart
  when a value is very large.
- The site view of a feff.inp names the line of a row it cannot read
  instead of drawing the cluster without that atom, and a comment that
  begins with #, % or ; no longer ends the list of atoms.
- A path expression that uses `vmu`, `vfermi`, `vint`, `rs_int` or
  `gam_ch` is refused by name when the feff file gives no number for it;
  it was taken as 0.
- A feff.inp is read by the cards FEFF10 knows, by their first four
  letters: a row of ATOMS or POTENTIALS that starts with a letter, or a
  mistyped card there, is refused by its line number instead of ending
  the list, and numbers such as -1.7d0 are read. A FEFF10 run also
  writes its paths when the file abbreviates PRINT.
- Open data's file preview keeps its columns apart for numbers of 100000
  and more.
- An Autobk setting typed without Enter is applied to the group it was
  typed for when another tab, window or group is picked, or Start is
  pressed; the field showed the new value over a curve of the old one.
- Entering a number field and leaving it no longer rounds its value to
  the decimals shown, and no longer reduces the group again; leaving the
  font size untouched keeps a zoom set by keyboard, and a header line
  count or font size typed without Enter counts when its window or menu
  closes.
- A Sub base path typed in the Folders tab is taken when another tab is
  opened before Enter.
- Loading or removing a Theory standard in Autobk reduces the current
  group again, so the graph no longer keeps the former theory until the
  next edit.
- The Settings menu stays open while its font size is typed or its MCP
  server box is checked.
- A header line count typed in Open data counts for a build started over
  MCP before the field is left.
- A fit is marked as stale when a path is replaced by another FEFF run's
  file of the same name.
- "Use fit as guess" and "Undo" no longer give a new path the values of
  a removed one.
- A point clicked on another group's curve is no longer removed from the
  current group when the two share a label.
- The curves of a "No fit" or "Only FT" run are marked as stale after a
  setting they were made with changes.
- A Feffit run over several groups names each group it could not fit,
  and why.
- An open Feffit log shows the last run, not the one it was opened on.
- Messages repeat a setting as it was given; a 2.5σ deglitch no longer
  reports 2σ.
- Plot Sites shows the paths of the last FEFF run.
- An MCP call that names a group or an import column by a label several
  share is refused and lists their indices; the index is accepted in the
  same argument.
- The header of a χ or Feffit file states the settings it was made with
  to their last digit; values that fit the XAFSView layout are written
  as before.
- A header line count that leaves Open data fewer columns gives a picked
  column that is gone the pick of a newly opened file; the fluorescence
  mode crashed, and transmission could take I0 and It from one column.
- Open data shows the header line count it found next to a typed one; it
  repeated the typed one.
- MCP `set_params` keeps the value and the expression of a fit parameter
  that a call leaves out; the value became 0 and the expression empty.
- Feffit results: a value or error too small for the fixed decimals,
  such as a third or fourth cumulant, is written with its digits
  (`1.2e-6`) instead of as 0.000000, in the report, the View windows,
  the batch table, the Save items files and the parameter fields.
- LCF and PCA use only energies at which every spectrum was measured,
  and name the spectrum that limits the range; a spectrum that ended
  sooner was extrapolated by a cubic, as larch does.
- The in-situ XANES map's energy grid follows the loaded groups unless
  typed, and a scan has no value where it was not measured; its end
  value was repeated.
- In the in-situ XANES map a group that is not normalized is left out
  and named; its raw μ(E) was drawn as normalized.
- In the in-situ XANES map an infinite Start or Stop is refused.
- In Catch peaks a missing point no longer hides the peaks before it.
- An MCP in-situ map that could not be saved is still reported.
- In Plot Data a curve of a .result file that cannot be read is named
  instead of left out silently.
- In Plot Sites a path file that cannot be read is named and keeps its
  number; the later paths moved down by one.
- A spectrum with a point that is no number (no counts at one energy)
  keeps its normalization, and its background is refused with the energy
  to remove, instead of an empty χ(k).
- A χ(k) that could not be computed is no longer saved as a column of
  zeros; the file is not written and the reason is shown.
- Library: transforms and convolutions refuse an array that is too short
  or holds a value that is no number, instead of panicking or returning
  NaN.
- Library: a second `feffit` with the same parameters works after
  `enable_refine_bkg`.
- A feffNNNN.dat with an unreadable row is refused with its line number,
  instead of being read without that row.
- A number printed as ***** (or --- or ?) in a data file no longer ends
  the scan there, dropping every row below it without a word; the point
  is kept without a value.
- MBACK takes its element and edge from the E₀ its spectrum has now,
  unless they were set by hand; it kept those guessed when the spectrum
  was picked, also after its E₀ was changed.
- MBACK, LCF and PCA say why a run failed only while the settings it
  failed with are set; the line stayed after the setting was corrected.
- The ion chamber and powder weight calculators show an answer, or why
  there is none, only for the numbers now set; it stayed after an input
  was changed.
- The Atoms tab says how a feff.inp build went only while the cell it
  was built from is set.
- The In-situ map window says why no map was built, or how a profile's
  peak fit went, only beside the settings or the profile it was of.
- XANES tools: the region and the arctangent's centre follow the
  spectrum after a new E0, an alignment or a calibration; values typed
  move only by the group's energy shift. Before, they stayed at the old
  energies, and the peak centroid was computed from them.
- A Theory standard that covers only part of the background's k range is
  named, in the log and the MCP reply for each group reduced with it and
  under the Theory row for the current group. Outside its range it
  counts as its end value, as in Larch and Athena, and nothing said so.
- A field takes no infinite or NaN number ("inf", "nan", 1e999) typed in
  it and keeps the value it had; an E range, an energy grid or colour
  limits set so left an empty result. The bound fields of Feffit still
  take inf, which stands for no bound.
- What of a data file is not read is told with the file, in the log and
  in the windows and MCP replies that show it: the rows below a blank or
  text line, rows with too few numbers, and points without a number in
  the columns used. Such a scan came in shorter without a word.
- The LCF, PCA, MBACK and In-situ map windows, the periodic table and
  the powder calculator show small numbers by their digits (3.822e-8
  where 0.0000 was shown), in the MCP replies and the saved LCF series
  and in-situ map files too.
- Plot Data counts a saved result of several curves as one file, and
  says apart how many files could not be read and how many only in part.
- Plot Data's Same height names the curves it leaves unscaled, those
  with no height, below its box and in the MCP reply.
- XANES window: the height of a cursor too small for four decimals, such
  as a valley before the edge, is shown by its digits and not as 0.0000,
  also in the reply of the MCP tool `xanes`.
- A key pressed on a group in the Data window, the Feffit batch or the
  group list of a tool window acts on that group, also when a request
  over MCP removed or moved a group above it; it could remove or pick
  another group, or do nothing.
- LCF and PCA say on a greyed group that it has to be normalized first.
- MCP calls whose last step fails still give what they have, after the
  reason: `feffit_batch` its results table and `time_resolved` its table
  of times when a save fails, `xanes` its table when a cursor finds
  nothing, and `folders` its paths when a working folder cannot be made,
  with the other folders of the call set.
- Plot Data's Save in single file writes the curves as drawn: in 2D also
  the average and the sent Feffit fit, when they are shown, and in 3D
  without the stacking offset, which only 2D has.
- A key pressed on a file or a curve in Open data or Plot Data acts on
  that one, also after a request changed the list.
- Plot Data's average and 3D surface no longer lose the point before a
  missing one: one unreadable μ in a scan left two gaps.
- The MCP tools `graph` and `set_zoom` refuse a graph that is not on the
  screen, its window closed or another tab or view shown, and name the
  call that shows it; they moved the hidden graph and reported its
  range.
- The MCP tool `plot_data` takes the `view` (2D, 3D lines, 3D surface),
  and its reply names the present one.
- Plot Data says why a sent Feffit fit or the average is not drawn, the
  average also when fewer than two curves share an x range, in the
  window; the `plot_data` reply says it of the fit, which it called
  shown in the 3D views.
- Plot Data draws a sent Feffit fit on a saved `.result` graph whose
  header names the fit's axes; it was hidden there, the axis taken as
  "x".
- Plot Data no longer draws a sent k fit over a k.bkg graph, which holds
  μ₀−μ and not kʷ·χ(k); it says why the fit is hidden.
- Removing a Feffit path over MCP (`remove_paths`) leaves the selected
  path selected; removing one before it selected the next path.
- A key pressed or text typed on a Feffit path acts on that path, also
  when an MCP client removed or selected another one meanwhile.
- Send to Plot Data sends an R or q fit as its magnitude, whatever
  component the Feffit graph shows; Re, Im or phase was drawn on a graph
  labelled |χ(R)| or |χ(q)|, over the magnitudes of files. The button
  and the reply name the quantity sent, and the reply no longer tells of
  a model after "Only FT".
- A key pressed or a value typed on a Feffit variable acts on that
  variable, also when an MCP client loaded or added others meanwhile.
- A key pressed or a value typed on a site in the Atoms tab acts on that
  site, also when an MCP client gave other sites meanwhile.
- In every window and tab, a line or a row that comes and goes, such as
  a hint, a warning or the settings of one mode, no longer takes the
  keyboard from the controls below it or gives it to another one.
- In Plot Data, a click on a row of the legend highlights the curve it
  was pressed on, also when an MCP client took a curve away meanwhile.
- The legend of a plot can be dragged by its curve names, and a click on
  the words of its header folds it.
- A Feffit fit whose model overflows says at which variable values it
  did.
- A Feffit fit with no more independent points than variables, or with a
  variable the data do not determine, shows a dash for the uncertainties
  and the reduced χ² it cannot give, and says why. It showed NaN, ± 0 or
  a negative reduced χ².
- AIC and BIC of a Feffit fit that leaves no misfit at all are numbers,
  as in larch; they were -inf.
- LCF, PCA, the alignment, AUTOBK and Feffit refuse a spectrum with a
  value beyond ±1e140, naming the point, its value and what to check;
  they gave NaN, inf or an unfitted background, or said the data were 0.
- MBACK / NEXAFS normalization refuses a spectrum or an f2 without an
  edge step up at E₀, and a match at a scale of 0 or below, and names
  what to check; it gave edge steps such as -6e307 or 4.06 for them.
- MBACK / NEXAFS normalization refuses pre-edge and normalization ranges
  that hold fewer points than the values it fits; one of many equal
  answers was given as the edge step.
- MBACK / NEXAFS normalization gives the same match for a μ(E) in any
  unit. For raw counts, or a signal of 1e-9, the edge step came out
  wrong by orders of magnitude.
- Fit peaks of the In-situ windows gives the same fit for a profile in
  any unit; a very small one gave NaN, a very large one "singular normal
  matrix".
- Fit peaks of the In-situ windows fits a clean peak on a level
  background; it ended with "singular normal matrix".
- Fit peaks of the In-situ windows says why a profile has no fit: no
  peak, a point that is not finite, or where the peak went; it said
  "singular normal matrix".
- Fit peaks of the In-situ windows shows — for an uncertainty the fit
  does not define; it showed ± 0.0000.
- A fit that finishes, or an MCP run_fit / feffit_graph, no longer draws
  its curves on the graph of the Autobk tab while that tab is in front.
  The MCP replies say when the graph they set is not on screen.
- A glitch search that finds nothing over MCP takes the marks of the
  search before it off the graph.
- The graph follows a k-weight set over MCP set_params; it kept the
  curve of the k-weight before.
- Save items numbers a path as its variables do (sig2 is path 2's) and
  names the file of each number in the header. The number was read from
  the file name, and of two paths named alike in different folders the
  second was left out.
- The Fit report and Path summary give the number and file of a path,
  not its place among the paths fitted, counted from 0.
- AUTOBK finishing while the Feffit tab is in front no longer resets the
  zoom of its graph.
- A Feffit variable that starts at its min or max is fitted. It could
  stay there, run off or stop the fit. The fit is now also tried from
  inside the range, and the better result is kept.
- The reply of the MCP tool `set_path` gives the path's index, which the
  tools take, and its number, which its variables end in; it called the
  index "path 1".
- An MCP call that brings another tab or Autobk graph to the front says
  so at the end of its reply; a `deglitch` dry run, `edit_mu` find,
  `load_data`, `open_data`, `build_feff_inp` and `run_feff` did it
  silently.
- Save items names the fitted paths whose numbers lie outside the
  from/to range; their values were left out without a word.
- MBACK / NEXAFS normalization fits over the pre-edge and normalization
  ranges the spectrum was normalized with, as larch does; it used the
  default ranges, which changed the edge step for a spectrum with its
  own.
- MBACK / NEXAFS normalization says when the chosen edge is tabulated
  more than 50 eV from the spectrum's E₀; a wrong element showed only as
  an odd edge step.
- A fit refused for its data gives the reason without "dataset 0:".
- An error in a path's expression names the path, and one in a
  parameter's expression the parameter; both read "path parameter
  expression" with no name.
- The reply of an MCP call that turns on "Show all groups" or "Show all
  fits" says so.
- The Feffit tab's path list shows each path's number, and the MCP tool
  `add_path` returns it with the index.
- The MCP tool `feffit_graph` sets the Feffit tab's "Show all fits"
  (`show_all_fits`); `space` may be left out.
- The `remove_paths` reply, the status line after `add_path`, and Load
  inp's lines on missing path files give each path's number; paths of
  different FEFF runs share file names.
- MBACK takes a spectrum for the K or L edge nearest its E₀, with
  Athena's exceptions for edges rarely measured. Any K edge within 25 eV
  was taken over a nearer L3 edge: Er L3 at 8358 eV for Ni K, Pr L3 for
  Cr K, La L3 for V K.
- The library's `mback`, `mback_norm` and `diffkk` refuse energies that
  run back: `mback` could panic on them, and `mback_norm` matched over
  the wrong points. The app sorts a scan when it reads it.
- An E₀ set outside a group's data is told, by group and with both
  values: the reduction takes the one it finds on μ(E) in its place, as
  larch does, and nothing said so.
- The wavelet map gives R as it is for any k step: a step whose inverse
  is no whole number (0.03, 0.08) put it up to 4 % off. χ(k) on uneven
  steps is interpolated onto even ones, and the window says so.
- The In-situ map opens a series file whose rows run down in energy:
  pairs of columns came out as an empty map, columns on one energy as a
  map from right to left.
- A linear combination fit that is given the same standard twice no
  longer starts from weights of up to 1e15; the two share the weight.
- The PCA window names the spectra checked for training that it leaves
  out, as they have no normalized or flattened μ(E); they were dropped
  with no word.
- `diffkk` added its correction to f1 with the wrong sign; f′(E) now
  agrees with larch 2026.3.1 and with the real part of a known
  resonance.
- The saved measured times say in their header what n/a means.
- MBACK solves its fit directly instead of searching for it. For an
  element whose tabulated f″ slopes over the scan, the search could stop
  at a wrong edge step.
- A refused MCP `mback` call names the spectrum, the element and the
  edge it was run for: without `z` they are guessed.
- A path's E0 shift used a slightly outdated electron constant (4.5e-8
  relative); it now uses the same one as the rest of the program.
- A fit that matches its data exactly gives no uncertainties, and Feffit
  says why, instead of ± 0 or a number made of rounding: Feffit, peak
  fit, linear combination, alignment, log ratio and Fit peaks of the
  In-situ windows.
- A theory χ(k) file whose k falls or is out of order is sorted by k
  when it is read, as a spectrum's file is by energy; the library
  refuses such a standard by name. The background was fitted to it as if
  its points were in order, which bent it.
- Plot Data sorts a file by its x when it is read; one with rows out of
  order gave a wrong f′ and f″. A raw scan stays as it was recorded.
- A Plot Data file with NaN in place of a missing value says what it
  means, in the heading of its x column.
- MBACK guesses the element of a spectrum not computed yet; it kept that
  of the spectrum picked before. Where the edge found is not a K or L
  one it leaves the element and the edge to be set, and runs only once
  they are.
- MCP `plot_data` with `add_groups` is an error when no loaded group has
  a curve of the graph item, and keeps the curves it had.
- MCP `ion_chamber` refuses a gas listed twice; it computed with the
  first of the two alone.
- A small edge step, as of a current measured in amperes, shows its
  digits on the Autobk tab and in the headers of the saved files, not
  0.000.
- Taking auto off for E₀, the edge step or the pre/norm ranges starts
  the fields at the values set for the group, and at those found only
  where they are on auto. A range set past the data came back cut to it,
  and the next Run gave another edge step. The Autobk tab says when a
  range lies wholly outside the data.
- The axis limits and the pinned point of a weak signal are told by
  their digits, not as 0.000000.
- An `.xmu` file keeps eleven digits of μ whatever its size; for a
  current near 1e-8 it held two or three.
- Add path names the files it could not add on the status line; the
  count of those added took its place.
- A weak signal, such as a current near 1e-8, keeps its digits in curves
  saved from Plot Data, exported in-situ maps, the peak list and the
  file preview. It was saved or shown as zeros, or cut to four digits.
  The y values of a `.result` file are now in exponent form.
- An `.xmu` or `.bkg` file with a point that has no number says in its
  header what NaN means; a `.bkg` held a zero there.
- A value that a fit leaves on its min or max shows no ± and says that
  it is on its bound. One that acts only through it, as the σ² of a path
  whose amplitude ended at 0, shows none either; the others keep theirs.
  Whether they do no longer depends on the last digit of the data or on
  the build: a value that stopped within a rounding of its bound could
  cost every value its ±.
- The in-situ colour limits, the edge step, and Plot Data's target y and
  Stacking can be dragged for a weak signal, such as a current near
  1e-8, where one point of a drag passed over all of it. The edge step,
  target y and Stacking can be for raw counts too, where a drag hardly
  moved them. Stacking, also in Autobk, takes more than 5. The edge step
  can be set down to 1e-12; it stopped at 1e-6.
- The ion chamber's sensitivity is dragged by a hundredth of its value;
  a fixed step of 1e-8 passed over all of 1e-9.
- `reduce_group` refuses a group that holds only χ(k), saying that it
  has no μ(E), and leaves it as it was; the group lost its χ(k).
- Over MCP, `lcf`, `pca` and `mback` refuse a group picked in an earlier
  call that has since lost the data they read, and change no setting;
  `mback` answered "no result".
- A spectrum without an edge step (a flat one, or a step below 1e-12 or
  1e-9 of its μ) is refused with the reason; it was normalized by a step
  of 1e-12. With an edge step set it still normalizes.
- An edit of μ(E) that would remove every point, such as a trim window
  beside the measured range, is refused with the range measured; before,
  it left the group empty.
- A number sent over MCP, and a session read from JSON by the library,
  keep their last digit.
- A zoomed graph keeps its zoom when it is drawn again with nothing
  changed and a curve has a missing value; it went back to the whole
  range.
- Where an energy was measured twice, mostly between 16.4 and 32.8 keV,
  the first and second derivatives of a normalized spectrum are divided
  by the same energies as larch's, 0.5 meV apart instead of 1 meV, and
  `diffkk` transforms on the energies given. Edge step and normalized
  μ(E) were not affected.
- A theory standard with a point that is no number is refused when it is
  loaded, and the one before stays, instead of giving an unfitted
  background without a word.
- A fit whose values start in the middle of their min–max ranges, or next
  to it, no longer stays at its start, as in larch: a bounded fit is
  searched on until no step inside the ranges makes it better, and says
  so when it gives up before that. The PCA scale too.
- Feffit: a definition such as `b + 0.001*sqrt(dT)` with dT fixed at 0
  has the uncertainty of b, as in larch, and not ± 0.
- **Scans with a missing or infinite energy**: Edit μ(E) opens with the
  energies the scan has; "Remove range" could delete the whole spectrum
  when the last row had none. An in-situ XANES map of such scans is
  built over the energies they share instead of coming out empty, and a
  series file's rows without an x are left out. Plot Data's 3D surface
  draws such curves; it stayed empty, or closed the app when they ended
  at an infinite x.
- A background whose search stops at its evaluation limit now says so
  for its group; it was shown and exported as if it had settled.
- A FEFF run in a folder with an earlier run's feffNNNN.dat lists only
  the paths it wrote itself, and says so when it wrote none.
- The derivative graphs, Plot Data's included, say at which energies
  they have a gap because the energy was measured three times, or twice
  at an end. Plot Data drew a slope of 0 there, and its peak search,
  averages and saved tables took it as measured.
- Two variables, or peaks, of which the data tell only the sum have no
  uncertainty, and the fit names them and says to fix one. lmfit gives
  each a number made of the error of its differences: ± 0.57 for a value
  that may be anything.
- A fit behind a window that lets nothing through, as a Kaiser window
  without a taper, is refused with the taper or the range as the reason,
  and the data set named. In q space it "ran", with the start values, χ²
  0 and no uncertainties; of several data sets with their own
  uncertainty of χ(k), it was a fit of the others alone.
- A background, χ(R) or χ(q) behind a window that lets nothing through
  is told with its group, naming the setting to change. The curves were
  0, or a background fitted to nothing, without a word.
- The In-situ window's fit of Gaussian peaks says when it gave up after
  its 100 steps. Its values were shown like those of a fit that had
  settled.
- The library's `mback` and `diffkk` say when their search gave up
  before it settled.
- The library's `smooth` with an `npad` of 0 carries the curve on past
  the end of its grid, as larch does. The last point had the value of
  the grid's end.
- The library's `rebin_xafs` with a spline refuses energies that do not
  increase within a bin, as larch does; its μ(E) had a NaN there.
- A column file with its energies in keV is read as such and converted
  to eV, and the log, the windows and the MCP replies say so. It was
  read as if it were in eV, so E₀, the normalization and the background
  were wrong or failed. A few bad rows do not change the guess, and a
  column labelled as an angle is left as it is.
- A file with one column beside its energies opens as Raw μ; I0 and It
  were both guessed on that column, so μ was 0 everywhere.
- Open data and Plot Data's file selection fit their windows: "Clear
  all" and the scroll bars were cut off at the right edge, and more so
  at a large font size.
- Column labels are read above a dashed line, with a unit after a space
  or in square brackets ("Energy (keV) I0 It [V]") and behind "#L", "#C"
  or a second "#", as SPEC and some APS and NSLS beamlines write them;
  they were lost, and I0 and It guessed by position.
- A title line straight above the columns, such as "# Cu transmission
  scan 3", no longer decides which column is I0 and which is It; μ could
  come out negated.
- A column guessed in Open data makes way for the ones chosen by hand.
  Choosing the second column as the energy left I0 on it, and choosing
  only It could put I0 and It on one column, giving μ = 0. A changed
  header line count works out the mode and the columns again and keeps
  what was chosen, and a file with energy, I0 and fluorescence columns
  but no It opens in Fluorescence, also with further columns such as a
  time.
- A column's role is no longer read from the inside of another word: a
  file with energy, mutrans (or mu_trans) and i0 opens with its μ
  instead of ln(I0/μ), and a column such as roi0, diff or translation is
  not taken for I0, the fluorescence or It.
- An energy column named only by its unit, as in "# Point keV I0 It", is
  found in Open data and Plot Data, which took the first column.
- Open data no longer guesses I0 or It on a column labelled as a time, a
  point number or another signal; the role is then "none".
- Open data reads the energies of a file saved with Plot Data's Save in
  single file from their own column when a curve has a name such as
  `cu_xmu, 300 K`; before, it could take the energies for μ(E).
- A `feffit.inp` that numbers a path below 0 or above 999999999 is
  refused with its line; such a line was passed over, or the next path
  added got the number 0.
- A `feffit.inp` that sets a parameter for path 0 (`s02 0 amp`) gives it
  to every path that sets none itself, as Demeter does; before, path 0
  was listed as a path without a file and its values were lost.
- Load inp reads a `feffit.inp` in every spelling Demeter reads: other
  names (`kw`, `dk1`, `ss2`, `amp`, `qspfit`, `nodegen`), blanks, tabs,
  `=`, `:` or `,` between them, upper case and `*` comments. Before, a
  line in another spelling than XAFSView's was left out and the fit ran
  without it. `set AMP` beside `guess amp` is one variable, as in FEFFIT.
- Load inp says what it does not read. A `feffit.inp` whose fit would be
  another one in the tab (a second data set after `next`, `include`,
  `local`, a path parameter the tab has not, `path 2.5`) is refused with
  its line, and the tab stays as it was; any other line that is not read
  (`epsdat`, `bkg = yes`, a number that is none, lines after `end`) is
  named in the Log. A path with parameters but no file line is named as
  that. A line at which the fit would stop (a name defined twice, a
  function it does not know) is named too, before a fit is run.
- Plot Data applies G_kweight and the monitor clamp to a plotted file as
  it was read; one that could no longer be read kept its curve at the
  old setting, without saying so.
- Deleting files in the picker of Plot Data or Open data takes only
  those from what is picked and plotted; a plotted file that was gone
  from the disk went from the plot too, and a picked scan was left out
  of the import without a word.
- Feff tab: a run that stopped unexpectedly ends as failed instead of
  showing as running for good.
- A feffit.inp whose sigma2 uses `debye(t, theta)` or `eins(t, theta)`
  now fits: they are read as `sigma2_debye` and `sigma2_eins`; before,
  the fit stopped at an unknown function.
- A k range, dk, R range, dr or k-weight of a `feffit.inp` that is
  outside the tab's field is no longer taken over: the tab keeps its
  value and the log names the line. Until now it was cut to the end of
  the field without a word (`kmax = 22` became 20).
- Without a Feffit and a Data folder, the files of a fit went into the
  folder the program was started from, and χ files too for a group read
  from no file. They now go to the folder of their kind, the Data folder
  or the one the scan was read from, and are refused with the reason
  where there is none; a source folder that was removed is not made
  again.
- Load inp takes a `feffit.inp` as the whole fit: without a `nofit` line
  it is a fit, without a fit space it is in R space, whatever the tab or
  the file loaded before had set; the log names each setting the file
  gives no value for, with the value that stays.
- A title in a `feffit.inp` sets nothing; `title = Cu foil, kmin = 9`
  set kmin to 9.
- A file taken off in Plot Data's picker and picked again is read again,
  as the graph item picked by then. It kept its earlier curves, a
  transmission scan picked again as fluorescence its transmission.
- A file removed in the Plot Data window while the picker is open leaves
  the selection there too. OK plotted it again.
- OK in Plot Data's picker leaves the caught peaks where the same files
  are selected. They were dropped though no curve changed.
- In Plot Data a file or group named "fit data", "fit model" or
  "average" keeps its name in the legend; the sent fit or the average is
  numbered beside it. The peak list and the highlight went by the name
  the legend had given to the other curve.
- An unanswered question about deleting files goes with its window. It
  came back at the next opening of the picker or Open data, over another
  selection.
- A relative path in the Folders tab, of the `folders` tool or in kept
  settings lies in the Sub base folder, and is refused with the reason
  without one; it meant a folder below the one the program was started
  from. A path counts once its field is left, so nothing is written into
  half a name.
- The dialogs to open a file offer "All files" on Linux too: a file
  saved under a name typed without its ending was not listed.

## [0.4.1] - 2026-12-17

### Changed

- **rsplot 0.9.0.** A graph's toolbar, pointer readout and Limits rows take
  the palette of the graph's own background, so on the dark canvas they are
  dark as well; the dark canvas's data area is black. The pointer readout
  and crosshair no longer lag behind the pointer.
- The graph shows rsplot's toolbar alone. The crosshair, Symbol and Limits
  buttons on a row beside it are gone: the crosshair stays in the toolbar's
  options menu, which now turns its guide lines and readout on and off
  together, and the curve style button stays in the toolbar; the symbol size
  and shape choice went with the Symbol button.
- The manual describes the current graph toolbar, no longer offers wheel
  zoom (it is off), and its screenshots are retaken.

## [0.4.0] - 2026-12-16

### Added

- **3D views**: the wavelet map switches between the 2D map and a 3D
  surface, and Plot Data draws its files and groups as 2D curves, 3D lines
  or a 3D surface.
- **Bounds on FEFFIT variables**: each guess takes an optional min and max,
  set up as lmfit does; a cleared field is no bound.
- **Multi-path models**: per-path variables are numbered by path number and
  duplicates are refused; a `feffit.inp` import reads per-path `degen`
  lines, expression-valued `set`/`guess` lines and `!`/`#` comments, and a
  definition that reads `reff` is evaluated for each path's own `reff`.
- Screen tests drive Autobk Start, Multiple AUTOBK, every tab and window,
  and a background job whose groups are moved or removed while it runs.

### Changed

- **egui / eframe 0.38.1 and rsplot 0.8.2.** eframe 0.38.1 honours a
  screenshot request on an immediate viewport, so the vendored eframe patch
  for pop-up screenshots is gone.
- **feff10 0.2.4**; `ff2x` is written at print level 3.
- Background jobs, the Edit μ(E) undo, the Autobk output file name and the
  Feffit tab's run fits follow their group by index when groups are removed,
  moved or cleared, instead of by label: labels can repeat. Edit μ(E) keeps
  an undo history per group.
- The Feffit guess Undo survives removing a path: it restores the remaining
  paths' values by name.
- Plot Data numbers a label already plotted (across files and groups), reads
  each staged file as the item it was staged as, and drops the caught peaks
  whenever its curves change.

### Fixed

- `feffit`: degenerate spectra, empty ranges and mismatched lengths return
  errors instead of panicking across `pre_edge`, `find_e0`, `autobk`,
  `mback`, `mback_norm`, `diffkk`, `rebin_xafs`, `smooth`,
  `xas_deconvolve`, `lincombo_fit`, `pca_train` and `pca_fit`, matching
  larch's refusals; the mback fits and `feffit` stop at a non-finite
  residual as lmfit does; `pca_fit` fits the component counts larch fits;
  `interp_linear` and the cubic spline return NaN for a NaN abscissa.
- Every GUI reduction goes through one `reduce_group`, so LCF, PCA and
  XANES see the points normalize used, and χ(k) is resampled onto the
  transform's k grid.
- The PCA components slider stops at the count the training set can fit.
- `resample_matrix` and `average_curves` sort each curve by x first, so a
  descending scan averages correctly.
- Feffit: the previous result is cleared before every run; a non-finite or
  descending k is refused; the provenance header records the fit's FT
  window; outputs of a multi-group run get distinct names.
- Detached windows reopen under a fresh viewport; the FT-window band on the
  plot is editable and band drags stay within the field ranges.
- The header-line count re-reads the file once an edit ends and is kept
  when the re-read fails; `.result` files split their curves at blank lines
  and are not loaded twice.
- Folder settings saved by 0.1.2 load, and R/q files 0.1.2 wrote in the
  four-column layout read |χ| again.
- The Open data browser hides only the `.dat` files the app writes, not
  every `.dat`.
- Every input has an accessible name.

## [0.3.0] - 2026-10-18

### Added

- **MCP tools for every window and tab** — 30 new tools beside the 0.2.0
  set, each calling the function its button or menu item calls, so an agent
  can drive and check the whole GUI without synthetic mouse input:
  `open_window` / `close_window` / `set_theme`; `plot_data` and
  `feffit_graph` for the Plot Data window; `folders`, `data`, `open_data`,
  `theory`, `run_multi_autobk`, `set_path`, `feffit_file`, `feffit_batch`,
  `build_feff_inp`, `run_feff` and `plot_sites` for the tabs; `xanes`,
  `mback`, `lcf`, `pca`, `wavelet`, `edit_mu`, `time_resolved`,
  `periodic_table`, `ion_chamber`, `powder`, `ke_convert`, `log` and `about`
  for the Tools windows; and `graph`, which makes the mouse gestures on any
  1-D plot (zoom, box zoom, pan, click, band drag, legend click). `set_graph`
  / `feffit_graph` gain `show_range`, `insitu_map` gains `scan` / `x` for a
  map-cell click, and `edit_mu remove_point` falls back to the pinned pick.
- **`screenshot(window=…)`** captures an open pop-up window. eframe 0.36.2 is
  vendored with a one-hunk patch for it: its immediate viewports dropped the
  screenshot command.
- **Korean quick-start manual** with screenshots, `doc/manual-ko.md`, linked
  from the README.

### Changed

- **rsplot 0.6.1**: per-curve storage-buffer bindings (DX12/WARP read every
  draw's uniform block from the last one bound, so overlaid curves came out
  in one colour) and target-encoding colour fixes that brighten the Linux
  rendering to the Color32 values.
- **Solid scroll bars** in every theme: a height-capped list (the legend,
  results footers, Plot Data's lists, the import and browser lists) shows
  its bar whenever it overflows, as Qt does, instead of only on hover.
- Side panels keep their width: their controls sit in a both-axis scroll
  area, so a row that cannot wrap scrolls instead of widening the panel every
  frame; the Autobk panel opens at 460 px and the In-situ reference combo
  truncates to the room left.
- An MCP session no longer expires after five idle minutes.

### Fixed

- `feffit`: a k-space fit with data ending below the fit's kmax (an AUTOBK
  kmax under the Feffit one) panicked with index out of bounds; a k-range
  holding no data, or fewer points than variables, is now an error in every
  fit space instead of a panic or NaN statistics; `pre_edge` and
  `mback_norm` return an error on an empty normalization range instead of
  panicking.
- Run FEFF failed on Windows with a Config error: the FEFF10 stage-worker
  hook now runs first in `main`.
- MCP path arguments are respelled natively, so a forward-slash Windows path
  no longer travels into the session as `C:/…`.
- The Open-data window's Autobk Start writes the AUTOBK files (`k.chi`,
  `r.chi`, `e.bkg`, `k.bkg`) per reduced group, as the Autobk tab's Start
  does and the manual promises.
- With "auto pre/norm" on, the disabled Pre1/Pre2/Nor1/Nor2/Nnorm fields
  show the ranges the reduction used; leaving auto seeds the manual fields
  from them.
- Legend labels elide around their distinguishing core — the prefix and
  suffix all rows share are cut on token boundaries — and a lone fit's rows
  keep the label stem.
- Plot Data: a fit sent from the Feffit tab is drawn only on its own x axis
  and its item decides the axes of an otherwise empty window; each overlaid
  Feffit group gets two colours of its own; the canvas follows the dark/light
  theme.
- In-situ map: the profile axes are labelled from the map, not the last
  curve.
- An Edit μ(E) edit re-reduces the current group, so E0 and the k/R graphs
  stay live instead of blank until the next AUTOBK run.
- Open New file raises the loader window when it is already open behind the
  main window.
- An MCP screenshot of a pop-up could wait forever on a slow GPU (wgpu runs
  the readback callback only on a later GPU submit): the app keeps
  repainting while a shot is pending and fails one after five seconds.
- The `graph` tool refuses every non-graph window with one message.

## [0.2.0] - 2026-10-16

### Added

- **In-situ map window** (Tools › In-situ map, or the Autobk tab's new Analysis
  group), ported from the BL10C_XAFS PyMca app: a scan series as a 2-D map of
  RDF |χ(R)| or XANES μ(E) (norm or flat), built from the loaded groups or a
  legacy series `.dat`, with reference subtraction, click/drag profile
  extraction with a marker line, one-click **Re-reduce & build**, an
  OriginPro-ready map export, and **Fit peaks** — PyMca's Specfit "Simple Fit"
  on the profile (area Gaussians on a linear background, Mariscotti peak
  search, every FWHM tied to the highest peak's).
- **Embedded MCP server** (`--mcp [port]` or a Settings toggle; streamable
  HTTP on 127.0.0.1) for AI-agent control, with load_data (one file or a
  batch), set_params, run_autobk, run_fit (fit / nofit / only_ft),
  get_results, screenshot, add_path, select_groups, remove_groups,
  remove_paths, set_graph, set_tab, set_zoom, deglitch and insitu_map tools.
- **FEFF10** in-process backend enabled and made the **default** (feff10 ≥
  0.2.3); FEFF8L stays selectable. The runner normalises the PRINT card so
  FEFF10 always writes the path files.
- **Automatic glitch detection**: `xasdata::find_glitches` / `auto_deglitch`
  (7-point rolling median, MAD-sigma threshold); Edit μ(E) gains **Find**,
  **Remove** and a batch over the checked groups, plus a "use clicked" button
  that seeds the remove-point energy from the plot pick.
- **Plot Data**: a raw scan file type (intensity ratios and bare channels
  against energy, with an optional clamp of non-positive counts), **Add loaded
  groups** to overlay in-memory groups, and the shared file browser (Open data
  and Plot Data) with Up / sub-folder navigation and **Delete** behind a
  confirmation dialog. Legends past 15 entries start folded to an N-curves
  header.
- **Settings and working folders persist** across runs (font size, dark/light,
  the five folders, window geometry); the MCP toggle stays per-run.
- Numeric **axis-limits row** behind a Limits toolbar toggle on every plot; all
  eight FT windows in the window combos; a live **feff.inp preview** on the
  Atoms tab; "Go to Feffit" on the empty Fit report tab; shift-click range
  check and move up/down in the Data window; empty-state hints on curveless
  plots and the Feff editor.
- `xasdata`: column roles match parenthesised channel names (`Ch1 (I0)`,
  `Ch2 (IT)`), label lines split on tab or comma before whitespace, and an
  opt-in **clamp of non-positive monitor counts** (`MonitorPolicy`; a checkbox
  on the reading-format chooser, off by default).

### Changed

- GUI stack on **egui/eframe 0.36** and **rsplot 0.6** (wgpu 30); the
  `xafsview` binary needs Rust 1.95. Forms use rsplot's native form helpers at
  desktop density: group boxes span the panel, numeric fields share one width,
  primary buttons take the theme accent, and plots follow the dark/light
  toggle.
- Layout: status bar at the window bottom, About under a Help menu, the
  Feffit_txt tab renamed **Fit report** (MCP set_tab keeps the alias), the
  Atoms tab in two columns, Autobk Start and Feffit Run pinned below their
  scrolling forms, detached windows scroll with pinned action rows.
- The AUTOBK reduction runs on the background job; replots diff the declared
  curves against the retained ones (selecting 66 groups: 243 ms → 26 ms);
  kʷ·χ graphs autoscale y over the FT k-window; the graph title names the
  focused group.
- `feffit()` rejects varied parameters no path references (as UWXAFS feffit
  does) instead of returning NaN uncertainties.
- Fonts: DejaVu Sans and the first readable system CJK face join the fallback
  chain, so arrows, box-drawing glyphs and Hangul paths render.

### Fixed

- Undo restores the group its snapshot came from; the Autobk Output file,
  manual E0, Edit μ(E) energies and the XANES/MBACK/LCF/PCA inputs re-seed
  when the current or picked group changes; MBACK's edge guess prefers K, then
  L3, within 25 eV.
- KeConvert took a second square root in E→k; "deg of free" shows n_idp −
  nvarys; "Use fit as guess" adopts the per-path locals; the Feffit Results
  box names the fitted group; the Feffit batch runs over the session's checked
  set.
- Plot Data: peak markers no longer accumulate across rebuilds; the status
  line and peak table follow every trace-set change; the Feffit overlay
  honours G_kweight and Same height; only energy-overlapping groups overlay on
  energy axes; the view resets when the last curve is removed.
- Legend viewport sizing, overlay-text clipping, status-line truncation, combo
  popup height, detached-window footers, raw listings that require a scan
  table, series headers with a trailing tab, and the 10C "Date and Time"
  header in the measured-time window.

## [0.1.5] - 2026-07-06

### Changed

- Plotting migrated from `siplot` to **`rsplot` 0.5.0** (the renamed successor;
  identical API and pins).
- **Batch operations run on a background job** with a spinner + `done/total`
  progress in the status strip — Multiple AUTOBK, batch μ(E) (Open data →
  Autobk Start), Feffit Run, and the Feffit batch "Run all" no longer freeze
  the UI. One job at a time; results apply on the main thread when done, and
  the Feffit editor stays usable while a fit runs.
- **Session log**: the status strip keeps only the latest line, but every
  message now also lands in a cumulative Log window (button on the strip, with
  an error-count badge). Batch failures log each file's reason instead of a
  bare counter.
- Feffit paths are a selectable list (enable box, label, reff per row) instead
  of the one-at-a-time "Path index" spinner.
- Feffit results show a **stale badge** when any fit input (paths, variables,
  transform, functions, mode) changed since the shown fit.
- Clearer action labels: Atoms "Execute" → **Build feff.inp**, Feff "Execute" →
  **Run FEFF**, Feffit "Graph type" → **Component**, batch "Show all fits on
  the graph" → **Show all fits**.
- Every detached window carries the standard inner margin (content no longer
  hugs the OS-window edges).
- The Extract-XAS-measured-time window states up front that timestamp parsing
  is not implemented yet (times show "—").

## [0.1.4] - 2026-07-03

### Changed

- Autobk data loading is now one in-app **"Open data"** window: an Up / sub-folder
  browser anchored on the Data folder plus a two-pane staging list (`=>`/`<=`,
  Sort, Clear all) that lists raw scans only. A single **Autobk Start** builds
  μ(E) for every staged file and reduces them. Both "Open New file" and the Data
  window's "Add data files…" open it, replacing the separate "Make μ(E) from
  files" batch picker.
- The Open-data file preview shows the whole file (was capped at a few rows).
- Removed **Calc XMU** and the **Loading** mode; the flow is unified on Autobk
  Start.
- The Open-data Selected pane mirrors the currently loaded groups on open, so
  reopening shows the session; Autobk Start builds only the not-yet-loaded files.

### Fixed

- Autobk and Feffit plots legend each trace by its data / group (file) name, so
  the focused group matches the multi-group overlays instead of showing a bare
  quantity ("μ(E)", "kʷ·χ(k)", …) or "data".

## [0.1.3] - 2026-07-02

### FEFF backend

- **The bundled FEFF8.5L (`feff8l`) external pipeline is now the default backend**
  in the Feff tab. The rpath-fixed `feff8l_*` executables are vendored for
  Linux, macOS, and Windows and resolved automatically next to the app (or via
  `FEFF8L_DIR`), so no separate FEFF install is needed.
- **The in-process FEFF10 backend is disabled in the Feff tab.** Its prebuilt is
  broken on Linux (writes no `feffNNNN.dat`) and Windows (Fortran `lrstat` abort)
  — upstream `Ameyanagi/feff10-rs#1`. The backend code stays in the tree; only
  the UI option is greyed out.

### Added

- Feffit: per-path fit parameters (σ²/N/cumulants), `guess`/`set` terminology,
  add standard variables by name, "Use fit as guess" with Undo.
- Feffit: import a UWXAFS `feffit.inp` ("Load inp"); Save result / Load result /
  Open log; the "View …" result-report viewers; a Fit-mode dropdown
  (fit / no fit / only FT); the K+Q graph item overlaying kʷ·χ(k) and χ(q).
- Feffit Run and the Feffit batch overlay every fit at once (matching AUTOBK's
  "Show all groups").
- Reduce pipeline: reverse FT filling χ(q) (`xftr_group`); an R-window band with
  a Fourier-filtered `*Q.CHI` view; a draggable FT k-window on the kʷ·χ(k) plot;
  a toggleable draggable k/R range band on the Feffit and Autobk graphs.
- Reduce: exposed the post-edge normalization order (Nnorm); manual pre/norm
  ranges now default to XAFSView's (-200/-50/150/400).
- Autobk: auto-run on file load and after a parameter edit; Start auto-runs
  Calc XMU when μ(E) isn't built yet; a "Show background" toggle; a stacking
  waterfall; a loaded-data list with select/remove in the sidebar.
- The original's nine Graph-type views; AUTOBK background files (`e.bkg`/`k.bkg`);
  "Sub base folder" that creates the five working folders.
- Plot Data pulled into its own detached window with a staging picker for
  "Make μ(E) from files"; the `*.result` and `*.bkg` file types; a normalized-μ
  "norm" item; click-a-legend-entry highlight; a wide-table "Save in single file".
- UWXAFS byte-format `.chi`/`.dat`/`.fit`/`.bkg` column files, each with a
  provenance header.
- Multi-file "Open New file" (builds every selected file); an editable
  header-skip override for the reading format.
- The loaded-group manager moved into a detached "Data" window; a shared
  checked-group selection so each tab's Run acts on the same groups.
- UI: graph click pins the nearest curve's name and data point; the selected /
  emphasized curve and its legend row are highlighted; Ctrl/Cmd+A selects all in
  the file lists; shift-range selection for the batch group list.
- A Settings menu with adjustable UI scale.

### Fixed

- Re-enabled eframe `x11`/`wayland` so the Linux build finds a winit backend.
- Bumped siplot 0.3 → 0.4.1 to stop momentum re-zooming a reset view.
- Detached pop-ups reopen after being closed (fresh `ViewportId`).
- Load raw files with CP949/EUC-KR (non-UTF-8) headers.
- Batch "Save χ data+fit" writes to the Feffit folder; the output folder is
  created on demand; `sample.NNN` scans stay distinct in batch outputs.
- feffit resolves `feff8l_*` executables with the platform exe suffix
  (`feff8l_pot.exe` on Windows) — in the library and in the integration-test
  helper, so the Windows CI gate genuinely runs the pipeline instead of
  self-skipping.
- Default the Fit-mode dropdown to "Only FT"; default the Plot Data pickers to
  the Data / Results folders.

### CI

- Added Windows and macOS pull-request gates and wired the vendored `feff8l`
  binaries into all three (Linux / Windows / macOS), so the default backend is
  exercised on every platform — each gate reproduces the Cu first shell
  (reff = 2.5527 Å).

## [0.1.2] - 2026-06-25

Earlier releases predate this changelog; see the GitHub release notes.

## [0.1.1] - 2026-06-25

See the GitHub release notes.

[Unreleased]: https://github.com/physwkim/feffit-rs/compare/0.6.3...HEAD
[0.6.3]: https://github.com/physwkim/feffit-rs/compare/0.6.2...0.6.3
[0.6.2]: https://github.com/physwkim/feffit-rs/compare/0.6.1...0.6.2
[0.6.1]: https://github.com/physwkim/feffit-rs/compare/0.6.0...0.6.1
[0.6.0]: https://github.com/physwkim/feffit-rs/compare/0.5.0...0.6.0
[0.5.0]: https://github.com/physwkim/feffit-rs/compare/0.4.1...0.5.0
[0.4.1]: https://github.com/physwkim/feffit-rs/compare/0.4.0...0.4.1
[0.4.0]: https://github.com/physwkim/feffit-rs/compare/0.3.0...0.4.0
[0.3.0]: https://github.com/physwkim/feffit-rs/compare/0.2.0...0.3.0
[0.2.0]: https://github.com/physwkim/feffit-rs/compare/0.1.5...0.2.0
[0.1.5]: https://github.com/physwkim/feffit-rs/compare/0.1.4...0.1.5
[0.1.4]: https://github.com/physwkim/feffit-rs/compare/0.1.3...0.1.4
[0.1.3]: https://github.com/physwkim/feffit-rs/compare/0.1.2...0.1.3
[0.1.2]: https://github.com/physwkim/feffit-rs/compare/0.1.1...0.1.2
[0.1.1]: https://github.com/physwkim/feffit-rs/releases/tag/0.1.1
