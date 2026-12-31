//! Scan C# sources and render source-bound CRAP reports.
//!
//! Scanning returns a typed report even when a quality policy fails. Invalid
//! input returns an error. Rendering builds a string; callers own output writes
//! and process exit policy. See `examples/scan.rs` for a runnable consumer.
//!
//! ```no_run
//! use dotnet_crap::{scan, ScanOptions, ReportFormat};
//!
//! let result = scan(&ScanOptions { root: "src".into(), ..Default::default() })?;
//! let json = result.render(ReportFormat::Json)?;
//! result.verify_sources()?;
//! println!("{json}");
//! # Ok::<(), dotnet_crap::Error>(())
//! ```
use crate::error::{fail, OptionExt, ResultExt};
use branches::Variants;
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    fs,
    num::NonZeroUsize,
    path::{Path, PathBuf},
};
use tree_sitter::Parser as TsParser;

/// Typed analysis of C# callables and their CRAP scores.
mod analysis;
/// Regression baselines and move-aware matching.
pub mod baseline;
/// Files changed since a Git revision.
mod changed;
/// Callables marked `[ExcludeFromCodeCoverage]`.
mod coverage_exclusion;
/// Native coverage schema, reading and validation.
mod evidence;
// Same-length rewrites for valid C# the pinned grammar rejects.
mod grammar_gaps;
/// Deterministic ordered worker pool for per-file work.
mod par;
/// Partial scoring of files that do not parse.
mod partial;
/// Directives the grammar accepts in positions the 0.23.5 grammar rejected.
mod placement;
/// Conditional-compilation fallback for sources that do not parse as written.
mod preprocess;
/// Report model and text rendering.
mod report;
mod report_markup;
/// Input path resolution and source file discovery.
mod selection;
/// Source byte decoding.
mod source;
/// Test-only per-file work counters.
#[cfg(test)]
mod work;

/// Inputs and policy for a scan. Relative source paths are resolved against `root`.
#[derive(Debug, Clone)]
pub struct ScanOptions {
    /// Root directory containing selected sources.
    pub root: PathBuf,
    /// Scores strictly greater than this value fail; equality passes.
    pub threshold: f64,
    /// Optional native coverage JSON path, resolved against the working directory.
    pub coverage: Option<PathBuf>,
    /// Fail the policy when any callable lacks coverage evidence.
    pub require_coverage: bool,
    /// Fail the policy when no callables are found.
    pub fail_on_empty: bool,
    /// Files or directories to select; an empty list selects the root.
    pub paths: Vec<PathBuf>,
    /// Worker threads for per-file scanning and source verification; `None`
    /// uses the available parallelism. The report is identical for any value.
    pub jobs: Option<NonZeroUsize>,
    /// Conditional compilation symbols, as the CLI's `--define`. They are used
    /// only for a file that does not parse as written: its `#if` groups are
    /// then resolved with these symbols and the file is parsed again. Each
    /// must match `[A-Za-z_][A-Za-z0-9_]*`, be at most 128 characters and not
    /// be `true` or `false` in any letter case. Empty by default (no symbol
    /// defined).
    pub defines: Vec<String>,
    /// Skip selected files whose final failure is a syntax error instead of
    /// failing the whole scan. Skipped files contribute no callables and are
    /// listed in `Report::skipped`, in scan order. Other failures (I/O,
    /// decoding, resource limits) still fail the scan. Defaults to `false`,
    /// which fails on the first syntax error as before.
    pub skip_unparsed: bool,
    /// Score the intact callables of a selected file whose final failure is a
    /// syntax error, instead of failing the scan or skipping the whole file.
    /// A callable is scored only when its own syntax, and that of any
    /// enclosing callable, has no error. Such files are listed in
    /// `Report::partial` with the number of callables left unscored. Takes
    /// precedence over `skip_unparsed`. Defaults to `false`.
    pub partial_unparsed: bool,
    /// Leave out every callable that is marked `[ExcludeFromCodeCoverage]` or
    /// declared inside a marked member or type. Only the attribute's name in
    /// the same file is read. Left-out callables affect no policy and are
    /// counted in `Report::coverage_excluded`. Defaults to `false`.
    pub skip_coverage_excluded: bool,
    /// Honor `.gitignore` and `.ignore` files at the root and below while
    /// walking directories. Files and directories named explicitly in `paths`
    /// are selected even when a rule excludes them; other rules still apply
    /// inside such a directory. Defaults to `true`; `false` disables ignore files entirely.
    pub respect_ignore_files: bool,
    /// Gitignore-style patterns relative to the root. When non-empty, a
    /// selected file must match at least one. Applies to explicit files too.
    pub include: Vec<String>,
    /// Gitignore-style patterns relative to the root; a selected file matching
    /// any of them is dropped. Applies to explicit files too.
    pub exclude: Vec<String>,
    /// A baseline file, resolved against the working directory, to compare
    /// with. The score policy then fails only for callables that are new or
    /// worse than the baseline; `require_coverage` and `fail_on_empty` are
    /// unaffected. Its threshold must equal `threshold`. Defaults to `None`.
    pub baseline: Option<PathBuf>,
    /// Root-relative `(old, new)` file paths: baseline entries for `old` are
    /// matched as if they were in `new`. Requires `baseline`.
    pub baseline_moves: Vec<(String, String)>,
    /// A Git revision: keep only selected files that differ from the merge
    /// base of this revision and `HEAD` (committed, staged, unstaged or
    /// untracked). Requires `git` and a repository containing the root.
    /// Defaults to `None`, which keeps every selected file.
    pub changed_since: Option<String>,
}
impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            root: PathBuf::from("."),
            threshold: 10.0,
            coverage: None,
            require_coverage: false,
            fail_on_empty: false,
            paths: Vec::new(),
            jobs: None,
            defines: Vec::new(),
            skip_unparsed: false,
            partial_unparsed: false,
            skip_coverage_excluded: false,
            respect_ignore_files: true,
            include: Vec::new(),
            exclude: Vec::new(),
            baseline: None,
            baseline_moves: Vec::new(),
            changed_since: None,
        }
    }
}
/// A report and the source identities captured during its scan.
#[derive(Debug)]
pub struct ScanResult {
    report: Report,
    root: PathBuf,
    input_paths: Vec<PathBuf>,
    source_hashes: Vec<(PathBuf, String)>,
    require_coverage: bool,
    fail_on_empty: bool,
    jobs: usize,
    /// Baseline entries that match no failing callable now; empty without a baseline.
    resolved: Vec<baseline::Entry>,
    emptied: Vec<PathBuf>,
}
impl ScanResult {
    /// Return the typed report.
    pub fn report(&self) -> &Report {
        &self.report
    }
    /// Return the canonical scan root.
    pub fn root(&self) -> &Path {
        &self.root
    }
    /// Return absolute paths to the selected sources, then the coverage and
    /// baseline inputs, if supplied.
    pub fn input_paths(&self) -> &[PathBuf] {
        &self.input_paths
    }
    /// Return the directories in `ScanOptions::paths`, as written, that selected
    /// no source only because ignore files exclude every eligible one.
    pub fn directories_emptied_by_ignore_files(&self) -> &[PathBuf] {
        &self.emptied
    }
    /// Whether `require_coverage` or `fail_on_empty` fails for this scan,
    /// whatever any baseline accepts.
    pub fn completeness_failed(&self) -> bool {
        completeness_failed(&self.report, self.require_coverage, self.fail_on_empty)
    }
    /// Treat every score violation as accepted, as when a baseline is being
    /// written: `report().failed` then reflects only the completeness
    /// policies, and renderings show it.
    pub fn accept_scores(&mut self) {
        self.report.failed = self.completeness_failed();
    }
    /// Write the callables that fail the threshold as a baseline at `path`,
    /// atomically, and return how many entries it holds. An existing file is
    /// an error unless `overwrite` is set. The path cannot be a C# source,
    /// a symbolic link or an input of this scan.
    pub fn write_baseline(&self, path: &Path, overwrite: bool) -> Result<usize> {
        let baseline =
            baseline::Baseline::from_items(&self.report.functions, self.report.threshold);
        output::publish(
            self,
            &baseline.render()?,
            path,
            "baseline output",
            overwrite,
        )?;
        Ok(baseline.entries.len())
    }
    /// Verify that selected source bytes still match the scanned bytes.
    ///
    /// Uses the scan's worker count. The first failing source in scan order
    /// is reported, as by a sequential check.
    pub fn verify_sources(&self) -> Result<()> {
        let files = self.source_hashes.len();
        let workers = vec![(); par::workers_for(files, self.jobs)];
        par::ordered_map(
            files,
            workers,
            |_| 0,
            |(), i| {
                let (path, hash) = &self.source_hashes[i];
                #[cfg(test)]
                work::count(work::Unit::Read);
                #[cfg(test)]
                work::count(work::Unit::Hash);
                if hex::encode(Sha256::digest(fs::read(path).kind(ErrorKind::Io)?)) != *hash {
                    fail!(
                        SourceChanged,
                        "source changed during scan: {}",
                        path.display()
                    );
                }
                Ok(())
            },
        )
        .map(drop)
    }
    /// Render the report using the policies captured by the scan.
    pub fn render(&self, format: ReportFormat) -> Result<String> {
        self.render_filtered(format, false)
    }
    /// Render a report with an optional score filter. Scan policy is unchanged.
    pub fn render_filtered(&self, format: ReportFormat, failing_only: bool) -> Result<String> {
        let report = &self.report;
        let output = match format {
            ReportFormat::Sarif => sarif::render(
                report,
                &self.resolved,
                &self.root,
                self.require_coverage,
                self.fail_on_empty,
                failing_only,
            )?,
            ReportFormat::Json if failing_only => {
                let mut json = serde_json::to_string_pretty(&filtered_json::Filtered(report))
                    .kind(ErrorKind::Render)?;
                json.push('\n');
                json
            }
            ReportFormat::Json => format!(
                "{}\n",
                serde_json::to_string_pretty(report).kind(ErrorKind::Render)?
            ),
            ReportFormat::Xml => report_markup::xml(report, failing_only),
            ReportFormat::Html => report_markup::html(report, failing_only),
            ReportFormat::Text => self.render_text(&TextView {
                failing_only,
                ..TextView::default()
            }),
        };
        Ok(output)
    }
    /// Render the text report listing only the callables `view` selects.
    /// Policy lines and the baseline summary still describe the whole scan.
    pub fn render_text(&self, view: &TextView) -> String {
        report::render_text(&self.report, self.require_coverage, view)
    }
}
pub(crate) use evidence::{Coverage, CoverageFile};
pub use report::{
    terminal_safe, BaselineState, BaselineSummary, Item, PartialFile, Report, ReportFormat,
    SkippedFile, TextSort, TextView,
};
pub(crate) use source::decode_source;
/// Strict Cobertura line-evidence importer.
mod branches;
pub mod cobertura;
/// Explicit trusted-process collection, separate from pure scanning.
pub mod collector;
/// Safe publication of rendered scan reports.
pub mod config;
/// Typed library errors.
pub mod error;
mod filtered_json;
pub mod output;
mod sarif;
pub use error::{Error, ErrorKind, Result};

/// Validate inputs and scan selected C# sources.
pub fn scan(args: &ScanOptions) -> Result<ScanResult> {
    let budget = par::ByteBudget::new(par::MIN_BYTES_IN_FLIGHT);
    Ok(scan_impl(args, false, &budget)?.0)
}

/// Facts about one source, kept together to avoid positional hash/count pairing.
pub(crate) struct ScannedSource {
    pub(crate) path: PathBuf,
    pub(crate) hash: String,
    pub(crate) line_count: usize,
}

/// [`scan`] that also returns source facts from exactly the bytes hashed and
/// parsed, in scan order. `collect` uses them without re-reading source text.
pub(crate) fn scan_with_line_counts(
    args: &ScanOptions,
) -> Result<(ScanResult, Vec<ScannedSource>)> {
    let budget = par::ByteBudget::new(par::MIN_BYTES_IN_FLIGHT);
    scan_impl(args, true, &budget)
}

/// One scanned source: its identity, its line count when requested, and its callables.
struct FileScan {
    path: PathBuf,
    hash: String,
    line_count: Option<usize>,
    items: Vec<Item>,
    /// Set when the file did not parse and skipping is enabled.
    skipped: Option<SkippedFile>,
    /// Set when the file did not parse and only its intact callables were scored.
    partial: Option<PartialFile>,
    /// Callables left out because of `[ExcludeFromCodeCoverage]`.
    coverage_excluded: usize,
    /// Baseline entries that may be for a callable in an `#if` branch this scan
    /// did not score, so it cannot call them resolved.
    unscored_entries: Vec<usize>,
}

/// Shared [`scan`] body; with `want_sources`, also returns facts for each
/// source. `budget` bounds the source bytes parsed at once.
fn scan_impl(
    args: &ScanOptions,
    want_sources: bool,
    budget: &par::ByteBudget,
) -> Result<(ScanResult, Vec<ScannedSource>)> {
    if !args.threshold.is_finite() || args.threshold < 0.0 {
        fail!(InvalidInput, "threshold must be finite and nonnegative");
    }
    let root = args
        .root
        .canonicalize()
        .context(ErrorKind::InvalidInput, "invalid root")?;
    if !root.is_dir() {
        fail!(InvalidInput, "root must be a directory");
    }
    let (baseline_path, baseline) = args
        .baseline
        .as_deref()
        .map(|path| load_baseline(path, args.threshold))
        .transpose()?
        .unzip();
    if baseline.is_none() && !args.baseline_moves.is_empty() {
        fail!(InvalidInput, "baseline moves require a baseline");
    }
    let coverage_path = args
        .coverage
        .as_deref()
        .map(|path| absolute_input(path).context(ErrorKind::Io, "reading coverage"))
        .transpose()?;
    let coverage = coverage_path.as_deref().map(evidence::read).transpose()?;
    if let Some(c) = &coverage {
        evidence::validate(c)?;
    }
    let selected = selection::select(
        &root,
        &args.paths,
        &selection::Filters {
            respect_ignore_files: args.respect_ignore_files,
            include: &args.include,
            exclude: &args.exclude,
        },
    )?;
    let mut files: Vec<PathBuf> = selected.files.into_iter().collect();
    let mut emptied = selected.emptied;
    if let Some(revision) = &args.changed_since {
        let changed = changed::files(&root, revision)?;
        files.retain(|f| changed.contains(f));
        for ignored in emptied.values_mut() {
            ignored.retain(|f| changed.contains(f));
        }
    }
    emptied.retain(|_, ignored| !ignored.is_empty());
    // Checked after the root, coverage and paths, so those errors keep their
    // precedence over a symbol that only matters to the fallback.
    if let Some(symbol) = args.defines.iter().find(|s| !preprocess::is_symbol(s)) {
        fail!(
            InvalidInput,
            "invalid conditional compilation symbol {symbol:?}: use an ASCII letter or `_` followed by ASCII letters, digits or `_`, at most 128 characters, other than `true` and `false` in any letter case"
        );
    }
    let defines: BTreeSet<String> = args.defines.iter().cloned().collect();
    let jobs = par::resolve(args.jobs);
    let parsers = (0..par::workers_for(files.len(), jobs))
        .map(|_| {
            let mut parser = TsParser::new();
            parser
                .set_language(&tree_sitter_c_sharp::LANGUAGE.into())
                .kind(ErrorKind::Source)?;
            Ok(parser)
        })
        .collect::<Result<Vec<_>>>()?;
    let kinds = analysis::KindTable::new(&tree_sitter_c_sharp::LANGUAGE.into());
    let moves = baseline::Moves::new(&args.baseline_moves);
    let by_file = baseline
        .as_ref()
        .map(|b| baseline::ByFile::new(&b.entries, &moves));
    let context = FileContext {
        baseline: by_file.as_ref(),
        root: &root,
        coverage: coverage.as_ref(),
        kinds: &kinds,
        defines: &defines,
        want_lines: want_sources,
        skip_unparsed: args.skip_unparsed,
        partial_unparsed: args.partial_unparsed,
        skip_coverage_excluded: args.skip_coverage_excluded,
        budget,
    };
    let scanned = par::ordered_map(
        files.len(),
        parsers,
        // Large files first, so one big file does not become the tail.
        |i| fs::metadata(&files[i]).map_or(0, |m| m.len()),
        |parser, i| context.scan_file(parser, &files[i]),
    )?;
    let mut items = Vec::new();
    let mut skipped = Vec::new();
    let mut partial = Vec::new();
    let mut coverage_excluded = 0;
    let mut unscored_entries = BTreeSet::new();
    let mut source_hashes = Vec::with_capacity(scanned.len());
    let mut sources = Vec::new();
    for mut file in scanned {
        items.append(&mut file.items);
        skipped.extend(file.skipped.take());
        partial.extend(file.partial.take());
        coverage_excluded += file.coverage_excluded;
        unscored_entries.extend(file.unscored_entries);
        if want_sources {
            sources.push(ScannedSource {
                path: file.path.clone(),
                hash: file.hash.clone(),
                line_count: file.line_count.expect("line count requested"),
            });
        }
        source_hashes.push((file.path, file.hash));
    }
    let coverage_complete = items
        .iter()
        .all(|i| i.coverage.is_some() && i.unevidenced_lines.is_empty());
    let mut summary = None;
    let mut resolved = Vec::new();
    if let Some(baseline) = &baseline {
        let mut comparison =
            baseline::compare_indexed(&baseline.entries, &items, args.threshold, &moves);
        // An unmatched entry is resolved only when its file was scanned or
        // no longer exists; entries for files outside this scan's selection
        // (other paths, excluded or unchanged files) are out of scope, and so
        // are entries for `#if` branches the fallback left out.
        let scanned: BTreeSet<_> = files
            .iter()
            .filter_map(|f| f.strip_prefix(&root).ok()?.to_str())
            .map(native_path_key)
            .collect();
        // Many unmatched callables can share one out-of-scope file.
        let mut exists = BTreeMap::new();
        comparison.resolved.retain(|&e| {
            if unscored_entries.contains(&e) {
                return false;
            }
            let file = baseline.entries[e].file.as_str();
            scanned.contains(file)
                || !*exists
                    .entry(file)
                    .or_insert_with(|| root.join(file).exists())
        });
        for (item, class) in items.iter_mut().zip(&comparison.items) {
            if let Some(class) = class {
                item.baseline = Some(class.state);
                item.baseline_crap = class.was;
            }
        }
        summary = Some(comparison.summary());
        resolved = comparison
            .resolved
            .iter()
            .map(|&e| baseline.entries[e].clone())
            .collect();
    }
    let mut report = Report {
        version: 1,
        threshold: args.threshold,
        files_scanned: files.len(),
        skipped,
        partial,
        coverage_excluded,
        coverage_complete,
        functions: items,
        failed: false,
        baseline: summary,
    };
    // With a baseline only new or worse callables fail the score policy.
    let scores_failed = match &report.baseline {
        Some(summary) => summary.new + summary.worse > 0,
        None => report.functions.iter().any(|i| i.crap > args.threshold),
    };
    report.failed =
        scores_failed || completeness_failed(&report, args.require_coverage, args.fail_on_empty);
    let mut input_paths = files;
    input_paths.extend(coverage_path);
    input_paths.extend(baseline_path);
    let result = ScanResult {
        report,
        root,
        input_paths,
        source_hashes,
        require_coverage: args.require_coverage,
        fail_on_empty: args.fail_on_empty,
        jobs,
        resolved,
        emptied: emptied.into_keys().collect(),
    };
    result.verify_sources()?;
    Ok((result, sources))
}

/// Whether a completeness policy fails: required coverage is missing, or an
/// empty selection is not allowed. A baseline never suppresses these.
fn completeness_failed(report: &Report, require_coverage: bool, fail_on_empty: bool) -> bool {
    require_coverage && !report.coverage_complete || fail_on_empty && report.functions.is_empty()
}

/// Anchor a relative input before reading it without resolving symlinks.
/// Leave empty paths to the readers so they report their normal file errors.
fn absolute_input(path: &Path) -> std::io::Result<PathBuf> {
    if path.is_absolute() || path.as_os_str().is_empty() {
        return Ok(path.to_path_buf());
    }
    #[cfg(unix)]
    {
        // Preserve the spelling, including a final `/.` that requires a directory.
        Ok(std::env::current_dir()?.join(path))
    }
    #[cfg(not(unix))]
    {
        std::path::absolute(path)
    }
}

/// Read a baseline, check its threshold, and retain the path used to read it.
fn load_baseline(path: &Path, threshold: f64) -> Result<(PathBuf, baseline::Baseline)> {
    if output::is_csharp_path(path) {
        fail!(InvalidInput, "baseline cannot be a C# source file");
    }
    let path = absolute_input(path).context(ErrorKind::InvalidInput, "invalid baseline path")?;
    let baseline = baseline::read(&path)?;
    baseline::check_threshold(&baseline, threshold)?;
    Ok((path, baseline))
}

/// Use slash separators in keys made from native paths, preserving literal Unix backslashes.
fn native_path_key(path: &str) -> Cow<'_, str> {
    #[cfg(windows)]
    return Cow::Owned(path.replace('\\', "/"));
    #[cfg(not(windows))]
    Cow::Borrowed(path)
}

/// Inputs shared by every per-file scan, read-only across workers.
struct FileContext<'a> {
    baseline: Option<&'a baseline::ByFile<'a>>,
    root: &'a Path,
    coverage: Option<&'a Coverage>,
    kinds: &'a analysis::KindTable,
    defines: &'a BTreeSet<String>,
    want_lines: bool,
    skip_unparsed: bool,
    partial_unparsed: bool,
    skip_coverage_excluded: bool,
    budget: &'a par::ByteBudget,
}

/// How a file that did not parse as written was parsed after all.
enum Reparsed {
    /// Its own text with grammar gaps rewritten, every branch included.
    Written(Variants),
    /// The text with conditional compilation resolved, and its tree.
    Resolved(String, tree_sitter::Tree),
}

impl FileContext<'_> {
    /// Read, hash, decode, parse and score one source. The check order defines
    /// which error a file reports and matches the sequential scan exactly.
    fn scan_file(&self, parser: &mut TsParser, path: &Path) -> Result<FileScan> {
        // Admit the file before reading it, so its raw bytes, decoded text and
        // tree all count against the budget. Admission cannot fail; a file that
        // cannot be stat'ed is admitted as empty and its read reports the error.
        // Declared first, so it is dropped last, after the tree and the text.
        let size_hint =
            fs::metadata(path).map_or(0, |m| usize::try_from(m.len()).unwrap_or(usize::MAX));
        let _permit = self.budget.acquire(size_hint);
        let bytes =
            fs::read(path).with_context(ErrorKind::Io, || format!("reading {}", path.display()))?;
        #[cfg(test)]
        work::count(work::Unit::Read);
        let hash = hex::encode(Sha256::digest(&bytes));
        #[cfg(test)]
        work::count(work::Unit::Hash);
        let source = decode_source(bytes)
            .with_context(ErrorKind::Source, || format!("decoding {}", path.display()))?;
        let relative = path
            .strip_prefix(self.root)
            .kind(ErrorKind::InvalidInput)?
            .to_str()
            .context(ErrorKind::Source, "non-UTF-8 source path")?;
        let relative = native_path_key(relative).into_owned();
        if self.coverage.is_some() && relative.contains(['\\', ':']) {
            fail!(
                Source,
                "source path contains characters unsupported by native coverage: {relative}"
            );
        }
        let hidden = grammar_gaps::hide_lone_at_signs(&source);
        let text = hidden.as_deref().unwrap_or(&source);
        let tree = parser
            .parse(text, None)
            .context(ErrorKind::Source, "parser failed")?;
        #[cfg(test)]
        work::count(work::Unit::Parse);
        // Files that parse as written are scored from their own text, every
        // branch of their `#if` groups included. Only a file whose parse
        // failed, or that holds a group in a position the 0.23.5 grammar
        // rejected (an `#if` that splits a declaration), pays for
        // conditional-compilation resolution and another parse; the
        // resolved text keeps every byte offset and line. While resolving, the
        // decoded and resolved texts are both held, so a fallback file briefly
        // uses twice its text against one admission.
        let mut partial = None;
        // Set when the tree is of conditional-compilation-resolved text, whose
        // directives are gone and whose kept branches may not be the ones the
        // build compiled.
        let mut resolved_text = false;
        let mut unscored_entries = Vec::new();
        let written = self.read_branches(parser, text, tree);
        let (source, written) = if !written.has_error() && written.join().misplaced().is_empty() {
            (source, written)
        } else {
            let rewritten = if written.root().has_error() {
                grammar_gaps::rewrite(written.root(), text)
            } else {
                None
            };
            // Release the original trees before parsing again unless partial
            // scoring may need them if every retry fails.
            let original = (self.partial_unparsed && written.has_error()).then_some(written);
            match self.reparse(parser, &source, text, rewritten) {
                // A grammar gap in the text as written: the rewritten trees are
                // scored against the text as written.
                Some(Reparsed::Written(rewritten)) => {
                    drop(original);
                    (source, rewritten)
                }
                Some(Reparsed::Resolved(resolved, tree)) => {
                    drop(original);
                    if let Some(baseline) = self.baseline {
                        unscored_entries = baseline.still_named(&relative, &source);
                    }
                    drop(source);
                    resolved_text = true;
                    (resolved, Variants::single(tree))
                }
                // With partial scoring, the original tree is scored and only
                // its intact callables are kept below.
                None if original.is_some() => {
                    partial = Some(format!("invalid C# syntax in {relative}"));
                    (source, original.expect("kept for partial scoring"))
                }
                // A file whose final failure is a syntax error is skipped when
                // enabled. It binds coverage like a selected file with no
                // callables, and contributes no items.
                None if self.skip_unparsed => {
                    let cov = self.coverage.and_then(|c| c.files.get(&relative));
                    let line_count =
                        (cov.is_some() || self.want_lines).then(|| source.lines().count());
                    if let Some(c) = cov {
                        evidence::check_binding(c, &hash, line_count.expect("counted"), &relative)?;
                    }
                    return Ok(FileScan {
                        path: path.to_path_buf(),
                        hash,
                        line_count,
                        items: Vec::new(),
                        skipped: Some(SkippedFile {
                            path: relative.clone(),
                            message: format!("invalid C# syntax in {relative}"),
                        }),
                        partial: None,
                        coverage_excluded: 0,
                        unscored_entries: Vec::new(),
                    });
                }
                None => fail!(Syntax, "invalid C# syntax in {relative}"),
            }
        };
        let joined = written.join();
        let tree = joined.view();
        let cov = self.coverage.and_then(|c| c.files.get(&relative));
        let line_count = (cov.is_some() || self.want_lines).then(|| source.lines().count());
        if let Some(c) = cov {
            evidence::check_binding(c, &hash, line_count.expect("counted"), &relative)?;
        }
        let points = cov.map(|c| {
            analysis::CoverageIndex::new(
                c.lines
                    .iter()
                    .map(|(line, &hits)| (line.parse::<usize>().expect("validated line"), hits)),
            )
        });
        let mut items = Vec::new();
        analysis::collect(
            self.kinds,
            tree,
            &source,
            &relative,
            points.as_ref(),
            &mut items,
            1_000_000,
            1_000_000,
        )?;
        if let Some(baseline) = self.baseline {
            unscored_entries = baseline.without_scored(unscored_entries, &items);
        }
        // Executable lines are derived only from text as written.
        if let (Some(points), false) = (&points, resolved_text) {
            analysis::complete_coverage(self.kinds, tree, &source, points, &mut items);
        }
        let partial = partial.map(|message| {
            let (kept, unscored) = partial::keep_intact(&joined, items.split_off(0));
            items = kept;
            PartialFile {
                path: relative.clone(),
                message,
                unscored,
            }
        });
        let coverage_excluded = if self.skip_coverage_excluded {
            coverage_exclusion::drop_marked(tree, &source, &mut items)
        } else {
            0
        };
        Ok(FileScan {
            path: path.to_path_buf(),
            hash,
            line_count,
            items,
            skipped: None,
            partial,
            coverage_excluded,
            unscored_entries,
        })
    }

    /// Parse every branch of `source` that its own tree leaves out. A further
    /// text that has errors is rewritten when that helps; its own tree is not.
    fn read_branches(
        &self,
        parser: &mut TsParser,
        source: &str,
        tree: tree_sitter::Tree,
    ) -> Variants {
        // Only partial scoring reads trees with errors.
        Variants::read(source, tree, self.partial_unparsed, |text| {
            let tree = parser.parse(text, None)?;
            #[cfg(test)]
            work::count(work::Unit::Parse);
            if !tree.root_node().has_error() {
                return Some(tree);
            }
            let rewritten = grammar_gaps::rewrite(tree.root_node(), text);
            Some(
                rewritten
                    .and_then(|s| Self::parse_rewritten(parser, s))
                    .unwrap_or(tree),
            )
        })
    }

    /// Parse a source that did not parse as written again: first with the
    /// grammar gaps of its own text rewritten, then with conditional
    /// compilation resolved, then resolved and rewritten. `None` means the
    /// original syntax error stands.
    /// `text` is the source as it was parsed.
    fn reparse(
        &self,
        parser: &mut TsParser,
        source: &str,
        text: &str,
        rewritten: Option<String>,
    ) -> Option<Reparsed> {
        if let Some(rewritten) = rewritten {
            // The rewritten trees must also pass the placement check that the
            // text as written is held to.
            if let Some(tree) = Self::parse_rewritten(parser, rewritten) {
                let all = self.read_branches(parser, text, tree);
                if !all.has_error() && all.join().misplaced().is_empty() {
                    return Some(Reparsed::Written(all));
                }
            }
        }
        let resolved = preprocess::resolve(source, self.defines)?;
        // A parser that returns no tree leaves the original error standing.
        let tree = parser.parse(&resolved, None)?;
        #[cfg(test)]
        work::count(work::Unit::Parse);
        let tree = if tree.root_node().has_error() {
            let rewritten = grammar_gaps::rewrite(tree.root_node(), &resolved)?;
            drop(tree);
            Self::parse_rewritten(parser, rewritten)?
        } else {
            tree
        };
        Some(Reparsed::Resolved(resolved, tree))
    }

    /// Keep only an error-free tree with the original byte offsets.
    fn parse_rewritten(parser: &mut TsParser, rewritten: String) -> Option<tree_sitter::Tree> {
        let tree = parser.parse(&rewritten, None)?;
        #[cfg(test)]
        work::count(work::Unit::Parse);
        (!tree.root_node().has_error()).then_some(tree)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = "class C { int F(int x) { return x > 0 ? 1 : 2; } }";

    fn options(root: &Path, jobs: usize) -> ScanOptions {
        ScanOptions {
            root: root.to_path_buf(),
            threshold: 1e12,
            jobs: NonZeroUsize::new(jobs),
            ..Default::default()
        }
    }

    /// A class with `methods` small branching methods, about 45 bytes each.
    fn class_with(name: &str, methods: usize) -> String {
        let mut text = format!("class {name} {{\n");
        for i in 0..methods {
            text.push_str(&format!("int M{i}(int x) {{ return x > {i} ? 1 : 2; }}\n"));
        }
        text.push_str("}\n");
        text
    }

    /// Many valid files of mixed sizes in nested directories.
    fn valid_tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..40 {
            let sub = dir.path().join(format!("p{:02}", i % 7));
            fs::create_dir_all(&sub).unwrap();
            // Every seventh file is much larger, so claim order differs from index order.
            let methods = if i % 7 == 3 { 300 } else { 1 + i % 5 };
            fs::write(
                sub.join(format!("f{i:02}.cs")),
                class_with(&format!("C{i}"), methods),
            )
            .unwrap();
        }
        dir
    }

    fn json(result: &ScanResult) -> String {
        result.render(ReportFormat::Json).unwrap()
    }

    #[test]
    fn filtered_json_matches_sorted_report_bytes() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("C.cs"), class_with("C", 3)).unwrap();
        let mut result = scan(&options(dir.path(), 1)).unwrap();
        let check = |result: &ScanResult| {
            let report = result.report();
            let mut expected = serde_json::to_value(report).unwrap();
            expected["functions"]
                .as_array_mut()
                .unwrap()
                .retain(|item| item["crap"].as_f64().unwrap() > report.threshold);
            assert_eq!(
                result.render_filtered(ReportFormat::Json, true).unwrap(),
                format!("{}\n", serde_json::to_string_pretty(&expected).unwrap())
            );
        };
        check(&result);
        result.report.threshold = 0.0;
        check(&result);

        let report = &mut result.report;
        report.threshold = report.functions[1].crap;
        report.functions[0].crap += 1.25;
        report.functions[2].crap += 2.0;
        report.functions[0].coverage = Some(0.5);
        report.functions[0].unevidenced_lines = vec![3, 5];
        report.functions[0].baseline = Some(BaselineState::Worse);
        report.baseline = Some(BaselineSummary {
            worse: 1,
            new: 1,
            ..Default::default()
        });
        report.coverage_excluded = 2;
        report.failed = true;
        report.skipped.push(SkippedFile {
            path: "S.cs".into(),
            message: "bad \"token\"".into(),
        });
        report.partial.push(PartialFile {
            path: "P.cs".into(),
            message: "bad\nline".into(),
            unscored: 1,
        });
        check(&result);
    }

    #[test]
    fn report_hashes_and_sources_are_identical_for_one_to_eight_workers() {
        let dir = valid_tree();
        let (base, base_sources) = scan_with_line_counts(&options(dir.path(), 1)).unwrap();
        assert_eq!(base.report().files_scanned, 40);
        for jobs in 1..=8 {
            let (other, sources) = scan_with_line_counts(&options(dir.path(), jobs)).unwrap();
            assert_eq!(other.jobs, jobs);
            assert_eq!(json(&other), json(&base), "jobs {jobs}");
            assert_eq!(
                other.render(ReportFormat::Sarif).unwrap(),
                base.render(ReportFormat::Sarif).unwrap()
            );
            assert_eq!(other.source_hashes, base.source_hashes, "jobs {jobs}");
            assert_eq!(other.input_paths(), base.input_paths());
            let facts = |s: &[ScannedSource]| {
                s.iter()
                    .map(|s| (s.path.clone(), s.hash.clone(), s.line_count))
                    .collect::<Vec<_>>()
            };
            assert_eq!(facts(&sources), facts(&base_sources), "jobs {jobs}");
            other.verify_sources().unwrap();
        }
        let default = scan(&ScanOptions {
            jobs: None,
            ..options(dir.path(), 1)
        })
        .unwrap();
        assert_eq!(default.jobs, par::resolve(None));
        assert_eq!(json(&default), json(&base));
    }

    /// Valid files, then a slow-to-parse syntax failure first in sorted order,
    /// then files that fail differently and immediately.
    fn failing_tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..30 {
            fs::write(dir.path().join(format!("a{i:02}.cs")), OK).unwrap();
        }
        let mut big = class_with("Big", 4000);
        big.truncate(big.len() - 2);
        big.push_str("int Broken( {\n");
        fs::write(dir.path().join("b_slow_syntax.cs"), big).unwrap();
        fs::write(dir.path().join("c_bad_utf8.cs"), [0xffu8, 0xfe, 0x41]).unwrap();
        fs::write(dir.path().join("d_syntax.cs"), "class {").unwrap();
        dir
    }

    fn assert_same_error(sequential: &Error, other: &Error, jobs: usize) {
        assert_eq!(other.kind(), sequential.kind(), "jobs {jobs}");
        assert_eq!(
            format!("{other:#}"),
            format!("{sequential:#}"),
            "jobs {jobs}"
        );
    }

    #[test]
    fn the_first_failing_file_in_scan_order_wins_for_any_worker_count() {
        let dir = failing_tree();
        let sequential = scan(&options(dir.path(), 1)).unwrap_err();
        assert_eq!(sequential.kind(), ErrorKind::Syntax);
        assert!(sequential.to_string().ends_with("b_slow_syntax.cs"));
        // Mutation runs repeat the whole suite for every mutant, so one round is enough there.
        let rounds = if std::env::var_os("DOTNET_CRAP_MUTATION").is_some() {
            1
        } else {
            10
        };
        for _ in 0..rounds {
            for jobs in 2..=8 {
                let error = scan(&options(dir.path(), jobs)).unwrap_err();
                assert_same_error(&sequential, &error, jobs);
            }
        }
    }

    #[test]
    fn stale_coverage_precedes_later_decode_and_syntax_failures() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("src");
        fs::create_dir(&root).unwrap();
        for i in 0..12 {
            fs::write(root.join(format!("a{i:02}.cs")), OK).unwrap();
        }
        // The heaviest files fail last in order, so they are claimed and fail first.
        fs::write(root.join("b_stale.cs"), OK).unwrap();
        let mut bad = vec![0xffu8, 0xfe, 0x41];
        bad.resize(200_001, 0x41); // odd length: invalid UTF-16
        fs::write(root.join("c_bad_utf16.cs"), bad).unwrap();
        fs::write(root.join("d_syntax.cs"), class_with("D", 3000) + "class {").unwrap();
        let coverage = dir.path().join("coverage.json");
        fs::write(
            &coverage,
            format!(
                r#"{{"version":1,"files":{{"b_stale.cs":{{"sha256":"{}","lines":{{"1":1}}}}}}}}"#,
                "0".repeat(64)
            ),
        )
        .unwrap();
        let with_coverage = |jobs| ScanOptions {
            coverage: Some(coverage.clone()),
            ..options(&root, jobs)
        };
        let sequential = scan(&with_coverage(1)).unwrap_err();
        assert_eq!(sequential.kind(), ErrorKind::Coverage);
        assert_eq!(sequential.to_string(), "stale coverage for b_stale.cs");
        for jobs in [2, 3, 4, 8] {
            let error = scan(&with_coverage(jobs)).unwrap_err();
            assert_same_error(&sequential, &error, jobs);
        }
    }

    #[test]
    fn the_check_order_within_a_file_is_kept() {
        // A decode failure wins over the next file's syntax failure.
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.cs"), [0xffu8, 0xfe, 0x41]).unwrap();
        fs::write(dir.path().join("b.cs"), "class {").unwrap();
        for jobs in [1, 2, 4] {
            let error = scan(&options(dir.path(), jobs)).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Source, "jobs {jobs}");
            assert_eq!(
                format!("{error:#}"),
                format!(
                    "decoding {}: invalid UTF-16 source",
                    dir.path().canonicalize().unwrap().join("a.cs").display()
                )
            );
        }
    }

    #[test]
    fn skipped_files_keep_scan_order_for_any_worker_count() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..8 {
            fs::write(dir.path().join(format!("a{i:02}.cs")), OK).unwrap();
            fs::write(dir.path().join(format!("b{i:02}.cs")), "class {").unwrap();
        }
        let expected: Vec<String> = (0..8).map(|i| format!("b{i:02}.cs")).collect();
        let sequential = scan(&ScanOptions {
            skip_unparsed: true,
            ..options(dir.path(), 1)
        })
        .unwrap();
        for jobs in 1..=4 {
            let result = scan(&ScanOptions {
                skip_unparsed: true,
                ..options(dir.path(), jobs)
            })
            .unwrap();
            let report = result.report();
            assert_eq!(report.files_scanned, 16);
            assert_eq!(report.functions.len(), 8);
            let paths: Vec<&str> = report.skipped.iter().map(|s| s.path.as_str()).collect();
            assert_eq!(paths, expected, "jobs {jobs}");
            assert!(report
                .skipped
                .iter()
                .all(|s| s.message == format!("invalid C# syntax in {}", s.path)));
            assert_eq!(json(&result), json(&sequential), "jobs {jobs}");
        }
    }

    #[test]
    fn verification_reports_the_first_changed_file_in_order() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..20 {
            fs::write(dir.path().join(format!("f{i:02}.cs")), OK).unwrap();
        }
        let results: Vec<ScanResult> = [1, 2, 8]
            .into_iter()
            .map(|jobs| scan(&options(dir.path(), jobs)).unwrap())
            .collect();
        fs::write(dir.path().join("f05.cs"), format!("{OK} ")).unwrap();
        fs::write(dir.path().join("f12.cs"), format!("{OK} ")).unwrap();
        fs::remove_file(dir.path().join("f03.cs")).unwrap();
        for result in &results {
            let error = result.verify_sources().unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Io, "jobs {}", result.jobs);
        }
        fs::write(dir.path().join("f03.cs"), OK).unwrap();
        for result in &results {
            let error = result.verify_sources().unwrap_err();
            assert_eq!(error.kind(), ErrorKind::SourceChanged);
            assert!(
                error.to_string().ends_with("f05.cs"),
                "jobs {}",
                result.jobs
            );
        }
    }

    #[test]
    fn bytes_in_flight_stay_within_the_bound_with_several_large_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut largest = 0;
        for i in 0..6 {
            let text = class_with(&format!("L{i}"), 200 + 40 * i);
            largest = largest.max(text.len());
            fs::write(dir.path().join(format!("large{i}.cs")), text).unwrap();
        }
        for i in 0..20 {
            fs::write(dir.path().join(format!("small{i:02}.cs")), OK).unwrap();
        }
        // Every large file exceeds this floor, so each one must parse alone.
        let floor = 4096;
        assert!(largest > floor && 200 * 45 > floor);
        let sequential = scan(&options(dir.path(), 1)).unwrap();
        for jobs in [2, 4, 8] {
            let budget = par::ByteBudget::new(floor);
            let (result, _) = scan_impl(&options(dir.path(), jobs), false, &budget).unwrap();
            assert_eq!(budget.peak(), largest, "jobs {jobs}");
            assert_eq!(json(&result), json(&sequential));
        }
        // The production floor admits this whole tree, so the bound never exceeds it.
        let budget = par::ByteBudget::new(par::MIN_BYTES_IN_FLIGHT);
        scan_impl(&options(dir.path(), 8), false, &budget).unwrap();
        assert!((largest..=par::MIN_BYTES_IN_FLIGHT).contains(&budget.peak()));
    }

    #[test]
    fn each_worker_gets_its_own_parser_and_reports_its_work() {
        let dir = valid_tree();
        work::take();
        scan(&options(dir.path(), 4)).unwrap();
        // One read, hash, decode and parse per file, plus the verification's read and hash.
        assert_eq!(work::take(), [80, 80, 40, 40]);
    }

    #[test]
    fn failed_rewrite_scores_the_original_without_parsing_it_again() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("a.cs"),
            "class C {\nvoid Keep() {}\nint F(object o) => o is string and ? and.Length : 0;\nint Bad() => ;\n}\n",
        )
        .unwrap();
        work::take();
        let result = scan(&ScanOptions {
            partial_unparsed: true,
            ..options(dir.path(), 1)
        })
        .unwrap();
        assert_eq!(work::take()[3], 2);
        // Rewriting repairs F, but Bad still fails, so only Keep was intact
        // in the original tree used for partial scoring.
        assert_eq!(result.report().functions.len(), 1);
        assert_eq!(result.report().functions[0].name, "Keep");
    }

    #[test]
    fn only_files_that_fail_to_parse_are_resolved_and_parsed_again() {
        let dir = tempfile::tempdir().unwrap();
        // Parses as written, `#if` included: one parse, whatever is defined.
        fs::write(
            dir.path().join("a.cs"),
            "class A {\n#if X\n int F() { return 1; }\n#endif\n}\n",
        )
        .unwrap();
        // Splits a declaration: one parse per branch, and one once resolved.
        fs::write(
            dir.path().join("b.cs"),
            "class B {\n int G()\n#if X\n { return 1; }\n#else\n ;\n#endif\n}\n",
        )
        .unwrap();
        let mut hashes = Vec::new();
        for defines in [vec![], vec!["X".to_owned()], vec!["Y".to_owned()]] {
            work::take();
            let result = scan(&ScanOptions {
                defines,
                ..options(dir.path(), 1)
            })
            .unwrap();
            assert_eq!(work::take(), [4, 4, 2, 4]);
            assert_eq!(result.report().functions[0].name, "F");
            hashes.push(result.source_hashes);
        }
        // Source hashes are over the original bytes, whatever is defined.
        let expected: Vec<(PathBuf, String)> = ["a.cs", "b.cs"]
            .iter()
            .map(|name| {
                let path = dir.path().canonicalize().unwrap().join(name);
                let hash = hex::encode(Sha256::digest(fs::read(&path).unwrap()));
                (path, hash)
            })
            .collect();
        assert!(hashes.iter().all(|h| *h == expected), "{hashes:?}");
        // Fails with nothing to resolve: no second parse, the original error.
        fs::write(dir.path().join("c.cs"), "class {\n").unwrap();
        work::take();
        let error = scan(&options(dir.path(), 1)).unwrap_err();
        assert_eq!(error.to_string(), "invalid C# syntax in c.cs");
        assert_eq!(work::take(), [3, 3, 3, 5]);
    }
}
