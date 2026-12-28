//! Typed report model and text rendering.

use crate::error::{ErrorKind, ResultExt};
use serde::{
    ser::{Error as _, SerializeMap, SerializeSeq},
    Serialize, Serializer,
};

/// Supported report output formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportFormat {
    /// Human-readable terminal output.
    Text,
    /// Structured JSON report.
    Json,
    /// Structured XML report.
    Xml,
    /// Standalone HTML report.
    Html,
    /// SARIF 2.1.0 report.
    Sarif,
}
/// How a failing callable compares with the baseline it was matched against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BaselineState {
    /// No baseline entry matches: a violation that is not accepted.
    New,
    /// Matched an entry whose CRAP score was lower (compared at two decimals).
    Worse,
    /// Matched an entry with the same CRAP score (compared at two decimals).
    Unchanged,
    /// Matched an entry whose CRAP score was higher but still fails.
    Improved,
}
/// Counts of each baseline outcome in one scan.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct BaselineSummary {
    /// Failing callables with no matching baseline entry.
    pub new: usize,
    /// Failing callables whose score rose above the baseline's.
    pub worse: usize,
    /// Failing callables whose score equals the baseline's.
    pub unchanged: usize,
    /// Failing callables whose score fell but still fails.
    pub improved: usize,
    /// Baseline entries that match no failing callable now.
    pub resolved: usize,
}
/// A scored callable and its source location.
#[derive(Debug, Serialize)]
pub struct Item {
    /// Root-relative source path.
    pub file: String,
    /// Display name derived from the callable syntax.
    pub name: String,
    /// Syntax node kind.
    pub kind: String,
    /// One-based starting line.
    pub line: usize,
    /// One-based starting byte column.
    pub column: usize,
    /// One-based ending line.
    pub end_line: usize,
    /// Cyclomatic complexity score.
    pub complexity: u32,
    /// Fraction of supplied coverage points hit, or absent without evidence.
    pub coverage: Option<f64>,
    /// Calculated CRAP score.
    pub crap: f64,
    /// Enclosing namespaces, types and callables, joined with `.`.
    pub scope: String,
    /// Name plus parameter types, such as `Parse(string,int)`.
    pub signature: String,
    /// Baseline outcome of a failing callable; absent without a baseline and
    /// for callables that pass.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline: Option<BaselineState>,
    /// Executable lines with no coverage point, counted as uncovered. Only
    /// for a callable that has some coverage points; `--require-coverage`
    /// fails while any callable lists one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unevidenced_lines: Vec<usize>,
    /// Hash of the callable's tokens, written only into baselines.
    #[serde(skip)]
    pub(crate) fingerprint: String,
    /// Index among same-file callables with the same kind, scope and signature.
    #[serde(skip)]
    pub(crate) occurrence: usize,
    /// CRAP score of the matched baseline entry.
    #[serde(skip)]
    pub(crate) baseline_crap: Option<f64>,
}
/// A selected source skipped because it does not parse.
#[derive(Debug, Serialize)]
pub struct SkippedFile {
    /// Root-relative source path.
    pub path: String,
    /// Syntax error message that would have failed the scan.
    pub message: String,
}
/// A selected source that did not parse, of which only the intact callables
/// were scored.
#[derive(Debug, Serialize)]
pub struct PartialFile {
    /// Root-relative source path.
    pub path: String,
    /// Syntax error message that would have failed the scan.
    pub message: String,
    /// Callables found in the file but not scored because their syntax, or
    /// that of an enclosing callable, has an error.
    pub unscored: usize,
}
/// Ordered scan results and the resulting policy decision.
#[derive(Debug, Serialize)]
pub struct Report {
    /// JSON report format version; always 1 in this release line.
    pub version: u32,
    /// Score threshold used for the policy; equality passes.
    pub threshold: f64,
    /// Number of selected source files.
    pub files_scanned: usize,
    /// Selected sources skipped because they did not parse, in scan order.
    #[serde(rename = "skipped_files", skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SkippedFile>,
    /// Selected sources that did not parse and were scored only partially,
    /// in scan order.
    #[serde(rename = "partial_files", skip_serializing_if = "Vec::is_empty")]
    pub partial: Vec<PartialFile>,
    /// Callables left out because they, or an enclosing declaration, are
    /// marked `[ExcludeFromCodeCoverage]`.
    #[serde(skip_serializing_if = "is_zero")]
    pub coverage_excluded: usize,
    /// Whether every callable has coverage evidence.
    pub coverage_complete: bool,
    /// Callables in deterministic scan order.
    pub functions: Vec<Item>,
    /// Whether any configured policy failed.
    pub failed: bool,
    /// Baseline comparison counts; absent unless a baseline was used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline: Option<BaselineSummary>,
}
/// Whether a count is left out of the JSON report.
fn is_zero(count: &usize) -> bool {
    *count == 0
}

/// Serialize one value in the sorted-key shape `serde_json::Value` gives it.
/// Kept to one small value at a time so a large filtered report never holds
/// every serialized function at once.
struct SortedValue<'a, T: ?Sized>(&'a T);

impl<T: Serialize + ?Sized> Serialize for SortedValue<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serde_json::to_value(self.0)
            .map_err(S::Error::custom)?
            .serialize(serializer)
    }
}

/// Serialize a slice of small objects sorted, one element at a time.
struct SortedSeq<'a, T>(&'a [T]);

impl<T: Serialize> Serialize for SortedSeq<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for item in self.0 {
            seq.serialize_element(&SortedValue(item))?;
        }
        seq.end()
    }
}

/// Stream only failing callables into a JSON array.
struct FilteredFunctions<'a>(&'a Report);

impl Serialize for FilteredFunctions<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(None)?;
        for item in self.0.listed(true) {
            seq.serialize_element(&SortedValue(item))?;
        }
        seq.end()
    }
}

/// A report with only failing callables. Its fields follow the lexical key
/// order of the previous `serde_json::to_value(report)` filtered rendering.
struct FilteredReport<'a>(&'a Report);

impl Serialize for FilteredReport<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let report = self.0;
        let mut map = serializer.serialize_map(None)?;
        if let Some(baseline) = &report.baseline {
            map.serialize_entry("baseline", &SortedValue(baseline))?;
        }
        map.serialize_entry("coverage_complete", &report.coverage_complete)?;
        if report.coverage_excluded != 0 {
            map.serialize_entry("coverage_excluded", &report.coverage_excluded)?;
        }
        map.serialize_entry("failed", &report.failed)?;
        map.serialize_entry("files_scanned", &report.files_scanned)?;
        map.serialize_entry("functions", &FilteredFunctions(report))?;
        if !report.partial.is_empty() {
            map.serialize_entry("partial_files", &SortedSeq(&report.partial))?;
        }
        if !report.skipped.is_empty() {
            map.serialize_entry("skipped_files", &SortedSeq(&report.skipped))?;
        }
        map.serialize_entry("threshold", &report.threshold)?;
        map.serialize_entry("version", &report.version)?;
        map.end()
    }
}

/// Render the JSON report, filtering failing callables as they are streamed.
pub(crate) fn render_json(report: &Report, failing_only: bool) -> crate::Result<String> {
    let mut output = if failing_only {
        serde_json::to_string_pretty(&FilteredReport(report))
    } else {
        serde_json::to_string_pretty(report)
    }
    .kind(ErrorKind::Render)?;
    output.push('\n');
    Ok(output)
}
impl Report {
    /// Iterate over the callables to display, optionally keeping only scores above the threshold.
    pub(crate) fn listed(&self, failing_only: bool) -> impl Iterator<Item = &Item> {
        self.functions
            .iter()
            .filter(move |item| !failing_only || item.crap > self.threshold)
    }
}
/// Escape control characters before writing untrusted source names or errors to a terminal.
pub fn terminal_safe(s: &str) -> String {
    let mut text = String::with_capacity(s.len());
    for character in s.chars() {
        if character.is_control() {
            text.extend(character.escape_default());
        } else {
            text.push(character);
        }
    }
    text
}
/// The ` [state]` suffix of a failing callable's text line, empty without a baseline outcome.
fn baseline_suffix(item: &Item) -> String {
    let was = item.baseline_crap.unwrap_or_default();
    match item.baseline {
        None => String::new(),
        Some(BaselineState::New) => " [new]".into(),
        Some(BaselineState::Worse) => format!(" [worse, was {was:.2}]"),
        Some(BaselineState::Unchanged) => " [unchanged]".into(),
        Some(BaselineState::Improved) => format!(" [improved, was {was:.2}]"),
    }
}
/// The ` [no coverage data for lines …]` suffix, empty when every executable
/// line has a coverage point.
fn unevidenced_suffix(item: &Item) -> String {
    if item.unevidenced_lines.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = item
        .unevidenced_lines
        .iter()
        .map(usize::to_string)
        .collect();
    format!(" [no coverage data for lines {}]", lines.join(", "))
}
/// Order of callables in the text report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TextSort {
    /// Scan order: file, then position in the file.
    #[default]
    Location,
    /// Highest CRAP score first; equal scores keep scan order.
    Crap,
}
/// Which callables the text report lists, and in what order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextView {
    /// Listing order.
    pub sort: TextSort,
    /// List only the callables whose CRAP score exceeds the threshold.
    pub failing_only: bool,
    /// List at most this many callables, after `failing_only` and `sort`.
    pub top: Option<std::num::NonZeroUsize>,
}
impl TextView {
    /// Whether this view can hide callables.
    fn filters(&self) -> bool {
        self.failing_only || self.top.is_some()
    }
    /// The callables to list, in listing order.
    fn select<'a>(&self, report: &'a Report) -> Vec<&'a Item> {
        let mut items: Vec<&Item> = report.listed(self.failing_only).collect();
        if self.sort == TextSort::Crap {
            // Stable, so equal scores keep scan order.
            items.sort_by(|a, b| b.crap.total_cmp(&a.crap));
        }
        if let Some(top) = self.top {
            items.truncate(top.get());
        }
        items
    }
}
/// Render the human-readable text report using the scan's coverage policy.
pub(crate) fn render_text(report: &Report, require_coverage: bool, view: &TextView) -> String {
    let mut s = String::new();
    if report.functions.is_empty() {
        s.push_str("No implemented C# callables found.\n");
    }
    if require_coverage && !report.coverage_complete {
        s.push_str("Coverage missing for one or more callables.\n");
    }
    let listed = view.select(report);
    for i in &listed {
        s.push_str(&format!(
            "{}:{} {} complexity={} coverage={} CRAP={:.2}{}{}\n",
            terminal_safe(&i.file),
            i.line,
            terminal_safe(&i.name),
            i.complexity,
            i.coverage
                .map_or_else(|| "absent".into(), |v| format!("{:.1}%", v * 100.0)),
            i.crap,
            unevidenced_suffix(i),
            baseline_suffix(i)
        ));
    }
    if view.filters() {
        let failing = report.listed(true).count();
        s.push_str(&format!(
            "showing {} of {} callables ({} above threshold {})\n",
            listed.len(),
            report.functions.len(),
            failing,
            report.threshold
        ));
    }
    if let Some(b) = &report.baseline {
        s.push_str(&format!(
            "baseline: {} new, {} worse, {} unchanged, {} improved, {} resolved\n",
            b.new, b.worse, b.unchanged, b.improved, b.resolved
        ));
    }
    if report.coverage_excluded > 0 {
        s.push_str(&format!(
            "left out {} callable(s) marked [ExcludeFromCodeCoverage]\n",
            report.coverage_excluded
        ));
    }
    if !report.partial.is_empty() {
        s.push_str(&format!(
            "partially scored {} unparsed file(s):\n",
            report.partial.len()
        ));
        for file in &report.partial {
            s.push_str(&format!(
                "  {}: {}; {} callable(s) not scored\n",
                terminal_safe(&file.path),
                terminal_safe(&file.message),
                file.unscored
            ));
        }
    }
    if !report.skipped.is_empty() {
        s.push_str(&format!(
            "skipped {} unparsed file(s):\n",
            report.skipped.len()
        ));
        for file in &report.skipped {
            s.push_str(&format!(
                "  {}: {}\n",
                terminal_safe(&file.path),
                terminal_safe(&file.message)
            ));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, crap: f64) -> Item {
        Item {
            file: "a.cs".into(),
            name: name.into(),
            kind: "method_declaration".into(),
            line: 1,
            column: 1,
            end_line: 1,
            complexity: 1,
            coverage: None,
            crap,
            scope: String::new(),
            signature: format!("{name}()"),
            baseline: None,
            unevidenced_lines: Vec::new(),
            fingerprint: String::new(),
            occurrence: 0,
            baseline_crap: None,
        }
    }

    #[test]
    fn a_score_equal_to_the_threshold_is_not_failing() {
        let report = Report {
            version: 1,
            threshold: 6.0,
            files_scanned: 1,
            skipped: Vec::new(),
            partial: Vec::new(),
            coverage_excluded: 0,
            coverage_complete: false,
            functions: vec![item("Equal", 6.0), item("Above", 6.5)],
            failed: true,
            baseline: None,
        };
        let view = TextView {
            failing_only: true,
            ..TextView::default()
        };
        let text = render_text(&report, false, &view);
        assert!(!text.contains("Equal"), "{text}");
        assert!(text.contains("Above"), "{text}");
        assert!(
            text.ends_with("showing 1 of 2 callables (1 above threshold 6)\n"),
            "{text}"
        );
    }

    fn sample_report(threshold: f64) -> Report {
        let mut passing = item("Passing", 2.0);
        passing.coverage = Some(0.5);
        passing.unevidenced_lines = vec![3, 7];
        passing.baseline = Some(BaselineState::Unchanged);
        passing.baseline_crap = Some(1.5);
        let mut failing = item("Failing", 12.0);
        failing.baseline = Some(BaselineState::Worse);
        failing.baseline_crap = Some(10.0);
        Report {
            version: 1,
            threshold,
            files_scanned: 3,
            skipped: vec![SkippedFile {
                path: "skip.cs".into(),
                message: "syntax error".into(),
            }],
            partial: vec![PartialFile {
                path: "partial.cs".into(),
                message: "syntax error".into(),
                unscored: 2,
            }],
            coverage_excluded: 2,
            coverage_complete: false,
            functions: vec![passing, item("Equal", 6.0), failing],
            failed: true,
            baseline: Some(BaselineSummary {
                new: 1,
                worse: 2,
                unchanged: 3,
                improved: 4,
                resolved: 5,
            }),
        }
    }

    #[test]
    fn filtered_json_matches_sorted_value_render_for_every_threshold() {
        // The previous implementation converted the whole report to a
        // serde_json::Value, filtered its functions and pretty-printed it.
        // Every object key in that output is sorted and every optional field
        // follows the report's normal omission rules.
        let reference = |report: &Report| {
            let mut value = serde_json::to_value(report).unwrap();
            value["functions"].as_array_mut().unwrap().retain(|item| {
                item["crap"]
                    .as_f64()
                    .is_some_and(|score| score > report.threshold)
            });
            let mut out = serde_json::to_string_pretty(&value).unwrap();
            out.push('\n');
            out
        };
        // No violations, a subset, and all violations, including equality.
        for threshold in [0.0, 6.0, 12.0, 100.0] {
            let report = sample_report(threshold);
            assert_eq!(render_json(&report, true).unwrap(), reference(&report));
            let unfiltered = serde_json::to_string_pretty(&report).unwrap() + "\n";
            assert_eq!(render_json(&report, false).unwrap(), unfiltered);
        }
    }
}
