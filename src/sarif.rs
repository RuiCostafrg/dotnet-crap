use crate::error::{ErrorKind, OptionExt, Result, ResultExt};
use serde::{ser::SerializeSeq, Serialize, Serializer};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path};

use crate::baseline::Entry;
use crate::{BaselineState, Item, Report};

/// Render deterministic SARIF score, required-coverage and empty-selection diagnostics.
/// Reject a non-UTF-8 source root rather than fabricate a finding location.
pub fn render(
    report: &Report,
    resolved: &[Entry],
    root: &Path,
    require_coverage: bool,
    fail_on_empty: bool,
    failing_only: bool,
) -> Result<String> {
    let root_uri = root_uri(
        root.to_str()
            .context(ErrorKind::Render, "source root must be valid UTF-8")?,
    );
    let tool = json!({"driver":{"name":"dotnet-crap","version":env!("CARGO_PKG_VERSION"),"rules":[
        {"id":"DNCRAP001","shortDescription":{"text":"CRAP score exceeds threshold"}},
        {"id":"DNCRAP002","shortDescription":{"text":"Required coverage is missing"}},
        {"id":"DNCRAP003","shortDescription":{"text":"No callables found"}}
    ]}});
    // Omitted when nothing is skipped or partial, so unchanged scans keep
    // identical bytes.
    let notification = |path: &str, text: String| {
        json!({
            "level": "warning",
            "message": {"text": text},
            "locations": [{"physicalLocation": {
                "artifactLocation": {"uri": uri(path), "uriBaseId": "%SRCROOT%"}
            }}]
        })
    };
    let notifications: Vec<Value> = report
        .skipped
        .iter()
        .map(|file| notification(&file.path, file.message.clone()))
        .chain(report.partial.iter().map(|file| {
            notification(
                &file.path,
                format!("{}; {} callable(s) not scored", file.message, file.unscored),
            )
        }))
        .collect();
    let run = Run {
        invocations: (!notifications.is_empty()).then_some([Invocation {
            execution_successful: true,
            tool_execution_notifications: notifications,
        }]),
        original_uri_base_ids: json!({"%SRCROOT%":{"uri":root_uri}}),
        results: Findings {
            report,
            resolved,
            require_coverage,
            fail_on_empty,
            failing_only,
        },
        tool,
    };
    let mut output = serde_json::to_string_pretty(&Log {
        schema: "https://json.schemastore.org/sarif-2.1.0.json",
        runs: [run],
        version: "2.1.0",
    })
    .kind(ErrorKind::Render)?;
    output.push('\n');
    Ok(output)
}

// Keep fields in the same lexical order as serde_json::Value's sorted maps.
#[derive(Serialize)]
struct Log<'a> {
    #[serde(rename = "$schema")]
    schema: &'static str,
    runs: [Run<'a>; 1],
    version: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Run<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    invocations: Option<[Invocation; 1]>,
    original_uri_base_ids: Value,
    results: Findings<'a>,
    tool: Value,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Invocation {
    execution_successful: bool,
    tool_execution_notifications: Vec<Value>,
}

struct Findings<'a> {
    report: &'a Report,
    resolved: &'a [Entry],
    require_coverage: bool,
    fail_on_empty: bool,
    failing_only: bool,
}

// Serialize each result directly into the pretty printer so only one finding
// needs to be held as a JSON tree at a time.
impl Serialize for Findings<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let &Self {
            report,
            resolved,
            require_coverage,
            fail_on_empty,
            failing_only,
        } = self;
        let mut results = serializer.serialize_seq(None)?;
        let mut occurrences = BTreeMap::new();
        for item in &report.functions {
            // Distinguish overloads and anonymous callables without including score,
            // coverage or threshold, which change as a finding is addressed.
            let occurrence = occurrences
                .entry((&item.file, &item.kind, &item.name))
                .or_insert(0usize);
            let identity = format!(
                "{}\0{}\0{}\0{}",
                item.file, item.kind, item.name, occurrence
            );
            *occurrence += 1;
            if failing_only && item.crap <= report.threshold {
                continue;
            }
            if item.crap > report.threshold {
                let mut score = result(
                    "DNCRAP001",
                    format!(
                        "{} has CRAP score {:.2}, exceeding threshold {:.2}",
                        item.name, item.crap, report.threshold
                    ),
                    Some(item),
                    &identity,
                    json!({"score": item.crap, "threshold": report.threshold}),
                );
                if let Some(state) = item.baseline {
                    score["baselineState"] = json!(match state {
                        BaselineState::New => "new",
                        BaselineState::Worse => "updated",
                        BaselineState::Unchanged | BaselineState::Improved => "unchanged",
                    });
                }
                results.serialize_element(&score)?;
            }
            if require_coverage && item.coverage.is_none() {
                results.serialize_element(&result(
                    "DNCRAP002",
                    format!("{} has no required coverage data", item.name),
                    Some(item),
                    &identity,
                    json!({}),
                ))?;
            } else if require_coverage && !item.unevidenced_lines.is_empty() {
                results.serialize_element(&result(
                    "DNCRAP002",
                    format!(
                        "{} has executable lines without coverage data: {}",
                        item.name,
                        item.unevidenced_lines
                            .iter()
                            .map(usize::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    Some(item),
                    &identity,
                    json!({"unevidencedLines": item.unevidenced_lines}),
                ))?;
            }
        }
        // Baselined violations that are gone: SARIF's `absent` state reports them
        // as resolved, without failing anything.
        for entry in resolved.iter().filter(|_| !failing_only) {
            let mut absent = result(
                "DNCRAP001",
                format!(
                    "{} no longer exceeds threshold {:.2} (was CRAP score {:.2})",
                    entry.signature, report.threshold, entry.crap
                ),
                None,
                &format!(
                    "{}\0{}\0{}\0{}",
                    entry.file, entry.kind, entry.signature, entry.occurrence
                ),
                json!({"baselineScore": entry.crap, "threshold": report.threshold}),
            );
            absent["kind"] = json!("pass");
            absent["level"] = json!("none");
            absent["baselineState"] = json!("absent");
            absent["locations"] = json!([{"physicalLocation":{
                "artifactLocation":{"uri":uri(&entry.file),"uriBaseId":"%SRCROOT%"},
                "region":{"startLine":entry.line}
            }}]);
            results.serialize_element(&absent)?;
        }
        if failing_only
            && require_coverage
            && report.functions.iter().any(|item| {
                item.crap <= report.threshold
                    && (item.coverage.is_none() || !item.unevidenced_lines.is_empty())
            })
        {
            results.serialize_element(&result(
                "DNCRAP002",
                "Required coverage is missing for one or more callables hidden by --failing-only"
                    .into(),
                None,
                "filtered-coverage",
                json!({}),
            ))?;
        }
        if fail_on_empty && report.functions.is_empty() {
            results.serialize_element(&result(
                "DNCRAP003",
                "No implemented C# callables found".into(),
                None,
                "empty-selection",
                json!({}),
            ))?;
        }
        results.end()
    }
}

/// Build a rule-specific stable fingerprint and an optional line-only source location.
fn result(
    rule: &str,
    message: String,
    item: Option<&Item>,
    identity: &str,
    properties: Value,
) -> Value {
    let fingerprint = hex::encode(Sha256::digest(format!("{rule}\0{identity}").as_bytes()));
    let mut result = json!({"ruleId":rule,"level":"error","message":{"text":message},"partialFingerprints":{"dotnetCrap/v1":fingerprint},"properties":properties});
    if let Some(item) = item {
        // Existing scanner columns count UTF-8 bytes. SARIF columns use Unicode
        // code points or UTF-16 units, so emit accurate line-only regions.
        result["locations"] = json!([{"physicalLocation":{"artifactLocation":{"uri":uri(&item.file),"uriBaseId":"%SRCROOT%"},"region":{"startLine":item.line,"endLine":item.end_line}}}]);
    }
    result
}

/// Percent-encode UTF-8 path bytes while preserving directory separators and unreserved bytes.
fn uri(path: &str) -> String {
    let mut out = String::new();
    for b in path.as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(b) {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Encode canonical Unix, Windows drive and UNC roots as directory file URIs.
/// Preserve literal backslashes in Unix roots instead of treating them as separators.
fn root_uri(path: &str) -> String {
    // Canonical Unix paths begin with a single slash; a backslash in such a
    // path is a literal filename character, not a Windows separator.
    if path.starts_with('/') && !path.starts_with("//") {
        return format!("file://{}/", uri(path).trim_end_matches('/'));
    }
    let normalized = path.replace('\\', "/");
    let normalized = normalized.strip_prefix("//?/").unwrap_or(&normalized);
    let unc;
    let normalized = if let Some(rest) = normalized.strip_prefix("UNC/") {
        unc = format!("//{rest}");
        &unc
    } else {
        normalized
    };
    let encoded = uri(normalized);
    let encoded = encoded.trim_end_matches('/');
    if normalized.starts_with("//") {
        format!("file:{encoded}/")
    } else if normalized.starts_with('/') {
        format!("file://{encoded}/")
    } else {
        format!("file:///{}/", encoded.replacen("%3A", ":", 1))
    }
}

#[cfg(test)]
mod tests {
    use super::root_uri;

    #[test]
    /// Verify drive, UNC, extended Windows and literal Unix path encoding independently.
    fn source_root_file_uris_cover_release_platform_paths() {
        assert_eq!(root_uri("/tmp/a b"), "file:///tmp/a%20b/");
        assert_eq!(root_uri(r"/tmp/a\b"), "file:///tmp/a%5Cb/");
        assert_eq!(root_uri("/"), "file:///");
        assert_eq!(root_uri(r"C:\src\a b"), "file:///C:/src/a%20b/");
        assert_eq!(root_uri(r"\\?\C:\src"), "file:///C:/src/");
        assert_eq!(root_uri(r"\\server\share\src"), "file://server/share/src/");
        assert_eq!(root_uri(r"\\?\UNC\server\share"), "file://server/share/");
    }
}
