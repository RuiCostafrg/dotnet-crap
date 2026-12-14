//! XML and standalone HTML views of a scan report.

use crate::report::{BaselineState, Report};
use std::fmt::Write as _;

/// Escape markup and represent characters that XML 1.0 cannot contain.
fn escape(value: &str) -> String {
    let mut escaped = String::new();
    for ch in value.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            '\t' | '\n' | '\r' => write!(escaped, "&#x{:X};", ch as u32).unwrap(),
            '\u{0}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => escaped.extend(ch.escape_default()),
            _ => escaped.push(ch),
        }
    }
    escaped
}

fn state(state: BaselineState) -> &'static str {
    match state {
        BaselineState::New => "new",
        BaselineState::Worse => "worse",
        BaselineState::Unchanged => "unchanged",
        BaselineState::Improved => "improved",
    }
}

pub(crate) fn xml(report: &Report, failing_only: bool) -> String {
    let mut output = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    writeln!(
        output,
        "<report version=\"{}\" threshold=\"{}\" files-scanned=\"{}\" coverage-complete=\"{}\" failed=\"{}\">",
        report.version, report.threshold, report.files_scanned, report.coverage_complete, report.failed,
    )
    .unwrap();
    if let Some(b) = report.baseline {
        writeln!(
            output,
            "  <baseline new=\"{}\" worse=\"{}\" unchanged=\"{}\" improved=\"{}\" resolved=\"{}\"/>",
            b.new, b.worse, b.unchanged, b.improved, b.resolved,
        )
        .unwrap();
    }
    if report.coverage_excluded > 0 {
        writeln!(
            output,
            "  <coverage-excluded callables=\"{}\"/>",
            report.coverage_excluded
        )
        .unwrap();
    }
    for file in &report.skipped {
        writeln!(
            output,
            "  <skipped-file path=\"{}\">{}</skipped-file>",
            escape(&file.path),
            escape(&file.message)
        )
        .unwrap();
    }
    for file in &report.partial {
        writeln!(
            output,
            "  <partial-file path=\"{}\" unscored=\"{}\">{}</partial-file>",
            escape(&file.path),
            file.unscored,
            escape(&file.message)
        )
        .unwrap();
    }
    output.push_str("  <functions>\n");
    for item in report.listed(failing_only) {
        write!(
            output,
            "    <function file=\"{}\" name=\"{}\" kind=\"{}\" scope=\"{}\" signature=\"{}\" line=\"{}\" column=\"{}\" end-line=\"{}\" complexity=\"{}\" crap=\"{}\"",
            escape(&item.file), escape(&item.name), escape(&item.kind), escape(&item.scope),
            escape(&item.signature), item.line, item.column, item.end_line, item.complexity, item.crap,
        )
        .unwrap();
        if let Some(coverage) = item.coverage {
            write!(output, " coverage=\"{coverage}\"").unwrap();
        }
        if let Some(baseline) = item.baseline {
            write!(output, " baseline=\"{}\"", state(baseline)).unwrap();
        }
        if item.unevidenced_lines.is_empty() {
            output.push_str("/>\n");
        } else {
            output.push_str(">\n");
            for line in &item.unevidenced_lines {
                writeln!(output, "      <unevidenced-line>{line}</unevidenced-line>").unwrap();
            }
            output.push_str("    </function>\n");
        }
    }
    output.push_str("  </functions>\n</report>\n");
    output
}

pub(crate) fn html(report: &Report, failing_only: bool) -> String {
    let mut output = String::from(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>CRAP score report</title>\n\
         <style>body{font:1rem system-ui;max-width:90rem;margin:auto;padding:1.5rem}\
         .table{overflow-x:auto}table{border-collapse:collapse;width:100%}\
         th,td{border-bottom:1px solid #8886;padding:.5rem;text-align:left;vertical-align:top}\
         td:first-child{overflow-wrap:anywhere}tr.violation td:last-child{font-weight:bold}</style>\n\
         </head><body><main><h1>CRAP score report</h1>\n",
    );
    let shown = report.listed(failing_only).count();
    let violations = report.listed(true).count();
    writeln!(
        output,
        "<p>{} files scanned. Showing {} of {} callables. {} above threshold {}.</p>\n<p>Policy: {}. Coverage: {}.</p>",
        report.files_scanned,
        shown,
        report.functions.len(),
        violations,
        report.threshold,
        if report.failed { "failed" } else { "passed" },
        if report.coverage_complete { "complete" } else { "incomplete" },
    )
    .unwrap();
    if let Some(b) = report.baseline {
        writeln!(
            output,
            "<p>Baseline: {} new, {} worse, {} unchanged, {} improved, {} resolved.</p>",
            b.new, b.worse, b.unchanged, b.improved, b.resolved,
        )
        .unwrap();
    }
    if report.coverage_excluded > 0 {
        writeln!(
            output,
            "<p>Left out {} callable(s) marked <code>[ExcludeFromCodeCoverage]</code>.</p>",
            report.coverage_excluded
        )
        .unwrap();
    }
    for file in &report.skipped {
        writeln!(
            output,
            "<p>Skipped <code>{}</code>: {}</p>",
            escape(&file.path),
            escape(&file.message)
        )
        .unwrap();
    }
    for file in &report.partial {
        writeln!(
            output,
            "<p>Partially scored <code>{}</code> ({} unscored): {}</p>",
            escape(&file.path),
            file.unscored,
            escape(&file.message)
        )
        .unwrap();
    }
    output.push_str("<div class=\"table\"><table><thead><tr><th scope=\"col\">Source</th><th scope=\"col\">Callable</th><th scope=\"col\">Complexity</th><th scope=\"col\">Coverage</th><th scope=\"col\">Baseline</th><th scope=\"col\">CRAP</th></tr></thead><tbody>\n");
    for item in report.listed(failing_only) {
        let mut coverage = item.coverage.map_or_else(
            || "Absent".to_owned(),
            |value| format!("{:.1}%", value * 100.0),
        );
        if !item.unevidenced_lines.is_empty() {
            let lines: Vec<String> = item
                .unevidenced_lines
                .iter()
                .map(usize::to_string)
                .collect();
            write!(
                coverage,
                "<br><small>No coverage data for lines {}</small>",
                lines.join(", ")
            )
            .unwrap();
        }
        let class = if item.crap > report.threshold {
            " class=\"violation\""
        } else {
            ""
        };
        writeln!(
            output,
            "<tr{class}><td><code>{}:{}</code></td><td><code>{}{}</code></td><td>{}</td><td>{coverage}</td><td>{}</td><td>{:.2}</td></tr>",
            escape(&item.file), item.line,
            if item.scope.is_empty() { String::new() } else { format!("{}.", escape(&item.scope)) },
            escape(&item.signature), item.complexity, item.baseline.map_or("—", state), item.crap,
        )
        .unwrap();
    }
    output.push_str("</tbody></table></div></main></body></html>\n");
    output
}

#[cfg(test)]
mod tests {
    use super::escape;

    #[test]
    fn escapes_markup_and_preserves_valid_xml_characters() {
        let valid = "&<>\"'\t\n\rλ";
        let escaped = escape(valid);
        assert_eq!(escaped, "&amp;&lt;&gt;&quot;&#39;&#x9;&#xA;&#xD;λ");
        let xml = format!("<report name=\"{escaped}\"/>");
        let document = roxmltree::Document::parse(&xml).unwrap();
        assert_eq!(document.root_element().attribute("name"), Some(valid));
        assert_eq!(
            escape("\u{0}\u{1f}\u{fffe}\u{ffff}"),
            r"\u{0}\u{1f}\u{fffe}\u{ffff}"
        );
    }
}
