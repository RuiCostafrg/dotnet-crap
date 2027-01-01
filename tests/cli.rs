use sha2::{Digest, Sha256};
use std::{fs, process::Command};
fn run(root: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_dotnet-crap"))
        .arg("--root")
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}
#[test]
fn coverage_and_gates() {
    let dir = tempfile::tempdir().unwrap();
    let source = "class C {\n int F(int x) {\n if (x > 0 && x < 2) return 1;\n return 0;\n }\n}\n";
    fs::write(dir.path().join("a.cs"), source).unwrap();
    let output = run(dir.path(), &["--format", "json", "--fail-on-score"]);
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["functions"][0]["complexity"], 3);
    assert_eq!(report["functions"][0]["crap"], 12.0);
    let hash = hex::encode(Sha256::digest(source.as_bytes()));
    let coverage = dir.path().join("coverage.json");
    fs::write(
        &coverage,
        format!(
            r#"{{"version":1,"files":{{"a.cs":{{"sha256":"{hash}","lines":{{"3":1,"4":0}}}}}}}}"#
        ),
    )
    .unwrap();
    let output = run(
        dir.path(),
        &[
            "--coverage",
            coverage.to_str().unwrap(),
            "--format",
            "json",
            "--require-coverage",
        ],
    );
    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["functions"][0]["coverage"], 0.5);
    assert_eq!(report["functions"][0]["crap"], 4.125);
    fs::write(dir.path().join("a.cs"), format!("{source}\n")).unwrap();
    assert_eq!(
        run(dir.path(), &["--coverage", coverage.to_str().unwrap()])
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn report_formats_filter_by_score_and_only_fail_by_opt_in() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("A&B.cs"),
        "class C { int Passing() => 1; int Échec(List<int> input) => input.Count > 0 ? 1 : 0; }",
    )
    .unwrap();

    for format in ["text", "json", "xml", "html", "sarif"] {
        let flags = ["--threshold", "2", "--format", format];
        let complete = run(dir.path(), &flags);
        assert!(complete.status.success(), "{complete:?}");
        if format != "sarif" {
            assert!(String::from_utf8_lossy(&complete.stdout).contains("Passing"));
        }

        let filtered = run(dir.path(), &[&flags[..], &["--failing-only"]].concat());
        assert!(filtered.status.success(), "{filtered:?}");
        let text = String::from_utf8(filtered.stdout).unwrap();
        assert!(text.contains("Échec"), "{text}");
        assert!(!text.contains("Passing"), "{text}");
        match format {
            "xml" => {
                let xml = roxmltree::Document::parse(&text).unwrap();
                let report = xml.root_element();
                assert_eq!(report.attribute("failed"), Some("true"));
                let function = report
                    .descendants()
                    .find(|n| n.has_tag_name("function"))
                    .unwrap();
                assert_eq!(function.attribute("file"), Some("A&B.cs"));
                assert_eq!(function.attribute("signature"), Some("Échec(List<int>)"));
            }
            "html" => {
                assert!(text.starts_with("<!doctype html>"));
                assert!(text.contains("A&amp;B.cs"));
                assert!(text.contains("Échec(List&lt;int&gt;)"));
            }
            "json" => {
                let data: serde_json::Value = serde_json::from_str(&text).unwrap();
                assert_eq!(data["failed"], true);
                assert_eq!(data["functions"].as_array().unwrap().len(), 1);
                assert_eq!(data["functions"][0]["crap"], 6.0);
            }
            _ => {}
        }
        let gated = run(
            dir.path(),
            &[&flags[..], &["--failing-only", "--fail-on-score"]].concat(),
        );
        assert_eq!(gated.status.code(), Some(1), "{gated:?}");
        assert_eq!(gated.stdout, text.as_bytes());
    }

    let path = dir.path().join("report.html");
    let saved = run(
        dir.path(),
        &[
            "--threshold",
            "2",
            "--format",
            "html",
            "--failing-only",
            "--fail-on-score",
            "--output",
            path.to_str().unwrap(),
        ],
    );
    assert_eq!(saved.status.code(), Some(1));
    assert!(saved.stdout.is_empty());
    assert!(fs::read_to_string(path).unwrap().contains("Échec"));

    let report = run(
        dir.path(),
        &[
            "--format",
            "sarif",
            "--failing-only",
            "--require-coverage",
            "--threshold",
            "100",
        ],
    );
    assert_eq!(report.status.code(), Some(1));
    let sarif: serde_json::Value = serde_json::from_slice(&report.stdout).unwrap();
    let results = sarif["runs"][0]["results"].as_array().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["ruleId"], "DNCRAP002");
    assert!(results[0].get("locations").is_none());
}
#[test]
fn extra_reports_match_single_format_scans() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("a.cs"),
        "class C { int Passing() => 1; int F(int x) => x > 0 ? 1 : 0; }",
    )
    .unwrap();
    let out = tempfile::tempdir().unwrap();
    let path = |name: &str| out.path().join(name).to_str().unwrap().to_owned();
    let flags = ["--threshold", "2", "--failing-only"];
    let combined = run(
        dir.path(),
        &[
            &flags[..],
            &[
                "--format",
                "sarif",
                "--fail-on-score",
                "--report",
                &format!("json={}", path("r.json")),
                "--report",
                &format!("html={}", path("r.html")),
                "--report",
                &format!("text={}", path("r.txt")),
                "--top",
                "1",
            ],
        ]
        .concat(),
    );
    // The gate and stdout are those of the primary format.
    assert_eq!(combined.status.code(), Some(1), "{combined:?}");
    let single = |format: &str| run(dir.path(), &[&flags[..], &["--format", format]].concat());
    assert_eq!(combined.stdout, single("sarif").stdout);
    assert_eq!(fs::read(path("r.json")).unwrap(), single("json").stdout);
    assert_eq!(fs::read(path("r.html")).unwrap(), single("html").stdout);
    let top = run(dir.path(), &[&flags[..], &["--top", "1"]].concat());
    assert_eq!(fs::read(path("r.txt")).unwrap(), top.stdout);
}

#[test]
fn extra_reports_reject_shared_destinations_and_bad_values() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.cs"), "class C { int F() => 1; }").unwrap();
    let report = dir.path().join("r.json");
    let spec = |format: &str| format!("{format}={}", report.to_str().unwrap());
    for args in [
        vec![
            "--report".to_owned(),
            spec("json"),
            "--report".to_owned(),
            spec("xml"),
        ],
        vec![
            "--output".to_owned(),
            report.to_str().unwrap().to_owned(),
            "--report".to_owned(),
            spec("sarif"),
        ],
        vec![
            "--write-baseline".to_owned(),
            report.to_str().unwrap().to_owned(),
            "--report".to_owned(),
            spec("json"),
        ],
        vec!["--report".to_owned(), "csv=x.csv".to_owned()],
        vec!["--report".to_owned(), "json".to_owned()],
        vec!["--report".to_owned(), "json=".to_owned()],
        vec![
            "--format".to_owned(),
            "json".to_owned(),
            "--top".to_owned(),
            "1".to_owned(),
        ],
    ] {
        let args = args.iter().map(String::as_str).collect::<Vec<_>>();
        let output = run(dir.path(), &args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(!report.exists(), "{args:?}");
    }
    // Destinations that publication rejects are refused before the scan, so
    // nothing is written.
    let output = dir.path().join("out.json");
    for bad in ["html=b.cs", "html=B.CS"] {
        let rejected = run(
            dir.path(),
            &[
                "--format",
                "json",
                "--output",
                output.to_str().unwrap(),
                "--report",
                bad,
            ],
        );
        assert_eq!(rejected.status.code(), Some(2), "{rejected:?}");
        assert!(!output.exists(), "{bad}");
    }
    #[cfg(unix)]
    {
        let link = dir.path().join("link.html");
        std::os::unix::fs::symlink(dir.path().join("target.html"), &link).unwrap();
        let rejected = run(
            dir.path(),
            &[
                "--format",
                "json",
                "--output",
                output.to_str().unwrap(),
                "--report",
                &format!("html={}", link.to_str().unwrap()),
            ],
        );
        assert_eq!(rejected.status.code(), Some(2), "{rejected:?}");
        assert!(!output.exists());
        // Hard links to one existing file are the same destination.
        let first = dir.path().join("first.json");
        let second = dir.path().join("second.json");
        fs::write(&first, "{}").unwrap();
        fs::hard_link(&first, &second).unwrap();
        let rejected = run(
            dir.path(),
            &[
                "--output",
                first.to_str().unwrap(),
                "--report",
                &format!("json={}", second.to_str().unwrap()),
            ],
        );
        assert_eq!(rejected.status.code(), Some(2), "{rejected:?}");
        assert_eq!(fs::read(&first).unwrap(), b"{}");
    }
    // --top is accepted when any report is text.
    let text = dir.path().join("r.txt");
    let ok = run(
        dir.path(),
        &[
            "--format",
            "json",
            "--top",
            "1",
            "--report",
            &format!("text={}", text.to_str().unwrap()),
        ],
    );
    assert!(ok.status.success(), "{ok:?}");
    assert!(text.exists());
}
#[test]
fn dotnet_fixture() {
    if std::env::var_os("DOTNET_CRAP_E2E").is_none() {
        return;
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/Fixture");
    assert!(Command::new("dotnet")
        .arg("run")
        .arg("--project")
        .arg(&root)
        .status()
        .unwrap()
        .success());
    assert!(run(&root, &["--threshold", "100", "--fail-on-empty"])
        .status
        .success());
}

#[test]
fn csharp_constructs_and_nested_ownership() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Forms.cs"),
        r#"
using System;
abstract class C {
 public abstract int Abstract();
 public int Auto { get; set; }
 public int Prop => true ? 1 : 0;
 public C() { }
 int Switch(int x) { switch(x) { case 1: return 1; case 2: return 2; default: return 0; } }
 int Expr(int x) => x switch { 1 => 2, _ => 0 };
 int Outer() { int Local(int x) { if(x>0) return 1; return 0; } return Local(1); }
 int Loop(int x) { for(int i=0;i<x;i++) { if(i>1) break; } return x; }
 Func<int,int> Delegate() => delegate(int x) { if (x>0) return 1; return 0; };
}
"#,
    )
    .unwrap();
    let output = run(dir.path(), &["--format", "json", "--threshold", "100"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let items = report["functions"].as_array().unwrap();
    for (name, complexity) in [
        ("Prop", 2),
        ("C", 1),
        ("Switch", 3),
        ("Expr", 2),
        ("Outer", 1),
        ("Local", 2),
        ("Loop", 3),
        ("Delegate", 1),
        ("anonymous_method_expression", 2),
    ] {
        let item = items.iter().find(|i| i["name"] == name).unwrap();
        assert_eq!(item["complexity"], complexity, "{name}");
    }
    assert!(!items
        .iter()
        .any(|i| i["name"] == "Abstract" || i["name"] == "get"));
}

#[test]
fn gate_compares_the_raw_score_when_the_displayed_score_equals_the_threshold() {
    // Complexity 5 at 60% coverage is 6.6 on paper but 6.6000000000000005 as f64.
    let dir = tempfile::tempdir().unwrap();
    let source = "class C {\n int F(int a) {\n if (a == 1) a++;\n if (a == 2) a++;\n if (a == 3) a++;\n if (a == 4) a++;\n return a;\n }\n}\n";
    fs::write(dir.path().join("a.cs"), source).unwrap();
    let hash = hex::encode(Sha256::digest(source.as_bytes()));
    let coverage = dir.path().join("coverage.json");
    let evidence = serde_json::json!({"version":1,"files":{"a.cs":{
        "sha256":hash,"lines":{"3":1,"4":1,"5":1,"6":0,"7":0}
    }}});
    fs::write(&coverage, evidence.to_string()).unwrap();
    let scan = |threshold: &str, format: &str| {
        run(
            dir.path(),
            &[
                "--coverage",
                coverage.to_str().unwrap(),
                "--threshold",
                threshold,
                "--format",
                format,
                "--fail-on-score",
            ],
        )
    };

    let text = scan("6.6", "text");
    assert_eq!(text.status.code(), Some(1));
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(
        text.contains("complexity=5 coverage=60.0% CRAP=6.60"),
        "{text}"
    );

    let report: serde_json::Value = serde_json::from_slice(&scan("6.6", "json").stdout).unwrap();
    let raw = report["functions"][0]["crap"].as_f64().unwrap();
    assert!(raw > 6.6, "{raw}");
    // The exact raw score is a tie, and ties pass.
    assert_eq!(scan(&raw.to_string(), "json").status.code(), Some(0));
}

#[test]
fn threshold_empty_missing_coverage_and_input_errors() {
    let dir = tempfile::tempdir().unwrap();
    assert!(run(dir.path(), &[]).status.success());
    assert_eq!(run(dir.path(), &["--fail-on-empty"]).status.code(), Some(1));
    fs::write(dir.path().join("a.cs"), "class A { int F()=>1; }").unwrap();
    assert!(run(dir.path(), &["--threshold", "2", "--fail-on-score"])
        .status
        .success());
    assert_eq!(
        run(dir.path(), &["--threshold", "1.999", "--fail-on-score"])
            .status
            .code(),
        Some(1)
    );
    assert_eq!(
        run(dir.path(), &["--require-coverage"]).status.code(),
        Some(1)
    );
    for args in [
        vec!["--threshold", "NaN"],
        vec!["missing.cs"],
        vec!["../"],
        vec!["--threshold=-1"],
    ] {
        assert_eq!(run(dir.path(), &args).status.code(), Some(2));
    }
    fs::write(dir.path().join("a.cs"), "class A { int F( }").unwrap();
    let output = run(dir.path(), &[]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
}

#[test]
fn selection_deduplication_exclusions_and_output_safety() {
    let dir = tempfile::tempdir().unwrap();
    let source = "class A { int F()=>1; }";
    fs::write(dir.path().join("a.cs"), source).unwrap();
    fs::create_dir(dir.path().join("bin")).unwrap();
    fs::write(dir.path().join("bin/b.cs"), "INVALID").unwrap();
    fs::write(dir.path().join("ignore.g.cs"), "INVALID").unwrap();
    let output = run(dir.path(), &[".", "a.cs", "bin/b.cs", "--format", "json"]);
    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["functions"].as_array().unwrap().len(), 1);
    let source_path = dir.path().join("a.cs");
    assert_eq!(
        run(dir.path(), &["--output", source_path.to_str().unwrap()])
            .status
            .code(),
        Some(2)
    );
    let alias = dir.path().join("alias.json");
    fs::hard_link(&source_path, &alias).unwrap();
    assert_eq!(
        run(dir.path(), &["--output", alias.to_str().unwrap()])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(fs::read_to_string(&source_path).unwrap(), source);
    // PRoot may emulate the hardlink using a symlink. Restore an ordinary
    // source entry before exercising directory selection again.
    fs::remove_file(&source_path).unwrap();
    fs::write(&source_path, source).unwrap();
    let output_path = dir.path().join("report.json");
    assert_eq!(
        run(
            dir.path(),
            &[
                "--threshold",
                "0",
                "--format",
                "json",
                "--fail-on-score",
                "--output",
                output_path.to_str().unwrap()
            ]
        )
        .status
        .code(),
        Some(1)
    );
    assert!(
        serde_json::from_slice::<serde_json::Value>(&fs::read(&output_path).unwrap()).unwrap()
            ["failed"]
            .as_bool()
            .unwrap()
    );
}

#[test]
fn rejects_duplicate_and_invalid_coverage() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.cs"), "class A { int F()=>1; }").unwrap();
    let path = dir.path().join("cov.json");
    // The hash matches, so each document has only the one fault it names.
    let hash = hex::encode(Sha256::digest(b"class A { int F()=>1; }"));
    let entry = |name: &str, lines: &str| {
        format!(r#"{{"version":1,"files":{{"{name}":{{"sha256":"{hash}","lines":{lines}}}}}}}"#)
    };
    for (text, expected) in [
        (
            entry("a.cs", r#"{"1":0,"1":1}"#),
            "duplicate coverage map key",
        ),
        (
            r#"{"version":2,"files":{}}"#.into(),
            "unsupported coverage version",
        ),
        (
            r#"{"version":1,"files":{},"extra":true}"#.into(),
            "unknown field `extra`",
        ),
        (entry("../a.cs", "{}"), "invalid coverage entry: ../a.cs"),
    ] {
        fs::write(&path, &text).unwrap();
        let output = run(dir.path(), &["--coverage", path.to_str().unwrap()]);
        assert_eq!(output.status.code(), Some(2), "{text}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(expected), "{text}: {stderr}");
    }
}
#[test]
fn skip_unparsed_skips_only_syntax_failures() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("good.cs"),
        "class Good { int M() { return 1; } }\n",
    )
    .unwrap();
    fs::write(dir.path().join("bad.cs"), "class Bad { void M( }\n").unwrap();
    // Without the flag the scan still fails on the first syntax error.
    let output = run(dir.path(), &[]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "error: invalid C# syntax in bad.cs\n"
    );
    // Text: the valid callable, then the skipped-file list.
    let output = run(dir.path(), &["--skip-unparsed"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains("good.cs:1 M complexity=1 coverage=absent CRAP=2.00\n"),
        "{text}"
    );
    assert!(
        text.ends_with("skipped 1 unparsed file(s):\n  bad.cs: invalid C# syntax in bad.cs\n"),
        "{text}"
    );
    // JSON: the skipped list is present only when non-empty.
    let output = run(dir.path(), &["--skip-unparsed", "--format", "json"]);
    assert_eq!(output.status.code(), Some(0));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["files_scanned"], 2);
    assert_eq!(report["functions"].as_array().unwrap().len(), 1);
    assert_eq!(
        report["skipped_files"],
        serde_json::json!([{"path": "bad.cs", "message": "invalid C# syntax in bad.cs"}])
    );
    // SARIF: one warning notification with the skipped file's location.
    let output = run(dir.path(), &["--skip-unparsed", "--format", "sarif"]);
    assert_eq!(output.status.code(), Some(0));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(report["runs"][0]["results"].as_array().unwrap().is_empty());
    let notifications = report["runs"][0]["invocations"][0]["toolExecutionNotifications"]
        .as_array()
        .unwrap();
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0]["level"], "warning");
    assert_eq!(
        notifications[0]["message"]["text"],
        "invalid C# syntax in bad.cs"
    );
    let location = &notifications[0]["locations"][0]["physicalLocation"];
    assert_eq!(location["artifactLocation"]["uri"], "bad.cs");
    assert_eq!(location["artifactLocation"]["uriBaseId"], "%SRCROOT%");
}

#[test]
fn skip_unparsed_does_not_skip_non_syntax_failures() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("good.cs"), "class Good { int M() => 1; }\n").unwrap();
    fs::write(dir.path().join("bad_utf8.cs"), [0xffu8, 0xfe, 0x41]).unwrap();
    let output = run(dir.path(), &["--skip-unparsed"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("invalid UTF-16 source"), "{stderr}");
    assert!(stderr.contains("bad_utf8.cs"), "{stderr}");
}

#[test]
fn json_has_no_skipped_files_key_without_skips() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("good.cs"), "class Good { int M() => 1; }\n").unwrap();
    for args in [
        vec!["--format", "json"],
        vec!["--format", "json", "--skip-unparsed"],
    ] {
        let output = run(dir.path(), &args);
        assert_eq!(output.status.code(), Some(0), "{args:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(report.get("skipped_files").is_none(), "{args:?}");
    }
}

#[test]
fn jobs_rejects_zero_and_never_changes_output() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..12 {
        let body = (0..=i % 4).fold(String::new(), |s, n| {
            format!("{s} int M{n}(int x) {{ if (x > {n}) return 1; return 2; }}")
        });
        fs::write(
            dir.path().join(format!("f{i:02}.cs")),
            format!("class C{i} {{{body} }}"),
        )
        .unwrap();
    }
    for format in ["text", "json", "sarif"] {
        let reference = run(dir.path(), &["--format", format]);
        assert!(reference.status.success(), "{reference:?}");
        for jobs in ["1", "2", "3", "8", "64"] {
            let output = run(dir.path(), &["--format", format, "--jobs", jobs]);
            assert_eq!(output.status.code(), Some(0));
            assert_eq!(output.stdout, reference.stdout, "{format} --jobs {jobs}");
        }
    }
    for invalid in ["0", "-1", "abc", ""] {
        let output = run(dir.path(), &[&format!("--jobs={invalid}")]);
        assert_eq!(output.status.code(), Some(2), "--jobs {invalid:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("is not a positive integer; use 1 or more"),
            "{stderr}"
        );
        assert!(output.stdout.is_empty());
    }
    fs::write(dir.path().join("f05.cs"), "class {").unwrap();
    for jobs in ["1", "4"] {
        let output = run(dir.path(), &["--jobs", jobs]);
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(
            String::from_utf8_lossy(&output.stderr),
            "error: invalid C# syntax in f05.cs\n"
        );
    }
}

const COMPLEX: &str =
    "class C {\n int F(int x) {\n if (x > 0 && x < 2) return 1;\n return 0;\n }\n}\n";

fn config_dir(config: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.cs"), COMPLEX).unwrap();
    fs::write(dir.path().join("dotnet-crap.json"), config).unwrap();
    dir
}

#[test]
fn config_threshold_is_applied_and_cli_overrides_it() {
    // The only function scores 12 uncovered.
    let dir = config_dir(r#"{"version":1,"threshold":20}"#);
    assert_eq!(run(dir.path(), &["--fail-on-score"]).status.code(), Some(0));
    assert_eq!(
        run(dir.path(), &["--threshold", "5", "--fail-on-score"])
            .status
            .code(),
        Some(1)
    );
    let dir = config_dir(r#"{"version":1,"threshold":5}"#);
    assert_eq!(run(dir.path(), &["--fail-on-score"]).status.code(), Some(1));
    assert_eq!(
        run(dir.path(), &["--threshold", "20", "--fail-on-score"])
            .status
            .code(),
        Some(0)
    );
}

#[test]
fn boolean_cli_flags_override_config_both_ways() {
    let dir = config_dir(r#"{"version":1,"threshold":100,"require_coverage":true}"#);
    assert_eq!(run(dir.path(), &[]).status.code(), Some(1));
    assert_eq!(
        run(dir.path(), &["--no-require-coverage"]).status.code(),
        Some(0)
    );
    // The last of a flag and its negation wins.
    assert_eq!(
        run(dir.path(), &["--no-require-coverage", "--require-coverage"])
            .status
            .code(),
        Some(1)
    );
    let dir = config_dir(r#"{"version":1,"threshold":100}"#);
    assert_eq!(
        run(dir.path(), &["--require-coverage"]).status.code(),
        Some(1)
    );
    let empty = tempfile::tempdir().unwrap();
    fs::write(
        empty.path().join("dotnet-crap.json"),
        r#"{"version":1,"fail_on_empty":true}"#,
    )
    .unwrap();
    assert_eq!(run(empty.path(), &[]).status.code(), Some(1));
    assert_eq!(
        run(empty.path(), &["--no-fail-on-empty"]).status.code(),
        Some(0)
    );
}

#[test]
fn config_skip_unparsed_is_overridden_by_no_skip_unparsed() {
    let dir = config_dir(r#"{"version":1,"skip_unparsed":true}"#);
    fs::write(dir.path().join("Bad.cs"), "class Bad { void M( }\n").unwrap();
    assert_eq!(
        run(dir.path(), &["--threshold", "100"]).status.code(),
        Some(0)
    );
    assert_eq!(
        run(dir.path(), &["--threshold", "100", "--no-skip-unparsed"])
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn config_include_exclude_and_cli_replacement() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["src/a.cs", "tests/b.cs"] {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, COMPLEX).unwrap();
    }
    fs::write(
        dir.path().join("dotnet-crap.json"),
        r#"{"version":1,"threshold":100,"exclude":["tests/**"]}"#,
    )
    .unwrap();
    let files = |args: &[&str]| -> Vec<String> {
        let out = run(
            dir.path(),
            &[args, &["--threshold", "100", "--format", "json"]].concat(),
        );
        assert_eq!(out.status.code(), Some(0));
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        report["functions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["file"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(files(&[]), ["src/a.cs"]);
    // A CLI list replaces the config list instead of adding to it.
    assert_eq!(files(&["--exclude", "src/**"]), ["tests/b.cs"]);
    assert_eq!(files(&["--no-config"]), ["src/a.cs", "tests/b.cs"]);
    assert_eq!(files(&["--include", "src/**", "--no-config"]), ["src/a.cs"]);
}

#[test]
fn no_ignore_and_gitignore_are_honored() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.cs"), COMPLEX).unwrap();
    fs::write(dir.path().join("b.cs"), COMPLEX).unwrap();
    fs::write(dir.path().join(".gitignore"), "b.cs\n").unwrap();
    let count = |args: &[&str]| {
        let out = run(
            dir.path(),
            &[args, &["--threshold", "100", "--format", "json"]].concat(),
        );
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        report["functions"].as_array().unwrap().len()
    };
    assert_eq!(count(&[]), 1);
    assert_eq!(count(&["--no-ignore"]), 2);
    fs::write(
        dir.path().join("dotnet-crap.json"),
        r#"{"version":1,"respect_ignore_files":false}"#,
    )
    .unwrap();
    assert_eq!(count(&[]), 2);
}

#[test]
fn a_named_ignored_folder_is_scanned() {
    let dir = tempfile::tempdir().unwrap();
    let source = "class C { int F() => 1; }";
    for file in ["src/a.cs", "src/gen/b.cs", "src/gen/api/c.cs"] {
        let path = dir.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }
    fs::write(dir.path().join(".gitignore"), "gen/\n").unwrap();
    let scored = |paths: &[&str]| {
        let output = run(dir.path(), &[paths, &["--format", "json"]].concat());
        assert!(output.status.success(), "{output:?}");
        scored_files(&output)
    };
    assert_eq!(scored(&[]), ["src/a.cs"]);
    assert_eq!(scored(&["src/gen/api"]), ["src/gen/api/c.cs"]);
    assert_eq!(
        scored(&["src", "src/gen", "src/gen/api"]),
        ["src/a.cs", "src/gen/api/c.cs", "src/gen/b.cs"]
    );
}

#[test]
fn a_named_folder_emptied_by_ignore_rules_is_noted_on_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let source = "class C { int F() => 1; }";
    for file in [
        "gen/a.cs",
        "gen/api/b.cs",
        "gen/bin/c.cs",
        "gen/d.g.cs",
        "built/bin/c.cs",
        "built/d.g.cs",
        "built/notes.txt",
        "part/kept.cs",
        "part/lost.cs",
    ] {
        let path = dir.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }
    fs::write(dir.path().join(".gitignore"), "gen/*\nbuilt/*\nlost.cs\n").unwrap();
    let stderr = |args: &[&str]| {
        let output = run(dir.path(), args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stderr).unwrap()
    };
    let note = stderr(&["gen"]);
    assert_eq!(note.lines().count(), 1, "{note}");
    assert!(
        note.contains("gen") && note.contains("--no-ignore"),
        "{note}"
    );
    // One note for each such folder, also beside a folder with files.
    let both = stderr(&["gen", "part", "gen", "."]);
    assert_eq!(both, note);
    for silent in [
        &[][..],
        &["gen", "--no-ignore"],
        &["gen/api"],
        &["gen/a.cs"],
        &["built"],
        &["gen/bin"],
        &["part"],
        &["gen", "--exclude", "gen/**"],
        &["gen", "--include", "part/**"],
    ] {
        assert_eq!(stderr(silent), "", "{silent:?}");
    }
    // Only stderr differs from a folder that is empty for another reason.
    let noted = run(dir.path(), &["gen", "--format", "json"]);
    let empty = run(dir.path(), &["built", "--format", "json"]);
    assert_eq!(noted.stdout, empty.stdout);
    let gated = run(dir.path(), &["gen", "--fail-on-empty"]);
    assert_eq!(gated.status.code(), Some(1));
}

#[test]
fn no_config_ignores_an_invalid_discovered_file() {
    let dir = config_dir("{ not json");
    assert_eq!(run(dir.path(), &[]).status.code(), Some(2));
    assert_eq!(
        run(dir.path(), &["--no-config", "--fail-on-score"])
            .status
            .code(),
        Some(1)
    );
}

#[cfg(unix)]
#[test]
fn a_discovered_config_that_is_a_dangling_link_exits_two() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.cs"), "class C { int F() => 1; }").unwrap();
    std::os::unix::fs::symlink("nowhere.json", dir.path().join("dotnet-crap.json")).unwrap();
    let output = run(dir.path(), &[]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("dotnet-crap.json"));
    assert!(run(dir.path(), &["--no-config"]).status.success());
}

#[test]
fn config_defines_accept_lists_for_scan_and_collect() {
    // Only `B` selects the branch that parses, and it is second in the list.
    let source =
        "class C {\n#if B\n int F(int x) {\n#else\n int F( {\n#endif\n  return x;\n }\n}\n";
    let dir = config_dir(r#"{"version":1,"defines":["A ; B"]}"#);
    fs::write(dir.path().join("a.cs"), source).unwrap();
    let scanned = run(dir.path(), &[]);
    assert!(scanned.status.success(), "{scanned:?}");
    let evidence = dir.path().join("evidence.json");
    let script = "import pathlib,sys; pathlib.Path(sys.argv[1], 'coverage.cobertura.xml').write_text('<coverage><sources/><packages><package><classes><class filename=\"a.cs\"><lines><line number=\"7\" hits=\"1\"/></lines></class></classes></package></packages></coverage>')";
    let collected = Command::new(env!("CARGO_BIN_EXE_dotnet-crap"))
        .args(["collect", "--root"])
        .arg(dir.path())
        .arg("--output")
        .arg(&evidence)
        .args(["--", "python3", "-c", script, "{results}"])
        .output()
        .unwrap();
    assert!(collected.status.success(), "{collected:?}");
    assert!(evidence.exists());
    // An empty entry stays an error, as on the command line.
    fs::write(
        dir.path().join("dotnet-crap.json"),
        r#"{"version":1,"defines":["B;"]}"#,
    )
    .unwrap();
    assert_eq!(run(dir.path(), &[]).status.code(), Some(2));
}

#[test]
fn explicit_config_errors_exit_two_and_name_the_file() {
    let dir = config_dir(r#"{"version":1}"#);
    let output = run(dir.path(), &["--config", "missing.json"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("missing.json"));
    let bad = dir.path().join("bad.json");
    fs::write(&bad, r#"{"version":3}"#).unwrap();
    let output = run(dir.path(), &["--config", bad.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("bad.json"));
    let discovered = config_dir(r#"{"version":1,"oops":true}"#);
    let output = run(discovered.path(), &[]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("dotnet-crap.json"));
}

#[test]
fn explicit_config_is_used_over_the_root_file() {
    let dir = config_dir(r#"{"version":1,"threshold":1}"#);
    let other = dir.path().join("other.json");
    fs::write(&other, r#"{"version":1,"threshold":50}"#).unwrap();
    assert_eq!(run(dir.path(), &["--fail-on-score"]).status.code(), Some(1));
    let args = ["--config", other.to_str().unwrap(), "--fail-on-score"];
    assert_eq!(run(dir.path(), &args).status.code(), Some(0));
}

#[test]
fn config_and_no_config_conflict() {
    let dir = config_dir(r#"{"version":1}"#);
    let output = run(dir.path(), &["--config", "x.json", "--no-config"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot be used with"));
}
#[test]
fn executable_lines_without_coverage_points_count_and_fail_required_coverage() {
    let dir = tempfile::tempdir().unwrap();
    let source =
        "class C {\n  int F(int x) {\n    if (x > 0)\n      return 1;\n    return 0;\n  }\n}\n";
    fs::write(dir.path().join("a.cs"), source).unwrap();
    let hash = hex::encode(Sha256::digest(source.as_bytes()));
    let coverage = |lines: &str| {
        let path = dir.path().join("coverage.json");
        fs::write(
            &path,
            format!(
                r#"{{"version":1,"files":{{"a.cs":{{"sha256":"{hash}","lines":{{{lines}}}}}}}}}"#
            ),
        )
        .unwrap();
        path
    };
    // Line 5's return has no point: it counts as uncovered.
    let partial = coverage(r#""3":1,"4":1"#);
    let go = |path: &std::path::Path, extra: &[&str]| {
        let mut all = vec!["--coverage", path.to_str().unwrap()];
        all.extend_from_slice(extra);
        run(dir.path(), &all)
    };
    let out = go(&partial, &["--format", "json"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        report["functions"][0]["unevidenced_lines"],
        serde_json::json!([5])
    );
    assert_eq!(report["coverage_complete"], false);
    let out = go(&partial, &[]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("coverage=66.7% CRAP=2.15 [no coverage data for lines 5]"),
        "{text}"
    );
    let out = go(&partial, &["--format", "html"]);
    assert!(out.status.success(), "{out:?}");
    let html = String::from_utf8(out.stdout).unwrap();
    assert!(
        html.contains("66.7%<br><small>No coverage data for lines 5</small>"),
        "{html}"
    );
    // --require-coverage now fails, with a SARIF diagnostic naming the line.
    assert_eq!(go(&partial, &["--require-coverage"]).status.code(), Some(1));
    let out = go(&partial, &["--require-coverage", "--format", "sarif"]);
    let sarif: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let result = &sarif["runs"][0]["results"][0];
    assert_eq!(result["ruleId"], "DNCRAP002");
    assert_eq!(
        result["message"]["text"],
        "F has executable lines without coverage data: 5"
    );
    // Complete evidence passes and lists nothing.
    let complete = coverage(r#""3":1,"4":1,"5":0"#);
    let out = go(&complete, &["--require-coverage", "--format", "json"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        report["functions"][0].get("unevidenced_lines").is_none(),
        "{report}"
    );
    assert_eq!(report["coverage_complete"], true);
}
#[test]
fn files_resolved_by_the_conditional_fallback_derive_no_executable_lines() {
    // The `#if` splits the signature, so the file is scored from resolved
    // text that keeps the `#else` branch, which the build may not compile.
    let dir = tempfile::tempdir().unwrap();
    let source = "class C {\n  T F<T>(string s)\n#if NET\n    where T : class\n#endif\n  {\n#if NET\n    return default;\n#else\n    throw null;\n#endif\n  }\n}\n";
    fs::write(dir.path().join("a.cs"), source).unwrap();
    let hash = hex::encode(Sha256::digest(source.as_bytes()));
    let coverage = dir.path().join("coverage.json");
    fs::write(
        &coverage,
        format!(r#"{{"version":1,"files":{{"a.cs":{{"sha256":"{hash}","lines":{{"8":1}}}}}}}}"#),
    )
    .unwrap();
    let out = run(
        dir.path(),
        &[
            "--coverage",
            coverage.to_str().unwrap(),
            "--require-coverage",
            "--format",
            "json",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        report["functions"][0].get("unevidenced_lines").is_none(),
        "{report}"
    );
    assert_eq!(report["functions"][0]["coverage"], 1.0);
}
#[test]
fn partial_unparsed_scores_only_intact_callables() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("a.cs"),
        "namespace N {\n\
         class K {\n\
             int Good(int x) { if (x > 0) return 1; return 0; }\n\
             int Bad(int x) { if (x > 0 return 1; return 0; }\n\
             int Outer(int x) {\n\
                 int Local(int y) { return y; }\n\
                 var z = ) ;\n\
                 return Local(x);\n\
             }\n\
             int AlsoGood(int x) { return x > 1 ? 1 : 0; }\n\
         }\n\
         }\n",
    )
    .unwrap();
    // A file the conditional-compilation fallback repairs is scored whole.
    fs::write(
        root.join("b.cs"),
        "class B {\n#if X\n int F() {\n#else\n int F(int y) {\n#endif\n return 0; }\n}\n",
    )
    .unwrap();
    let json = |args: &[&str]| -> serde_json::Value {
        let mut all = vec!["--format", "json", "--define", "X"];
        all.extend_from_slice(args);
        let out = run(root, &all);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let names = |report: &serde_json::Value| -> Vec<String> {
        report["functions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                format!(
                    "{}:{}",
                    f["file"].as_str().unwrap(),
                    f["name"].as_str().unwrap()
                )
            })
            .collect()
    };
    let report = json(&["--partial-unparsed"]);
    assert_eq!(names(&report), ["a.cs:Good", "a.cs:AlsoGood", "b.cs:F"]);
    assert_eq!(
        report["partial_files"].as_array().unwrap().len(),
        1,
        "{report}"
    );
    assert_eq!(report["partial_files"][0]["path"], "a.cs");
    assert_eq!(report["partial_files"][0]["unscored"], 3);
    assert!(report.get("skipped_files").is_none(), "{report}");
    // It takes precedence over skipping.
    let report = json(&["--partial-unparsed", "--skip-unparsed"]);
    assert_eq!(names(&report), ["a.cs:Good", "a.cs:AlsoGood", "b.cs:F"]);
    let report = json(&["--skip-unparsed"]);
    assert_eq!(names(&report), ["b.cs:F"]);
    assert!(report.get("partial_files").is_none(), "{report}");
    // From the config, and turned off again from the command line.
    fs::write(
        root.join("dotnet-crap.json"),
        r#"{"version":1,"partial_unparsed":true}"#,
    )
    .unwrap();
    assert_eq!(json(&[])["partial_files"][0]["unscored"], 3);
    let out = run(root, &["--define", "X", "--no-partial-unparsed"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    // Text and SARIF name the file and the unscored count.
    let out = run(root, &["--define", "X"]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("partially scored 1 unparsed file(s):\n  a.cs: invalid C# syntax in a.cs; 3 callable(s) not scored\n"), "{text}");
    let out = run(root, &["--define", "X", "--format", "sarif"]);
    let sarif: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let notes = &sarif["runs"][0]["invocations"][0]["toolExecutionNotifications"];
    assert_eq!(notes.as_array().unwrap().len(), 1, "{sarif}");
    assert_eq!(
        notes[0]["message"]["text"],
        "invalid C# syntax in a.cs; 3 callable(s) not scored"
    );
}
#[test]
fn skip_coverage_excluded_is_opt_in_and_leaves_other_callables_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // Measured has a covered line 4; its excluded local function and the
    // excluded method have no coverage points, as Coverlet leaves them out.
    let source = "class K {\n\
         int Measured() {\n\
         [ExcludeFromCodeCoverage] int Local(int x) { return x > 0 ? 1 : 2; }\n\
         return Local(1);\n\
         }\n\
         [ExcludeFromCodeCoverage]\n\
         int Glue(int x) { if (x > 0) return 1; if (x < -1) return 2; if (x == 9) return 3; return 0; }\n\
         }\n";
    fs::write(root.join("k.cs"), source).unwrap();
    let coverage = root.join("coverage.json");
    fs::write(
        &coverage,
        format!(
            r#"{{"version":1,"files":{{"k.cs":{{"sha256":"{}","lines":{{"4":1}}}}}}}}"#,
            hex::encode(Sha256::digest(source.as_bytes()))
        ),
    )
    .unwrap();
    let gate = |args: &[&str]| -> (Option<i32>, serde_json::Value) {
        let mut all = vec!["--format", "json", "--coverage", coverage.to_str().unwrap()];
        all.extend_from_slice(&["--require-coverage", "--fail-on-score", "--fail-on-empty"]);
        all.extend_from_slice(args);
        let out = run(root, &all);
        let report = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"));
        (out.status.code(), report)
    };
    // By default the attribute changes nothing.
    let (code, before) = gate(&[]);
    assert_eq!(code, Some(1));
    assert_eq!(before["functions"].as_array().unwrap().len(), 3);
    assert!(before.get("coverage_excluded").is_none(), "{before}");
    // With the option neither excluded callable fails a policy, and the one
    // that stays keeps its record.
    let (code, after) = gate(&["--skip-coverage-excluded"]);
    assert_eq!(code, Some(0), "{after}");
    assert_eq!(after["coverage_excluded"], 2);
    assert_eq!(after["coverage_complete"], true);
    assert_eq!(after["functions"].as_array().unwrap().len(), 1);
    assert_eq!(after["functions"][0], before["functions"][0]);
    assert_eq!(after["functions"][0]["name"], "Measured");
    // From the config, and turned off again from the command line.
    fs::write(
        root.join("dotnet-crap.json"),
        r#"{"$schema":"./no-such-schema.json","version":1,"skip_coverage_excluded":true}"#,
    )
    .unwrap();
    assert_eq!(gate(&[]), (Some(0), after));
    assert_eq!(gate(&["--no-skip-coverage-excluded"]), (Some(1), before));
    // The readable formats say how many callables were left out.
    for (format, expected) in [
        (
            "text",
            "left out 2 callable(s) marked [ExcludeFromCodeCoverage]\n",
        ),
        ("xml", "  <coverage-excluded callables=\"2\"/>\n"),
        (
            "html",
            "<p>Left out 2 callable(s) marked <code>[ExcludeFromCodeCoverage]</code>.</p>\n",
        ),
    ] {
        let with = String::from_utf8(run(root, &["--format", format]).stdout).unwrap();
        assert!(with.contains(expected), "{with}");
        let without = run(root, &["--format", format, "--no-skip-coverage-excluded"]);
        let without = String::from_utf8(without.stdout).unwrap();
        assert!(!without.contains(expected), "{without}");
    }
    // A selection with every callable left out is empty.
    fs::write(
        root.join("k.cs"),
        "[ExcludeFromCodeCoverage] class K { int M() => 1; }",
    )
    .unwrap();
    assert_eq!(run(root, &["--fail-on-empty"]).status.code(), Some(1));
}
#[test]
fn text_view_sorts_filters_and_limits_listing() {
    let dir = tempfile::tempdir().unwrap();
    // Complexities 1, 4 and 2 in scan order; without coverage CRAP is
    // c^2 + c: 2, 20 and 6. Threshold 5 fails B and C.
    let source = "class K {\n\
         int A() { return 0; }\n\
         int B(int x) { if (x > 0) return 1; if (x < -1) return 2; if (x == 9) return 3; return 0; }\n\
         int C(int x) { if (x > 0) return 1; return 0; }\n\
         }\n";
    fs::write(dir.path().join("k.cs"), source).unwrap();
    let names = |args: &[&str]| -> (Vec<String>, String) {
        let mut all = vec!["--threshold", "5", "--fail-on-score"];
        all.extend_from_slice(args);
        let out = run(dir.path(), &all);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let text = String::from_utf8(out.stdout).unwrap();
        let listed = text
            .lines()
            .filter(|l| l.contains("CRAP="))
            .map(|l| l.split_whitespace().nth(1).unwrap().to_owned())
            .collect();
        (listed, text)
    };
    let (listed, text) = names(&[]);
    assert_eq!(listed, ["A", "B", "C"]);
    assert!(!text.contains("showing"));
    let (listed, _) = names(&["--sort", "crap"]);
    assert_eq!(listed, ["B", "C", "A"]);
    let (listed, text) = names(&["--failing-only"]);
    assert_eq!(listed, ["B", "C"]);
    assert!(text.contains("showing 2 of 3 callables (2 above threshold 5)"));
    // --top alone lists the highest scores first.
    let (listed, text) = names(&["--top", "1"]);
    assert_eq!(listed, ["B"]);
    assert!(text.contains("showing 1 of 3 callables"));
    let (listed, _) = names(&["--top", "2", "--sort", "location"]);
    assert_eq!(listed, ["A", "B"]);
    // View flags never change the policy: the exit stays 1 even when the
    // failing callables are not listed.
    let (listed, _) = names(&["--top", "1", "--sort", "location"]);
    assert_eq!(listed, ["A"]);
    for bad in [
        &["--top", "0"][..],
        &["--format", "sarif", "--sort", "location"],
    ] {
        let out = run(dir.path(), bad);
        assert_eq!(out.status.code(), Some(2), "{bad:?}");
    }
}
/// Run git in `dir` with a fixed identity, panicking on failure.
fn git(dir: &std::path::Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}
fn scored_files(output: &std::process::Output) -> Vec<String> {
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let mut files: Vec<String> = report["functions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["file"].as_str().unwrap().to_owned())
        .collect();
    files.dedup();
    files
}
#[test]
fn changed_since_scores_only_files_changed_from_the_merge_base() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // Each file has one callable with complexity 4 (CRAP 20 without coverage).
    let body = |name: &str| {
        format!("class {name} {{\n int F(int x) {{ if (x > 0) return 1; if (x < -1) return 2; if (x == 9) return 3; return 0; }}\n}}\n")
    };
    for name in ["A", "B", "D"] {
        fs::write(root.join(format!("{name}.cs")), body(name)).unwrap();
    }
    fs::write(root.join(".gitignore"), "Ignored.cs\n").unwrap();
    git(root, &["init", "-q"]);
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "base"]);
    let baseline = root.join("baseline.json");
    let written = run(root, &["--write-baseline", baseline.to_str().unwrap()]);
    assert_eq!(written.status.code(), Some(0), "{written:?}");
    git(root, &["checkout", "-q", "-b", "topic"]);
    // Committed, unstaged and untracked changes all count; deletions and
    // ignored files do not.
    fs::write(root.join("B.cs"), body("B") + "// edited\n").unwrap();
    git(root, &["commit", "-q", "-am", "edit B"]);
    fs::write(root.join("A.cs"), body("A") + "// unstaged\n").unwrap();
    fs::write(root.join("C.cs"), body("C")).unwrap();
    fs::write(root.join("Ignored.cs"), body("Ignored")).unwrap();
    fs::remove_file(root.join("D.cs")).unwrap();
    let out = run(
        root,
        &[
            "--changed-since",
            "main",
            "--format",
            "json",
            "--fail-on-score",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(scored_files(&out), ["A.cs", "B.cs", "C.cs"]);
    // Selection still applies to the changed files.
    let out = run(
        root,
        &[
            "--changed-since",
            "main",
            "--format",
            "json",
            "--exclude",
            "C.cs",
        ],
    );
    assert_eq!(scored_files(&out), ["A.cs", "B.cs"]);
    // With a baseline, unchanged files' entries are out of scope rather than
    // resolved; D.cs was deleted, so its entry is resolved.
    let out = run(
        root,
        &[
            "--changed-since",
            "main",
            "--format",
            "json",
            "--baseline",
            baseline.to_str().unwrap(),
            "--exclude",
            "A.cs",
        ],
    );
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["baseline"]["unchanged"], 1, "{report}");
    assert_eq!(report["baseline"]["new"], 1, "{report}");
    assert_eq!(report["baseline"]["resolved"], 1, "{report}");
    // Nothing changed since HEAD in a clean tree: an empty scan.
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "rest"]);
    let out = run(root, &["--changed-since", "HEAD", "--format", "json"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(scored_files(&out).is_empty());
    for (bad, message) in [
        (&["--changed-since", "no-such-rev"][..], "merge-base"),
        (&["--changed-since=--all"], "needs a revision"),
        (&["--changed-since="], "needs a revision"),
        (
            &["--changed-since", "main", "--write-baseline", "x.json"],
            "cannot be combined",
        ),
    ] {
        let out = run(root, bad);
        assert_eq!(out.status.code(), Some(2), "{bad:?}: {out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(message), "{bad:?}: {stderr}");
        assert!(!stderr.contains("shallow"), "{bad:?}: {stderr}");
    }
    // A shallow clone that lacks the merge base explains how to fix it.
    let clones = tempfile::tempdir().unwrap();
    // file:///C:/… on Windows, file:///tmp/… elsewhere; a plain path would
    // ignore --depth.
    let path = root.to_str().unwrap().replace('\\', "/");
    let url = format!("file:///{}", path.trim_start_matches('/'));
    git(
        clones.path(),
        &["clone", "-q", "--depth", "1", &url, "shallow"],
    );
    let out = run(&clones.path().join("shallow"), &["--changed-since", "main"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("shallow clone"),
        "{out:?}"
    );
    // Outside a repository it is an input error.
    let plain = tempfile::tempdir().unwrap();
    fs::write(plain.path().join("A.cs"), body("A")).unwrap();
    let out = run(plain.path(), &["--changed-since", "main"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
}

#[cfg(unix)]
#[test]
fn named_paths_that_are_not_regular_files_are_skipped() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.cs"), "class C { int F() => 1; }").unwrap();
    mkfifo(&dir.path().join("x.cs"));
    // Reading the FIFO would block, so a regression fails here instead of hanging.
    let output = run_within_deadline(dir.path(), &["x.cs", "a.cs", "--format", "json"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(scored_files(&output), ["a.cs"]);
}

/// Every destination that publication refuses, and can be known before the scan.
#[test]
fn refused_destinations_fail_before_any_output_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = "class C { int F() => 1; }";
    fs::write(root.join("a.cs"), source).unwrap();
    fs::create_dir(root.join("folder")).unwrap();
    let path = |name: &str| root.join(name).to_str().unwrap().to_owned();
    let hash = hex::encode(Sha256::digest(source.as_bytes()));
    let coverage =
        format!(r#"{{"version":1,"files":{{"a.cs":{{"sha256":"{hash}","lines":{{"1":1}}}}}}}}"#);
    fs::write(root.join("cov.json"), &coverage).unwrap();
    let written = run(root, &["--write-baseline", &path("base.json")]);
    assert!(written.status.success(), "{written:?}");
    let baseline = fs::read(root.join("base.json")).unwrap();
    let (cov, out) = (path("cov.json"), path("out.json"));
    let refuse = |extra: &[&str], message: &str| {
        let args = [&["--coverage", &cov, "--output", &out][..], extra].concat();
        let output = run(root, &args);
        assert_eq!(output.status.code(), Some(2), "{extra:?}: {output:?}");
        let error = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(error.contains(message), "{extra:?}: {error}");
        assert!(!root.join("out.json").exists(), "{extra:?}");
        assert!(output.stdout.is_empty(), "{extra:?}");
    };
    let report = |name: &str| format!("json={}", path(name));
    refuse(
        &["--report", &report("cov.json")],
        "--report aliases an input",
    );
    refuse(
        &[
            "--baseline",
            &path("base.json"),
            "--report",
            &report("base.json"),
        ],
        "--report aliases an input",
    );
    refuse(&["--report", &report("folder")], "cannot be a directory");
    refuse(&["--write-baseline", &path("base.json")], "already exists");
    refuse(
        &[
            "--write-baseline",
            &path("cov.json"),
            "--overwrite-baseline",
        ],
        "--write-baseline aliases an input",
    );
    // A configured baseline is an input as well.
    fs::write(
        root.join("dotnet-crap.json"),
        r#"{"version":1,"baseline":"base.json"}"#,
    )
    .unwrap();
    refuse(&["--report", &report("base.json")], "aliases an input");
    // A hard link to a source, also one that is not selected.
    fs::create_dir(root.join("obj")).unwrap();
    fs::write(root.join("obj/b.cs"), source).unwrap();
    fs::hard_link(root.join("obj/b.cs"), root.join("link.json")).unwrap();
    // PRoot may emulate a hard link with a symbolic one, refused as such.
    let linked = fs::symlink_metadata(root.join("link.json")).unwrap();
    let message = if linked.file_type().is_symlink() {
        "cannot be a symbolic link"
    } else {
        "aliases C# source"
    };
    refuse(&["--report", &report("link.json")], message);
    // With standard output instead of --output, nothing is printed either.
    let output = run(root, &["--report", &report("missing/r.json")]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert_eq!(fs::read_to_string(root.join("cov.json")).unwrap(), coverage);
    assert_eq!(fs::read(root.join("base.json")).unwrap(), baseline);
    // Replacing an ordinary existing report still works.
    fs::write(root.join("old.json"), "old").unwrap();
    let output = run(root, &["--output", &out, "--report", &report("old.json")]);
    assert!(output.status.success(), "{output:?}");
    assert_ne!(fs::read(root.join("old.json")).unwrap(), b"old");
}

/// The config the run loads, and the root's `dotnet-crap.json` even when the run
/// does not load it, are never replaced by an output.
#[test]
fn config_files_are_never_replaced_by_an_output() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a.cs"), "class C { int F() => 1; }").unwrap();
    let config = r#"{"version":1,"threshold":7}"#;
    fs::write(root.join("dotnet-crap.json"), config).unwrap();
    fs::write(root.join("other.json"), config).unwrap();
    fs::hard_link(root.join("dotnet-crap.json"), root.join("link.json")).unwrap();
    let path = |name: &str| root.join(name).to_str().unwrap().to_owned();
    let other = path("other.json");
    let refuse = |selection: &[&str], name: &str, message: &str| {
        let target = path(name);
        let report = format!("json={target}");
        let first = path("first.json");
        for (flag, output) in [
            ("--output", &["--output", &target][..]),
            ("--report", &["--output", &first, "--report", &report]),
            (
                "--write-baseline",
                &["--output", &first, "--write-baseline", &target],
            ),
            (
                "--write-baseline",
                &[
                    "--output",
                    &first,
                    "--write-baseline",
                    &target,
                    "--overwrite-baseline",
                ],
            ),
        ] {
            let result = run(root, &[selection, output].concat());
            let case = format!("{selection:?} {output:?}: {result:?}");
            assert_eq!(result.status.code(), Some(2), "{case}");
            let error = String::from_utf8_lossy(&result.stderr);
            assert!(error.contains(&format!("{flag} {message}")), "{case}");
            assert!(result.stdout.is_empty(), "{case}");
            assert!(!root.join("first.json").exists(), "{case}");
            for file in ["dotnet-crap.json", "other.json", "link.json"] {
                assert_eq!(fs::read_to_string(root.join(file)).unwrap(), config);
            }
        }
    };
    let root_config = "aliases the config file";
    refuse(&[], "dotnet-crap.json", root_config);
    refuse(&["--no-config"], "dotnet-crap.json", root_config);
    refuse(&["--config", &other], "dotnet-crap.json", root_config);
    refuse(&["--config", &other], "other.json", "aliases an input");
    // PRoot may emulate a hard link with a symbolic one, refused as such.
    let linked = fs::symlink_metadata(root.join("link.json")).unwrap();
    let message = if linked.file_type().is_symlink() {
        "cannot be a symbolic link"
    } else {
        root_config
    };
    refuse(&[], "link.json", message);
    // A JSON file that is no config of this run is an ordinary output.
    let output = run(root, &["--output", &other, "--format", "json"]);
    assert!(output.status.success(), "{output:?}");
    assert_ne!(fs::read_to_string(&other).unwrap(), config);
}

/// Run a scan that must not block, and fail instead of hanging if it does.
#[cfg(unix)]
fn run_within_deadline(root: &std::path::Path, args: &[&str]) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_dotnet-crap"))
        .arg("--root")
        .arg(root)
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("the scan did not finish: {args:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

#[cfg(unix)]
fn mkfifo(path: &std::path::Path) {
    assert!(Command::new("mkfifo").arg(path).status().unwrap().success());
}

#[test]
fn the_note_on_ignored_folders_considers_changed_files_only() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("gen")).unwrap();
    fs::write(root.join("gen/a.cs"), "class C { int F() => 1; }").unwrap();
    git(root, &["init", "-q"]);
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "base"]);
    fs::write(root.join(".gitignore"), "gen/*\n").unwrap();
    let args = ["gen", "--changed-since", "HEAD"];
    let unchanged = run(root, &args);
    assert!(unchanged.status.success(), "{unchanged:?}");
    assert!(unchanged.stderr.is_empty(), "{unchanged:?}");
    fs::write(root.join("gen/a.cs"), "class C { int F() => 2; }").unwrap();
    let changed = run(root, &args);
    assert!(
        String::from_utf8_lossy(&changed.stderr).contains("--no-ignore"),
        "{changed:?}"
    );
}

#[cfg(unix)]
#[test]
fn an_ignore_file_that_is_a_pipe_does_not_block_a_named_ignored_folder() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("gen")).unwrap();
    fs::write(dir.path().join("gen/a.cs"), "class C { int F() => 1; }").unwrap();
    fs::write(dir.path().join(".gitignore"), "gen/\n").unwrap();
    mkfifo(&dir.path().join("gen/.gitignore"));
    let output = run_within_deadline(dir.path(), &["gen", "--format", "json"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(scored_files(&output), ["gen/a.cs"]);
}

#[cfg(unix)]
#[test]
fn destinations_that_are_not_regular_files_are_refused_without_opening_them() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.cs"), "class C { int F() => 1; }").unwrap();
    let path = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    mkfifo(&dir.path().join("one"));
    mkfifo(&dir.path().join("two"));
    for args in [
        &["--output", &path("one")][..],
        &[
            "--output",
            &path("one"),
            "--report",
            &format!("json={}", path("two")),
        ],
    ] {
        let output = run_within_deadline(dir.path(), args);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("regular file"));
    }
}

/// The checks before the scan must not consume a coverage input that can be
/// read only once.
#[cfg(unix)]
#[test]
fn coverage_from_a_pipe_is_read_only_by_the_scan() {
    let dir = tempfile::tempdir().unwrap();
    let source = "class C { int F() => 1; }";
    fs::write(dir.path().join("a.cs"), source).unwrap();
    let hash = hex::encode(Sha256::digest(source.as_bytes()));
    let pipe = dir.path().join("coverage.fifo");
    mkfifo(&pipe);
    let out = dir.path().join("out.txt");
    fs::write(&out, "old").unwrap();
    let mut writer = Command::new("sh")
        .args(["-c", r#"printf '%s' "$1" > "$2""#, "writer"])
        .arg(format!(
            r#"{{"version":1,"files":{{"a.cs":{{"sha256":"{hash}","lines":{{"1":1}}}}}}}}"#
        ))
        .arg(&pipe)
        .spawn()
        .unwrap();
    let args = [
        "--coverage",
        pipe.to_str().unwrap(),
        "--output",
        out.to_str().unwrap(),
    ];
    let output = std::panic::catch_unwind(|| run_within_deadline(dir.path(), &args));
    let _ = writer.kill();
    writer.wait().unwrap();
    let output = output.unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(fs::read_to_string(out).unwrap().contains("coverage=100.0%"));
}

/// Input errors keep their own messages when a destination already exists.
#[test]
fn unreadable_inputs_are_reported_as_such_with_an_existing_output() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.cs"), "class C { int F() => 1; }").unwrap();
    let out = dir.path().join("out.json");
    fs::write(&out, "old").unwrap();
    let out = out.to_str().unwrap();
    let error = |root: &std::path::Path, args: &[&str]| {
        let output = run(root, &[&["--output", out], args].concat());
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        String::from_utf8_lossy(&output.stderr).into_owned()
    };
    let missing = error(dir.path(), &["--coverage", "/no/such/coverage.json"]);
    assert!(missing.contains("reading coverage"), "{missing}");
    let root = error(&dir.path().join("nowhere"), &[]);
    assert!(root.contains("invalid root"), "{root}");
}

#[test]
fn outputs_that_differ_only_in_letter_case_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.cs"), "class C { int F() => 1; }").unwrap();
    let path = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    let (lower, upper) = (path("crap.json"), path("CRAP.json"));
    let report = |path: &str| format!("json={path}");
    let refused = |args: &[&str]| {
        let output = run(dir.path(), args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        let message = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(message.contains("name the same file"), "{message}");
    };
    refused(&["--output", &lower, "--report", &report(&upper)]);
    refused(&["--report", &report(&lower), "--report", &report(&upper)]);
    refused(&["--output", &lower, "--write-baseline", &upper]);
    refused(&["--write-baseline", &lower, "--report", &report(&upper)]);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    // One output may use any capitals, also beside another name.
    let other = path("other.json");
    let output = run(
        dir.path(),
        &["--output", &upper, "--report", &report(&other)],
    );
    assert!(output.status.success(), "{output:?}");
    assert!(fs::read_dir(dir.path())
        .unwrap()
        .any(|entry| entry.unwrap().file_name() == "CRAP.json"));
}

#[cfg(unix)]
#[test]
fn deep_walk_respects_a_small_file_descriptor_limit() {
    let dir = tempfile::tempdir().unwrap();
    let leaf = dir.path().join("d/".repeat(64));
    fs::create_dir_all(&leaf).unwrap();
    fs::write(leaf.join("a.cs"), "class C { int F() => 5; }").unwrap();
    // An existing output exercises the alias check's second directory walk.
    let report = dir.path().join("report.txt");
    fs::write(&report, "").unwrap();
    let result = Command::new("sh")
        .args(["-c", r#"ulimit -n 40 && exec "$@""#, "scan"])
        .arg(env!("CARGO_BIN_EXE_dotnet-crap"))
        .arg("--root")
        .arg(dir.path())
        .args(["--no-ignore", "--fail-on-empty", "--output"])
        .arg(&report)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!(fs::read_to_string(report).unwrap().contains("a.cs"));
}

#[test]
fn directive_text_in_a_comment_does_not_hide_missing_coverage() {
    let dir = tempfile::tempdir().unwrap();
    let coverage = dir.path().join("cov.json");
    // Line 5 has a point and line 12 has none. The second comment is in a
    // branch that the grammar reads only on a later pass.
    for (first, second) in [
        ("ordinary", "ordinary"),
        ("#line 100", "ordinary"),
        ("#if FOO", "ordinary"),
        ("#endif", "ordinary"),
        ("ordinary", "#line 100"),
    ] {
        let source = format!("/*\n{first}\n*/\nclass C {{ int F(int x) {{\n x++;\n#if A\n#else\n/*\n{second}\n*/\n#endif\n return x;\n}} }}\n");
        fs::write(dir.path().join("a.cs"), &source).unwrap();
        let hash = hex::encode(Sha256::digest(&source));
        fs::write(
            &coverage,
            format!(
                r#"{{"version":1,"files":{{"a.cs":{{"sha256":"{hash}","lines":{{"5":1}}}}}}}}"#
            ),
        )
        .unwrap();
        let args = [
            "--coverage",
            coverage.to_str().unwrap(),
            "--require-coverage",
            "--format",
            "json",
        ];
        let output = run(dir.path(), &args);
        assert_eq!(output.status.code(), Some(1), "{source}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            report["functions"][0]["unevidenced_lines"],
            serde_json::json!([12])
        );
        assert_eq!(report["functions"][0]["coverage"], 0.5);
    }
}
