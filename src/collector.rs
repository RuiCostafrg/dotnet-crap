//! Execute an explicitly trusted test command and publish fresh native evidence.
use crate::error::{fail, ErrorKind, OptionExt, Result, ResultExt};
use crate::{
    output::{destination_parent, is_csharp_path},
    scan_with_line_counts, ScanOptions,
};
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, ExitStatus},
    time::{Duration, Instant},
};

/// Collection policy. The caller is responsible for trusting the entire command
/// and pinning its Coverlet dependency. No shell is inserted by this API.
#[derive(Debug, Clone)]
pub struct CollectOptions {
    /// Root containing selected sources. Collection does not apply scoring gates.
    pub root: PathBuf,
    /// Selected files/directories, relative to root; empty selects the root.
    pub paths: Vec<PathBuf>,
    /// New native v1 evidence destination. Existing destinations are rejected.
    pub output: PathBuf,
    /// Executable and argv. Exactly one argument may contain `{results}`, and it
    /// must either equal `{results}` or start with `{results}/`; the
    /// `{results}` prefix is replaced by the private results directory. Use it
    /// as the value of `--results-directory` (or `dotnet-coverage collect -o
    /// {results}/coverage.cobertura.xml`), without `..` components, and explicitly select Cobertura
    /// format. Reports are the regular files under it whose name ends with
    /// `.xml` and contains `.cobertura.`, for example `coverage.cobertura.xml`
    /// or `<guid>.cobertura.xml`.
    pub command: Vec<OsString>,
    /// Exact expected report-file count (not project identity); must be positive.
    pub expected_reports: usize,
    /// Deadline for the immediate trusted test process; must be nonzero.
    pub timeout: Duration,
    /// Worker threads for scanning and verifying the selected sources; `None`
    /// uses the available parallelism. The evidence is identical for any value.
    pub jobs: Option<std::num::NonZeroUsize>,
    /// Conditional compilation symbols, as `ScanOptions::defines`: used only
    /// to resolve `#if` groups in files that do not parse as written.
    pub defines: Vec<String>,
    /// Skip selected sources whose final failure is a syntax error, as
    /// `ScanOptions::skip_unparsed`. Their coverage entries are imported like
    /// those of a selected file with no callables, and the command still runs.
    pub skip_unparsed: bool,
    /// Honor `.gitignore` and `.ignore` files, as `ScanOptions::respect_ignore_files`.
    pub respect_ignore_files: bool,
    /// Include globs, as `ScanOptions::include`.
    pub include: Vec<String>,
    /// Exclude globs, as `ScanOptions::exclude`.
    pub exclude: Vec<String>,
    /// New directory that also receives the validated raw Cobertura reports,
    /// keeping their paths relative to the private results directory, so other
    /// tools can reuse them without running the tests again. Existing paths
    /// are rejected, and it is created only when collection succeeds.
    pub reports_dir: Option<PathBuf>,
}

/// Snapshot selected bytes, run trusted tests in the canonical source root, then
/// validate all fresh Cobertura reports before atomically creating `output`.
/// Errors leave no new coverage artifact. This operation never runs during scan.
pub fn collect(options: &CollectOptions) -> Result<()> {
    validate_options(options)?;
    validate_destination(&options.output)?;
    if let Some(dir) = &options.reports_dir {
        validate_reports_dir(dir, &options.output)?;
    }
    let selection = ScanOptions {
        root: options.root.clone(),
        paths: options.paths.clone(),
        jobs: options.jobs,
        defines: options.defines.clone(),
        skip_unparsed: options.skip_unparsed,
        respect_ignore_files: options.respect_ignore_files,
        include: options.include.clone(),
        exclude: options.exclude.clone(),
        ..Default::default()
    };
    // The scan hashes, parses and verifies each selected file once; its line
    // counts come from exactly those bytes, so no source is read again here.
    let (snapshot, scanned_sources) = scan_with_line_counts(&selection)?;
    let mut sources = BTreeMap::new();
    let mut hashes = BTreeMap::new();
    let mut bindings = Vec::with_capacity(scanned_sources.len());
    for source in scanned_sources {
        let relative = source
            .path
            .strip_prefix(snapshot.root())
            .kind(ErrorKind::InvalidInput)?
            .to_str()
            .context(ErrorKind::Source, "non-UTF-8 source path")?;
        #[cfg(windows)]
        let relative = relative.replace('\\', "/");
        #[cfg(not(windows))]
        let relative = relative.to_owned();
        if relative.contains(':') || relative.contains('\\') {
            fail!(Source, "unsupported source path for native coverage");
        }
        bindings.push((relative.clone(), source.hash.clone(), source.line_count));
        sources.insert(relative.clone(), source.line_count);
        hashes.insert(relative, source.hash);
    }
    if sources.is_empty() {
        fail!(InvalidInput, "collection requires selected sources");
    }
    let mut results_builder = tempfile::Builder::new();
    results_builder.prefix("dotnet-crap-coverlet-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        results_builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let results = results_builder.tempdir().kind(ErrorKind::Io)?;
    let mut command = Command::new(&options.command[0]);
    command
        .args(results_args(&options.command, results.path()))
        .current_dir(snapshot.root());
    let status = run_command(&mut command, options.timeout)?;
    if !status.success() {
        fail!(Collection, "trusted test command failed: {status}");
    }
    snapshot.verify_sources()?;
    let mut reports = find_reports(results.path(), options.expected_reports)?;
    // Copy kept reports first and parse the copies, so the kept files are the
    // exact bytes behind the evidence and are copied before the final source
    // verification.
    let kept = match &options.reports_dir {
        Some(dir) => {
            let (stage, staged) = stage_reports(dir, results.path(), &reports)?;
            reports = staged;
            Some((stage, dir))
        }
        None => None,
    };
    let lines = crate::cobertura::parse_reports_counted(snapshot.root(), &sources, &reports)?;
    let evidence = build_evidence(lines, &hashes);
    let parent = destination_parent(&options.output);
    let mut stage = tempfile::NamedTempFile::new_in(parent).kind(ErrorKind::Output)?;
    write_evidence(&mut stage, &evidence)?;
    stage.as_file().sync_all().kind(ErrorKind::Output)?;
    // Run the native reader, validator and source binding on exactly the staged
    // evidence. The snapshot's hashes and line counts stand in for a second
    // read and parse; the verification below proves those bytes are unchanged.
    crate::evidence::check_snapshot(stage.path(), &bindings)?;
    snapshot.verify_sources()?;
    validate_destination(&options.output)?;
    let kept = match kept {
        Some((reports_stage, dir)) => {
            publish_reports(&reports_stage, dir)?;
            Some(dir)
        }
        None => None,
    };
    if let Err(error) = stage.persist_noclobber(&options.output) {
        let cleanup = kept.map(fs::remove_dir_all).transpose().err();
        return Err(error.error).with_context(ErrorKind::Output, || match cleanup {
            None => "publishing native coverage".to_owned(),
            Some(e) => format!(
                "publishing native coverage (the reports directory was kept: \
                 removing it failed: {e})"
            ),
        });
    }
    Ok(())
}

/// Reject a reports directory that exists, lacks an existing parent, or
/// names the coverage output, before any process work.
fn validate_reports_dir(dir: &Path, output: &Path) -> Result<()> {
    // Compare absolute paths so `coverage.json` and `./coverage.json` match.
    if std::path::absolute(dir).kind(ErrorKind::Output)?
        == std::path::absolute(output).kind(ErrorKind::Output)?
    {
        fail!(Output, "reports directory cannot be the coverage output");
    }
    if !destination_parent(dir).is_dir() {
        fail!(
            Output,
            "reports directory parent must be an existing directory"
        );
    }
    match fs::symlink_metadata(dir) {
        Ok(_) => fail!(Output, "reports directory must not already exist"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).kind(ErrorKind::Output),
    }
}

/// Copy the validated reports into a fresh directory beside `dir`, keeping
/// their paths relative to `results`, and return it with the copies' paths.
fn stage_reports(
    dir: &Path,
    results: &Path,
    reports: &[PathBuf],
) -> Result<(tempfile::TempDir, Vec<PathBuf>)> {
    let stage = tempfile::Builder::new()
        .prefix(".dotnet-crap-reports-")
        .tempdir_in(destination_parent(dir))
        .kind(ErrorKind::Output)?;
    let mut staged = Vec::with_capacity(reports.len());
    for report in reports {
        let relative = report.strip_prefix(results).kind(ErrorKind::Output)?;
        let target = stage.path().join(relative);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).kind(ErrorKind::Output)?;
        }
        fs::copy(report, &target).kind(ErrorKind::Output)?;
        staged.push(target);
    }
    Ok((stage, staged))
}

/// Create `dir` exclusively and move the staged entries into it. Creating the
/// directory fails if anything exists there, so an existing directory is
/// never merged into or replaced (a directory rename on Unix would replace an
/// empty one). If a move fails, the created `dir` is removed; if that
/// removal also fails, `dir` is kept and the error says so.
fn publish_reports(stage: &tempfile::TempDir, dir: &Path) -> Result<()> {
    if let Err(e) = fs::create_dir(dir) {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            fail!(Output, "reports directory must not already exist");
        }
        return Err(e).kind(ErrorKind::Output);
    }
    let moved = fs::read_dir(stage.path()).and_then(|mut entries| {
        entries.try_for_each(|entry| {
            let entry = entry?;
            fs::rename(entry.path(), dir.join(entry.file_name()))
        })
    });
    if let Err(e) = moved {
        let cleanup = fs::remove_dir_all(dir).err();
        return Err(e).with_context(ErrorKind::Output, || match cleanup {
            None => "publishing coverage reports".to_owned(),
            Some(c) => format!(
                "publishing coverage reports (the partial reports directory was kept: \
                 removing it failed: {c})"
            ),
        });
    }
    Ok(())
}

/// Write pretty evidence JSON and a trailing newline through a buffer, since
/// unbuffered pretty JSON issues one `write(2)` per token. The explicit flush
/// reports a deferred write failure as an output error instead of losing it
/// when the buffer is dropped.
fn write_evidence(sink: impl Write, evidence: &crate::Coverage) -> Result<()> {
    let mut writer = std::io::BufWriter::new(sink);
    serde_json::to_writer_pretty(&mut writer, evidence).kind(ErrorKind::Output)?;
    writer.write_all(b"\n").kind(ErrorKind::Output)?;
    writer.flush().kind(ErrorKind::Output)
}

/// Enforce collection policy before any filesystem or process work.
fn validate_options(options: &CollectOptions) -> Result<()> {
    if options.expected_reports == 0 {
        fail!(InvalidInput, "expected report count must be positive");
    }
    if options.timeout.is_zero() {
        fail!(InvalidInput, "test timeout must be positive");
    }
    let mut mentions = options
        .command
        .iter()
        .skip(1)
        .filter(|arg| mentions_results(arg));
    match (mentions.next(), mentions.next()) {
        (Some(arg), None) if results_suffix(arg).is_some() => {
            if results_suffix(arg).is_some_and(climbs) {
                fail!(
                    InvalidInput,
                    "the {{results}} argument cannot contain a `..` path component"
                );
            }
            Ok(())
        }
        _ => fail!(
            InvalidInput,
            "test command requires exactly one standalone {{results}} argument"
        ),
    }
}

/// The placeholder for the private results directory in the trusted command.
const RESULTS_TOKEN: &str = "{results}";

/// Whether an argument contains the placeholder anywhere (even invalid UTF-8).
fn mentions_results(arg: &OsStr) -> bool {
    arg.to_string_lossy().contains(RESULTS_TOKEN)
}

/// The text after the placeholder when `arg` is exactly `{results}` (empty) or
/// starts with `{results}/` (then beginning with that slash), and holds no
/// second placeholder; `None` for every other form.
fn results_suffix(arg: &OsStr) -> Option<&str> {
    let rest = arg.to_str()?.strip_prefix(RESULTS_TOKEN)?;
    (rest.is_empty() || (rest.starts_with('/') && !rest.contains(RESULTS_TOKEN))).then_some(rest)
}

/// Whether a path after the placeholder has a `..` component, which could name
/// a place outside the private results directory.
fn climbs(suffix: &str) -> bool {
    suffix
        .split(std::path::is_separator)
        .any(|component| component == "..")
}

/// Substitute the placeholder argument in the trusted command, which
/// `validate_options` has already shown is the only one.
fn results_args(command: &[OsString], results: &Path) -> Vec<OsString> {
    command[1..]
        .iter()
        .map(|arg| match results_suffix(arg) {
            Some(rest) => {
                let mut substituted = results.as_os_str().to_owned();
                substituted.push(rest);
                substituted
            }
            None => arg.clone(),
        })
        .collect()
}

/// Whether a file name is a Cobertura report: Microsoft's tools write
/// `<guid>.cobertura.xml`, Coverlet `coverage.cobertura.xml` or, under
/// Microsoft Testing Platform, `coverage.cobertura.<timestamp>.xml`.
fn is_report_name(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    name.ends_with(".xml") && name.contains(".cobertura.")
}

/// Find and sort fresh Cobertura reports, rejecting links and count mismatches.
fn find_reports(results: &Path, expected: usize) -> Result<Vec<PathBuf>> {
    let mut reports = Vec::new();
    for entry in crate::selection::walk(results) {
        let entry = entry.kind(ErrorKind::Io)?;
        if entry.file_type().is_symlink() {
            fail!(
                Collection,
                "collector results cannot contain symbolic links"
            );
        }
        if is_report_name(entry.file_name()) && entry.file_type().is_file() {
            reports.push(entry.into_path());
        }
    }
    reports.sort();
    if reports.len() != expected {
        fail!(
            Collection,
            "expected {} fresh *.cobertura.xml reports, found {}",
            expected,
            reports.len()
        );
    }
    Ok(reports)
}

/// Convert parsed line evidence and source hashes into native coverage.
fn build_evidence(
    lines: crate::cobertura::LineEvidence,
    hashes: &BTreeMap<String, String>,
) -> crate::Coverage {
    let files = lines
        .into_iter()
        .map(|(name, points)| {
            let sha256 = hashes[&name].clone();
            (
                name,
                crate::CoverageFile {
                    sha256,
                    lines: points
                        .into_iter()
                        .map(|(line, hits)| (line.to_string(), hits))
                        .collect(),
                },
            )
        })
        .collect();
    crate::Coverage { version: 1, files }
}

/// Refuse existing destinations (including hardlinks/symlinks) and C# names.
fn validate_destination(path: &std::path::Path) -> Result<()> {
    if is_csharp_path(path) {
        fail!(Output, "coverage output cannot overwrite C# source");
    }
    let parent = destination_parent(path);
    if !parent.is_dir() {
        fail!(
            Output,
            "coverage destination parent must be an existing directory"
        );
    }
    match fs::symlink_metadata(path) {
        Ok(_) => fail!(Output, "coverage destination must not already exist"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).kind(ErrorKind::Output),
    }
}

/// Bound the immediate child, reaping it on timeout and on wait failures.
fn run_command(command: &mut Command, timeout: Duration) -> Result<ExitStatus> {
    let mut child = command
        .spawn()
        .context(ErrorKind::Collection, "starting trusted test command")?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return observed_completion(status, start.elapsed(), timeout),
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error)
                    .context(ErrorKind::Collection, "waiting for trusted test command");
            }
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            child
                .wait()
                .context(ErrorKind::Collection, "reaping timed-out test command")?;
            fail!(Collection, "trusted test command timed out");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Apply the completion-observation deadline independently of process scheduling.
fn observed_completion(
    status: ExitStatus,
    elapsed: Duration,
    timeout: Duration,
) -> Result<ExitStatus> {
    if elapsed >= timeout {
        fail!(Collection, "trusted test command timed out");
    }
    Ok(status)
}

#[cfg(test)]
mod deadline_tests {
    /// Even a successful child cannot publish when completion is observed at/after the deadline.
    #[test]
    fn completed_status_must_be_observed_strictly_before_deadline() {
        let status = Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .output()
            .unwrap()
            .status;
        assert!(status.success());
        let deadline = Duration::from_millis(10);
        for elapsed in [Duration::ZERO, Duration::from_millis(9)] {
            assert!(observed_completion(status, elapsed, deadline)
                .unwrap()
                .success());
        }
        for elapsed in [Duration::from_millis(10), Duration::from_millis(11)] {
            let error = observed_completion(status, elapsed, deadline).unwrap_err();
            assert!(error.to_string().contains("timed out"));
        }
    }
    /// Valid baseline options; each test changes one field.
    fn options() -> CollectOptions {
        CollectOptions {
            root: PathBuf::from("."),
            paths: Vec::new(),
            output: PathBuf::from("coverage.json"),
            command: vec![OsString::from("dotnet"), OsString::from("{results}")],
            expected_reports: 1,
            timeout: Duration::from_secs(1),
            jobs: None,
            defines: Vec::new(),
            skip_unparsed: false,
            respect_ignore_files: true,
            include: Vec::new(),
            exclude: Vec::new(),
            reports_dir: None,
        }
    }

    #[test]
    /// A zero report count is rejected before any process work.
    fn validate_options_rejects_zero_expected_reports() {
        let mut options = options();
        options.expected_reports = 0;
        let error = validate_options(&options).unwrap_err();
        assert_eq!(error.to_string(), "expected report count must be positive");
    }

    #[test]
    /// A zero deadline is rejected.
    fn validate_options_rejects_zero_timeout() {
        let mut options = options();
        options.timeout = Duration::ZERO;
        let error = validate_options(&options).unwrap_err();
        assert_eq!(error.to_string(), "test timeout must be positive");
    }

    #[test]
    /// The minimal valid command is accepted.
    fn validate_options_accepts_one_standalone_results_argument() {
        // Length two also proves the minimum-length check is not too strict.
        assert!(validate_options(&options()).is_ok());
    }

    #[test]
    /// A `{results}/` prefix form is accepted as the single placeholder.
    fn validate_options_accepts_a_results_prefixed_argument() {
        let mut options = options();
        options.command = ["dotnet-coverage", "-o", "{results}/coverage.cobertura.xml"]
            .into_iter()
            .map(OsString::from)
            .collect();
        assert!(validate_options(&options).is_ok());
    }

    #[test]
    /// Missing, duplicate, malformed and executable-position `{results}` tokens are rejected.
    fn validate_options_rejects_wrong_results_argument_forms() {
        for command in [
            vec!["dotnet"],
            vec!["dotnet", "test"],
            vec!["dotnet", "{results}", "{results}"],
            vec!["dotnet", "{results}", "{results}/a.xml"],
            vec!["dotnet", "{results}/a.xml", "{results}/b.xml"],
            vec!["{results}", "test"],
            // The placeholder must be the whole argument or its leading path.
            vec!["dotnet", "--x={results}"],
            vec!["dotnet", "a{results}"],
            vec!["dotnet", "{results}x"],
            vec!["dotnet", "{results}\\a.xml"],
            vec!["dotnet", "{results}/{results}"],
            vec!["dotnet", "{results}/a", "--x={results}"],
            vec!["dotnet", "{results}", "--x={results}"],
        ] {
            let mut options = options();
            options.command = command.iter().copied().map(OsString::from).collect();
            let error = validate_options(&options).unwrap_err();
            assert_eq!(
                error.to_string(),
                "test command requires exactly one standalone {results} argument",
                "{command:?}"
            );
        }
    }

    #[test]
    /// A `..` component is rejected; dots inside a name are not.
    fn validate_options_rejects_parent_components_after_the_placeholder() {
        let check = |argument: &str| {
            let mut options = options();
            options.command = vec!["dotnet".into(), argument.into()];
            validate_options(&options).map_err(|e| (e.kind(), e.to_string()))
        };
        let mut climbing = vec!["{results}/..", "{results}/../x.xml", "{results}/a/../../b"];
        if cfg!(windows) {
            climbing.extend(["{results}/a\\..\\..\\b", "{results}/..\\b"]);
        }
        for argument in climbing {
            let (kind, message) = check(argument).unwrap_err();
            assert_eq!(kind, ErrorKind::InvalidInput);
            assert!(message.contains("`..`"), "{argument}: {message}");
        }
        for argument in [
            "{results}/a..b",
            "{results}/..x",
            "{results}/.",
            "{results}/x../...",
        ] {
            assert_eq!(check(argument), Ok(()), "{argument}");
        }
    }

    #[cfg(unix)]
    #[test]
    /// An argument that is not valid UTF-8 cannot hide a placeholder.
    fn validate_options_rejects_a_non_utf8_argument_containing_the_placeholder() {
        use std::os::unix::ffi::OsStringExt;
        let mut options = options();
        let mut bytes = b"{results}/".to_vec();
        bytes.push(0xff);
        options.command = vec![OsString::from("dotnet"), OsString::from_vec(bytes)];
        assert!(validate_options(&options).is_err());
    }

    #[test]
    /// Only the exact placeholder or its `/` form is substituted; the executable is excluded.
    fn results_args_replaces_only_the_placeholder_argument() {
        let results = Path::new("/tmp/dotnet-crap-results");
        let command =
            |args: &[&str]| -> Vec<OsString> { args.iter().copied().map(OsString::from).collect() };
        assert_eq!(
            results_args(
                &command(&["{results}", "test", "--x={results}", "{results}", "plain"]),
                results
            ),
            command(&["test", "--x={results}", "/tmp/dotnet-crap-results", "plain"])
        );
        assert_eq!(
            results_args(
                &command(&[
                    "dotnet-coverage",
                    "-o",
                    "{results}/coverage.cobertura.xml",
                    "t"
                ]),
                results
            ),
            command(&["-o", "/tmp/dotnet-crap-results/coverage.cobertura.xml", "t"])
        );
        // Text that is neither form stays literal.
        assert_eq!(
            results_args(&command(&["x", "{results}x", "a{results}"]), results),
            command(&["{results}x", "a{results}"])
        );
    }

    #[test]
    /// An empty results directory reports the expected and found counts.
    fn find_reports_reports_count_mismatch() {
        let results = tempfile::tempdir().unwrap();
        let error = find_reports(results.path(), 1).unwrap_err();
        assert!(error.to_string().contains("found 0"));
        assert_eq!(
            error.to_string(),
            "expected 1 fresh *.cobertura.xml reports, found 0"
        );
    }

    #[test]
    /// The count check compares exactly rather than requiring a report.
    fn find_reports_accepts_empty_results_when_zero_expected() {
        let results = tempfile::tempdir().unwrap();
        assert!(find_reports(results.path(), 0).unwrap().is_empty());
    }

    #[test]
    /// Nested reports are counted and returned in sorted order.
    fn find_reports_sorts_and_counts_reports() {
        let results = tempfile::tempdir().unwrap();
        let nested = results.path().join("a");
        std::fs::create_dir(&nested).unwrap();
        std::fs::write(
            results.path().join("coverage.cobertura.xml"),
            b"<coverage/>",
        )
        .unwrap();
        std::fs::write(nested.join("coverage.cobertura.xml"), b"<coverage/>").unwrap();
        assert_eq!(
            find_reports(results.path(), 2).unwrap(),
            vec![
                nested.join("coverage.cobertura.xml"),
                results.path().join("coverage.cobertura.xml"),
            ]
        );
    }

    /// Only regular files with a Cobertura report name count; other files and
    /// a directory with the report name are ignored rather than miscounted.
    #[test]
    fn find_reports_counts_only_regular_report_files() {
        let results = tempfile::tempdir().unwrap();
        let report = results.path().join("coverage.cobertura.xml");
        std::fs::write(&report, b"<coverage/>").unwrap();
        std::fs::write(results.path().join("other.xml"), b"<coverage/>").unwrap();
        std::fs::create_dir_all(results.path().join("d").join("coverage.cobertura.xml")).unwrap();
        assert_eq!(find_reports(results.path(), 1).unwrap(), vec![report]);
    }

    #[test]
    /// Microsoft's `<guid>.cobertura.xml` and MTP Coverlet's timestamped names
    /// count; names that merely resemble a report do not.
    fn find_reports_matches_cobertura_names_anywhere() {
        let results = tempfile::tempdir().unwrap();
        let nested = results.path().join("run");
        std::fs::create_dir(&nested).unwrap();
        let reports = [
            results.path().join("7ed21358-c486.cobertura.xml"),
            nested.join("coverage.cobertura.221126210538674.xml"),
            nested.join("x.cobertura.y.xml"),
        ];
        let others = [
            "coverage.xml",
            "x.cobertura.xml.bak",
            "cobertura.xml",
            "x.cobertura",
            "xcobertura.xml",
            "x.Cobertura.xml",
        ];
        for path in &reports {
            std::fs::write(path, b"<coverage/>").unwrap();
        }
        for name in others {
            std::fs::write(results.path().join(name), b"<coverage/>").unwrap();
        }
        let mut expected = reports.to_vec();
        expected.sort();
        assert_eq!(find_reports(results.path(), 3).unwrap(), expected);
        let error = find_reports(results.path(), 4).unwrap_err();
        assert_eq!(
            error.to_string(),
            "expected 4 fresh *.cobertura.xml reports, found 3"
        );
    }

    #[cfg(unix)]
    #[test]
    /// Links in the results directory are rejected.
    fn find_reports_rejects_symbolic_links() {
        let results = tempfile::tempdir().unwrap();
        let target = results.path().join("coverage.cobertura.xml");
        std::fs::write(&target, b"<coverage/>").unwrap();
        std::os::unix::fs::symlink(&target, results.path().join("link.xml")).unwrap();
        let error = find_reports(results.path(), 1).unwrap_err();
        assert_eq!(
            error.to_string(),
            "collector results cannot contain symbolic links"
        );
    }

    /// Sink that accepts nothing, so a buffered write only fails at flush.
    struct FailingSink;
    impl Write for FailingSink {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("sink refused"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// One-file evidence for the writer tests.
    fn sample_evidence() -> crate::Coverage {
        let mut lines = crate::cobertura::LineEvidence::new();
        lines.insert("src/a.cs".to_owned(), BTreeMap::from([(5u32, 2u64)]));
        let hashes = BTreeMap::from([("src/a.cs".to_owned(), "abc123".to_owned())]);
        build_evidence(lines, &hashes)
    }

    #[test]
    /// Evidence goes through the buffer verbatim, with a trailing newline.
    fn write_evidence_matches_unbuffered_pretty_json() {
        let evidence = sample_evidence();
        let mut out = Vec::new();
        write_evidence(&mut out, &evidence).unwrap();
        let mut expected = serde_json::to_vec_pretty(&evidence).unwrap();
        expected.push(b'\n');
        assert_eq!(out, expected);
    }

    #[test]
    /// A small document stays in the buffer, so only the flush can report the failure.
    fn write_evidence_reports_a_flush_failure_as_an_output_error() {
        let error = write_evidence(FailingSink, &sample_evidence()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Output);
    }

    #[test]
    /// Native evidence keeps hit counts, decimal line keys and the snapshot hash.
    fn build_evidence_stringifies_lines_and_copies_hashes() {
        let mut lines = crate::cobertura::LineEvidence::new();
        let mut points = BTreeMap::new();
        points.insert(5u32, 2u64);
        points.insert(12u32, 0u64);
        lines.insert("src/a.cs".to_owned(), points);
        let hashes = BTreeMap::from([("src/a.cs".to_owned(), "abc123".to_owned())]);
        let evidence = build_evidence(lines, &hashes);
        assert_eq!(evidence.version, 1);
        let file = &evidence.files["src/a.cs"];
        assert_eq!(file.sha256, "abc123");
        assert_eq!(file.lines.len(), 2);
        assert_eq!(file.lines.get("5"), Some(&2));
        assert_eq!(file.lines.get("12"), Some(&0));
    }

    use super::*;
}

#[cfg(test)]
mod work_count_tests {
    use super::*;

    /// Child that writes one Cobertura report covering both fixture sources.
    const REPORT: &str = r#"import pathlib,sys
p=pathlib.Path(sys.argv[1])/'run'; p.mkdir()
(p/'coverage.cobertura.xml').write_text('<coverage><sources/><packages><package><classes><class filename="A.cs"><lines><line number="1" hits="1"/></lines></class><class filename="B.cs"><lines><line number="2" hits="0"/></lines></class></classes></package></packages></coverage>')
"#;

    #[test]
    /// Each selected file is read and hashed four times (snapshot, the
    /// snapshot's own verification, after the command, before publishing),
    /// and decoded and parsed once. Counted, not timed.
    fn collect_reads_hashes_decodes_and_parses_each_file_a_fixed_number_of_times() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("A.cs"),
            "class A { int F() { return 1; } }\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("B.cs"),
            "class B {\n int G() { return 2; }\n}\n",
        )
        .unwrap();
        let options = CollectOptions {
            root: dir.path().to_owned(),
            paths: Vec::new(),
            output: dir.path().join("native.json"),
            command: ["python3", "-c", REPORT, "{results}"]
                .into_iter()
                .map(OsString::from)
                .collect(),
            expected_reports: 1,
            timeout: Duration::from_secs(60),
            jobs: None,
            defines: Vec::new(),
            skip_unparsed: false,
            respect_ignore_files: true,
            include: Vec::new(),
            exclude: Vec::new(),
            reports_dir: None,
        };
        crate::work::take();
        collect(&options).unwrap();
        let files = 2;
        assert_eq!(
            crate::work::take(),
            [4 * files, 4 * files, files, files],
            "[reads, hashes, decodes, parses]"
        );
        let native: serde_json::Value =
            serde_json::from_slice(&fs::read(&options.output).unwrap()).unwrap();
        assert_eq!(
            native["files"]["A.cs"]["lines"],
            serde_json::json!({"1": 1})
        );
        assert_eq!(
            native["files"]["B.cs"]["lines"],
            serde_json::json!({"2": 0})
        );
    }
}
