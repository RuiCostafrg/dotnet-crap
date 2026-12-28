//! Failing-only JSON historically went through serde_json::Value, which sorts
//! object keys. Keep that order while streaming only the selected callables.

use crate::{Item, Report};
use serde::{ser::SerializeMap, Serialize, Serializer};

pub(crate) struct Filtered<'a>(pub &'a Report);

impl Serialize for Filtered<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Destructure exhaustively so new report fields require a decision here.
        let Report {
            baseline,
            coverage_complete,
            coverage_excluded,
            failed,
            files_scanned,
            functions: _,
            partial,
            skipped,
            threshold,
            version,
        } = self.0;
        let mut map = serializer.serialize_map(None)?;
        if let Some(summary) = baseline {
            map.serialize_entry("baseline", &sorted(summary)?)?;
        }
        map.serialize_entry("coverage_complete", coverage_complete)?;
        if *coverage_excluded != 0 {
            map.serialize_entry("coverage_excluded", coverage_excluded)?;
        }
        map.serialize_entry("failed", failed)?;
        map.serialize_entry("files_scanned", files_scanned)?;
        map.serialize_entry("functions", &Functions(self.0))?;
        if !partial.is_empty() {
            map.serialize_entry("partial_files", &sorted(partial)?)?;
        }
        if !skipped.is_empty() {
            map.serialize_entry("skipped_files", &sorted(skipped)?)?;
        }
        map.serialize_entry("threshold", threshold)?;
        map.serialize_entry("version", version)?;
        map.end()
    }
}

fn sorted<T: Serialize, E: serde::ser::Error>(value: &T) -> Result<serde_json::Value, E> {
    serde_json::to_value(value).map_err(E::custom)
}

struct Functions<'a>(&'a Report);

impl Serialize for Functions<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.listed(true).map(Function))
    }
}

struct Function<'a>(&'a Item);

impl Serialize for Function<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Item {
            baseline,
            column,
            complexity,
            coverage,
            crap,
            end_line,
            file,
            kind,
            line,
            name,
            scope,
            signature,
            unevidenced_lines,
            fingerprint: _,
            occurrence: _,
            baseline_crap: _,
        } = self.0;
        let mut map = serializer.serialize_map(None)?;
        if let Some(state) = baseline {
            map.serialize_entry("baseline", state)?;
        }
        map.serialize_entry("column", column)?;
        map.serialize_entry("complexity", complexity)?;
        map.serialize_entry("coverage", coverage)?;
        map.serialize_entry("crap", crap)?;
        map.serialize_entry("end_line", end_line)?;
        map.serialize_entry("file", file)?;
        map.serialize_entry("kind", kind)?;
        map.serialize_entry("line", line)?;
        map.serialize_entry("name", name)?;
        map.serialize_entry("scope", scope)?;
        map.serialize_entry("signature", signature)?;
        if !unevidenced_lines.is_empty() {
            map.serialize_entry("unevidenced_lines", unevidenced_lines)?;
        }
        map.end()
    }
}
