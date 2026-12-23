use dotnet_crap::{
    collector::{collect, CollectOptions},
    scan, ScanOptions,
};
use serde_json::Value;
use std::{ffi::OsString, fs};

/// Create a real source tree and direct argv so collection tests exercise filesystem boundaries.
fn fixture(script: &str) -> (tempfile::TempDir, CollectOptions) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("C.cs"),
        "class C {\n int F(int n) {\n if(n > 0) return 1;\n return 0;\n }\n}\n",
    )
    .unwrap();
    let options = CollectOptions {
        root: dir.path().to_owned(),
        paths: vec![],
        timeout: std::time::Duration::from_secs(60),
        jobs: None,
        defines: Vec::new(),
        skip_unparsed: false,
        respect_ignore_files: true,
        include: Vec::new(),
        exclude: Vec::new(),
        output: dir.path().join("native.json"),
        expected_reports: 1,
        command: ["python3", "-c", script, "{results}"]
            .into_iter()
            .map(OsString::from)
            .collect(),
        reports_dir: None,
    };
    (dir, options)
}
const REPORT: &str = r#"import pathlib,sys
p=pathlib.Path(sys.argv[1]); assert p.is_dir() and not list(p.iterdir())
(p/'run').mkdir()
(p/'run'/'coverage.cobertura.xml').write_text('<coverage><sources/><packages><package><classes><class filename="C.cs"><lines><line number="3" hits="1"/><line number="4" hits="0"/></lines></class></classes></package></packages></coverage>')
"#;

#[test]
fn collect_cli_applies_selection_flags_to_published_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("Scope")).unwrap();
    fs::write(root.join(".gitignore"), "Scope/Ignored.cs\n").unwrap();
    for file in ["Scope/Ignored.cs", "Scope/Excluded.cs", "Outside.cs"] {
        fs::write(root.join(file), "class C { void M() {} }\n").unwrap();
    }
    fs::write(root.join("Scope/Broken.cs"), "class Broken { void M( }\n").unwrap();
    let report = r#"import pathlib,sys
files=['Scope/Ignored.cs','Scope/Excluded.cs','Scope/Broken.cs','Outside.cs']
classes=''.join(f'<class filename="{name}"><lines><line number="1" hits="1"/></lines></class>' for name in files)
pathlib.Path(sys.argv[1], 'coverage.cobertura.xml').write_text(f'<coverage><packages><package><classes>{classes}</classes></package></packages></coverage>')
"#;
    let native = root.join("native.json");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dotnet-crap"))
        .args(["collect", "--root"])
        .arg(root)
        .arg("--output")
        .arg(&native)
        .args([
            "--expected-reports",
            "1",
            "--skip-unparsed",
            "--no-ignore",
            "--include",
            "Scope/**",
            "--exclude",
            "Scope/Excluded.cs",
            "--",
            "python3",
            "-c",
            report,
            "{results}",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let evidence: Value = serde_json::from_slice(&fs::read(native).unwrap()).unwrap();
    let files = evidence["files"].as_object().unwrap();
    assert_eq!(files.len(), 2, "{files:?}");
    for file in ["Scope/Broken.cs", "Scope/Ignored.cs"] {
        assert_eq!(files[file]["lines"], serde_json::json!({"1":1}));
    }
}

#[test]
fn invalid_destination_filename_is_rejected_before_running_the_command() {
    let (dir, mut options) = fixture("import pathlib; pathlib.Path('executed').touch()");
    options.output = dir.path().join("invalid\0.json");

    assert_eq!(
        collect(&options).unwrap_err().kind(),
        dotnet_crap::ErrorKind::Output
    );
    assert!(!dir.path().join("executed").exists());
}

#[test]
/// CC 2 and one of two lines hit independently imply CRAP 2.5 with exact original-byte hashes.
fn fresh_collection_preserves_zero_hits_hashes_and_hand_derived_scores() {
    let (_dir, options) = fixture(REPORT);
    collect(&options).unwrap();
    let native: Value = serde_json::from_slice(&fs::read(&options.output).unwrap()).unwrap();
    assert_eq!(native["version"], 1);
    assert_eq!(
        native["files"]["C.cs"]["lines"],
        serde_json::json!({"3":1,"4":0})
    );
    let source = fs::read(options.root.join("C.cs")).unwrap();
    use sha2::Digest;
    assert_eq!(
        native["files"]["C.cs"]["sha256"],
        hex::encode(sha2::Sha256::digest(source))
    );
    let mut scan_options = ScanOptions {
        root: options.root.clone(),
        paths: options.paths.clone(),
        ..Default::default()
    };
    scan_options.coverage = Some(options.output.clone());
    let result = scan(&scan_options).unwrap();
    let f = &result.report().functions[0];
    // One if -> CC 2; one of two supplied lines hit -> 1/2;
    // CRAP = 2 + 2^2 * (1 - 1/2)^3 = 2.5.
    assert_eq!(f.complexity, 2);
    assert_eq!(f.coverage, Some(0.5));
    assert_eq!(f.crap, 2.5);
    assert!(result.report().coverage_complete);
    let original = fs::read(&options.output).unwrap();
    assert!(collect(&options).is_err()); // never overwrite prior evidence
    assert_eq!(fs::read(&options.output).unwrap(), original);
}

/// Child that writes a Microsoft-style report (no `<sources>`, an absolute
/// `filename`) to the single path argument it is given.
const MICROSOFT_REPORT: &str = r#"import pathlib,sys
target=pathlib.Path(sys.argv[1])
assert target.name == 'coverage.cobertura.xml' and target.parent.is_dir() and not list(target.parent.iterdir())
target.write_text('<coverage><packages><package><classes><class filename="' + str(pathlib.Path('C.cs').resolve()) + '"><methods/><lines><line number="3" hits="1"/><line number="4" hits="0"/></lines></class></classes></package></packages></coverage>')
"#;

#[test]
/// A `{results}/name` argument is substituted, the named report is found, and its absolute filename maps to the selected source.
fn results_prefix_argument_collects_a_microsoft_style_report() {
    let (_dir, mut options) = fixture(MICROSOFT_REPORT);
    options.command[3] = "{results}/coverage.cobertura.xml".into();
    collect(&options).unwrap();
    let native: Value = serde_json::from_slice(&fs::read(&options.output).unwrap()).unwrap();
    assert_eq!(
        native["files"]["C.cs"]["lines"],
        serde_json::json!({"3":1,"4":0})
    );
}

#[test]
/// A report named `<guid>.cobertura.xml`, nested anywhere, is discovered; a bare `coverage.xml` is not.
fn guid_named_reports_are_discovered_and_other_names_are_not() {
    let guid = r#"import pathlib,sys
p=pathlib.Path(sys.argv[1])/'a'/'b'; p.mkdir(parents=True)
(p/'7ed21358-c486-4d24-a28e-ff36363bc18e.cobertura.xml').write_text('<coverage><packages><package><classes><class filename="C.cs"><lines><line number="3" hits="2"/></lines></class></classes></package></packages></coverage>')
(p/'coverage.xml').write_text('not xml')
"#;
    let (_dir, options) = fixture(guid);
    collect(&options).unwrap();
    let native: Value = serde_json::from_slice(&fs::read(&options.output).unwrap()).unwrap();
    assert_eq!(native["files"]["C.cs"]["lines"], serde_json::json!({"3":2}));
}

#[test]
/// Use valid stale XML and actual private paths so accidental stale import or leaked output is observable.
fn failures_leave_no_evidence_and_private_directories_are_removed() {
    for script in [
        "import sys; sys.exit(3)",
        "pass", // stale reports elsewhere never count
        "import pathlib,sys; pathlib.Path(sys.argv[1],'coverage.cobertura.xml').write_text('<bad')",
        "import pathlib,sys; pathlib.Path('C.cs').write_text('class Changed {}')",
    ] {
        let tracked = format!(
            "import pathlib,sys\npathlib.Path('results-path').write_text(sys.argv[1])\n{script}"
        );
        let (_dir, options) = fixture(&tracked);
        fs::write(
            options.root.join("coverage.cobertura.xml"),
            r#"<coverage><packages><package><classes><class filename="C.cs"><lines><line number="3" hits="1"/></lines></class></classes></package></packages></coverage>"#,
        )
        .unwrap();
        assert!(collect(&options).is_err(), "{script}");
        assert!(!options.output.exists());
        let results_path = fs::read_to_string(options.root.join("results-path")).unwrap();
        assert!(!std::path::Path::new(&results_path).exists());
        if script == "pass" {
            let error = collect(&options).unwrap_err();
            assert!(error.to_string().contains("found 0"), "{error:#}");
        }
    }
    let (dir, mut options) = fixture(REPORT);
    options.command[2] = OsString::from(format!(
        "{}\npathlib.Path('results-path').write_text(str(p))\nraise SystemExit(1)",
        REPORT
    ));
    assert!(collect(&options).is_err());
    let private = fs::read_to_string(dir.path().join("results-path")).unwrap();
    assert!(!std::path::Path::new(&private).exists());
}

#[test]
/// A valid report cannot rescue failed tests or source changes after the snapshot.
fn failed_test_with_valid_report_and_changed_source_with_valid_report_do_not_publish() {
    for suffix in [
        "\nraise SystemExit(1)",
        "\npathlib.Path('C.cs').write_text('class Changed {}')",
        "\npathlib.Path('C.cs').unlink()",
    ] {
        let (_dir, mut options) = fixture(REPORT);
        options.command[2] = format!("{REPORT}{suffix}").into();
        assert!(collect(&options).is_err());
        assert!(!options.output.exists());
    }
}

#[test]
/// A side-effect marker proves invalid destinations are rejected before trusted code executes.
fn invalid_commands_inputs_and_destinations_fail_before_execution() {
    for target in ["C.cs", "generated.CS", "existing", "missing/child.json"] {
        let (_dir, mut options) =
            fixture("import pathlib; pathlib.Path('executed').write_text('bad')");
        fs::write(options.root.join("existing"), "keep").unwrap();
        options.output = options.root.join(target);
        assert!(collect(&options).is_err());
        assert!(!options.root.join("executed").exists());
        assert_eq!(
            fs::read_to_string(options.root.join("existing")).unwrap(),
            "keep"
        );
        assert!(fs::read_to_string(options.root.join("C.cs"))
            .unwrap()
            .starts_with("class C"));
    }
    for argv in [
        vec![],
        vec!["python3"],
        vec!["python3", "none"],
        vec!["python3", "{results}", "{results}"],
        vec!["python3", "{results}", "{results}/x.cobertura.xml"],
        vec!["python3", "--out={results}"],
    ] {
        let (_dir, mut options) = fixture(REPORT);
        options.command = argv.into_iter().map(OsString::from).collect();
        assert!(collect(&options).is_err());
        assert!(!options.output.exists());
    }
    // A command that could leave the private directory never starts.
    let (_dir, mut options) = fixture("import pathlib; pathlib.Path('executed').write_text('bad')");
    options.command[3] = "{results}/../escaped.cobertura.xml".into();
    let error = collect(&options).unwrap_err();
    assert!(error.to_string().contains("`..`"), "{error}");
    assert!(!options.root.join("executed").exists());
    let (_dir, mut options) = fixture(REPORT);
    options.timeout = std::time::Duration::ZERO;
    assert!(collect(&options).is_err());
    options.timeout = std::time::Duration::from_secs(60);
    options.paths = vec!["absent.cs".into()];
    assert!(collect(&options).is_err());
    options.paths.clear();
    fs::remove_file(options.root.join("C.cs")).unwrap();
    assert!(collect(&options).is_err());
}

#[cfg(unix)]
#[test]
/// Protect source identities and reject linked reports before publication.
fn rejects_linked_reports_and_existing_source_aliases() {
    use std::os::unix::fs::symlink;
    let (dir, mut options) = fixture("import pathlib,sys; pathlib.Path(sys.argv[1],'coverage.cobertura.xml').symlink_to(pathlib.Path('C.cs').absolute())");
    assert!(collect(&options).is_err());
    assert!(!options.output.exists());
    fs::hard_link(dir.path().join("C.cs"), &options.output).unwrap();
    assert!(collect(&options).is_err());
    fs::remove_file(&options.output).unwrap();
    symlink("not-created", &options.output).unwrap();
    assert!(collect(&options).is_err());
    options.output = dir.path().join("other.json");
    options.command[0] = "no-such-dotnet-crap-test-command".into();
    assert!(collect(&options).is_err());
}

#[test]
/// Collection success is 0 and invalid input is 2, independent of scan policy exits.
fn cli_collect_uses_argv_and_keeps_standard_exit_mapping() {
    let (dir, options) = fixture(REPORT);
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dotnet-crap"))
        .arg("collect")
        .arg("--root")
        .arg(dir.path())
        .arg("--output")
        .arg(&options.output)
        .args(["--path", "C.cs", "--", "python3", "-c", REPORT, "{results}"])
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(options.output.is_file());
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dotnet-crap"))
        .arg("collect")
        .arg("--root")
        .arg(dir.path())
        .arg("--output")
        .arg(&options.output)
        .args(["--", "python3", "-c", REPORT, "{results}"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("must not already exist"));
}

#[test]
/// Exact file-count validation rejects missing reports without inventing project identities.
fn incomplete_or_extra_project_reports_are_errors() {
    for expected in [0, 2] {
        let (_dir, mut options) = fixture(REPORT);
        options.expected_reports = expected;
        assert!(collect(&options).is_err());
        assert!(!options.output.exists());
    }
}

#[cfg(unix)]
#[test]
/// A separate process changes umask safely and verifies atomic owner-only directory creation.
fn private_results_permissions_are_restricted_even_under_permissive_umask() {
    let (dir, options) = fixture(REPORT);
    let script = format!("import stat\n{REPORT}\nassert stat.S_IMODE(p.stat().st_mode) == 0o700, oct(p.stat().st_mode)");
    let output = std::process::Command::new("bash")
        .args(["-c", "umask 000; exec \"$@\"", "private-collector"])
        .arg(env!("CARGO_BIN_EXE_dotnet-crap"))
        .arg("collect")
        .arg("--root")
        .arg(dir.path())
        .arg("--output")
        .arg(&options.output)
        .args(["--", "python3", "-c", &script, "{results}"])
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(options.output.exists());
}

#[cfg(unix)]
#[test]
fn a_trusted_program_can_accept_only_the_results_argument() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, mut options) = fixture(REPORT);
    let runner = dir.path().join("runner");
    fs::write(&runner, format!("#!/usr/bin/env python3\n{REPORT}")).unwrap();
    fs::set_permissions(&runner, fs::Permissions::from_mode(0o700)).unwrap();
    options.command = vec![runner.into_os_string(), "{results}".into()];
    collect(&options).unwrap();
    assert!(options.output.exists());
}

#[test]
/// An invalid unselected source exposes lost selection; ./collect retains ordinary scan behavior.
fn cli_selected_paths_and_reserved_directory_spelling_are_preserved() {
    let (dir, options) = fixture(REPORT);
    fs::write(dir.path().join("Other.cs"), "not valid C sharp {").unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dotnet-crap"))
        .arg("collect")
        .arg("--root")
        .arg(dir.path())
        .arg("--output")
        .arg(&options.output)
        .args(["--path", "C.cs", "--", "python3", "-c", REPORT, "{results}"])
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::create_dir(dir.path().join("collect")).unwrap();
    fs::copy(dir.path().join("C.cs"), dir.path().join("collect/C.cs")).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dotnet-crap"))
        .current_dir(dir.path())
        .args(["./collect", "--threshold", "100", "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["files_scanned"], 1);
}

#[test]
/// Validate the entire report set before any native artifact becomes visible.
fn an_extra_or_malformed_project_report_cannot_publish_partial_evidence() {
    for invalid_second in [false, true] {
        let (_dir, mut options) = fixture(REPORT);
        options.expected_reports = if invalid_second { 2 } else { 1 };
        options.command[2] = format!(
            "{REPORT}\n(p/'second').mkdir()\n(p/'second'/'coverage.cobertura.xml').write_text({})",
            if invalid_second {
                "'<bad'"
            } else {
                "(p/'run'/'coverage.cobertura.xml').read_text()"
            }
        )
        .into();
        assert!(collect(&options).is_err());
        assert!(!options.output.exists());
    }
}

#[test]
/// A stalled immediate child must time out without waiting for its natural exit.
fn deadline_reaps_the_child_and_publishes_nothing() {
    let (dir, mut options) = fixture("import time; time.sleep(30)");
    options.timeout = std::time::Duration::from_millis(50);
    let started = std::time::Instant::now();
    let error = collect(&options).unwrap_err();
    assert!(error.to_string().contains("timed out"), "{error:#}");
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    assert!(!dir.path().join("native.json").exists());
}

#[test]
/// Duplicate hits cannot complete an unrelated callable; the later coverage gate must still fail.
fn duplicate_reports_are_union_evidence_and_do_not_attest_project_completeness() {
    let (_dir, mut options) = fixture(REPORT);
    fs::write(
        options.root.join("Missing.cs"),
        "class Missing { int Unseen() => 0; }",
    )
    .unwrap();
    options.expected_reports = 2;
    options.command[2] = format!("{REPORT}\n(p/'second').mkdir()\n(p/'second'/'coverage.cobertura.xml').write_text((p/'run'/'coverage.cobertura.xml').read_text())").into();
    collect(&options).unwrap();
    let result = scan(&ScanOptions {
        root: options.root.clone(),
        coverage: Some(options.output),
        require_coverage: true,
        ..Default::default()
    })
    .unwrap();
    assert!(!result.report().coverage_complete);
    assert!(result.report().failed);
    assert_eq!(
        result
            .report()
            .functions
            .iter()
            .find(|f| f.name == "Unseen")
            .unwrap()
            .coverage,
        None
    );
}

#[cfg(unix)]
#[test]
fn literal_backslashes_cannot_alias_native_source_paths() {
    for with_collision in [false, true] {
        let (dir, options) = fixture("import pathlib; pathlib.Path('executed').touch()");
        fs::write(dir.path().join(r"A\B.cs"), "class Literal {}\n").unwrap();
        if with_collision {
            fs::create_dir(dir.path().join("A")).unwrap();
            fs::write(dir.path().join("A/B.cs"), "class Nested {}\n").unwrap();
        }
        let error = collect(&options).unwrap_err();
        assert_eq!(error.kind(), dotnet_crap::ErrorKind::Source);
        assert!(error.to_string().contains("unsupported source path"));
        assert!(!dir.path().join("executed").exists());
        assert!(!options.output.exists());
    }
}

#[test]
fn skip_unparsed_snapshots_broken_sources_and_imports_their_coverage() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("C.cs"),
        "class C {\n int F(int n) {\n if(n > 0) return 1;\n return 0;\n }\n}\n",
    )
    .unwrap();
    fs::write(dir.path().join("Bad.cs"), "class Bad { void M( }\n").unwrap();
    let script = r#"import pathlib,sys
p=pathlib.Path(sys.argv[1]); assert p.is_dir() and not list(p.iterdir())
(p/'run').mkdir()
(p/'run'/'coverage.cobertura.xml').write_text('<coverage><sources/><packages><package><classes><class filename="C.cs"><lines><line number="3" hits="1"/><line number="4" hits="0"/></lines></class><class filename="Bad.cs"><lines><line number="1" hits="1"/></lines></class></classes></package></packages></coverage>')
"#;
    let mut options = CollectOptions {
        root: dir.path().to_owned(),
        paths: vec![],
        output: dir.path().join("native.json"),
        command: ["python3", "-c", script, "{results}"]
            .into_iter()
            .map(OsString::from)
            .collect(),
        expected_reports: 1,
        timeout: std::time::Duration::from_secs(60),
        jobs: None,
        defines: Vec::new(),
        skip_unparsed: false,
        respect_ignore_files: true,
        include: Vec::new(),
        exclude: Vec::new(),
        reports_dir: None,
    };
    let error = collect(&options).unwrap_err();
    assert_eq!(error.kind(), dotnet_crap::ErrorKind::Syntax);
    assert!(!options.output.exists());
    options.skip_unparsed = true;
    collect(&options).unwrap();
    let native: Value = serde_json::from_slice(&fs::read(&options.output).unwrap()).unwrap();
    assert_eq!(
        native["files"]["Bad.cs"]["lines"],
        serde_json::json!({"1":1})
    );
    // A later scan treats the skipped file's coverage exactly as that of a
    // selected file with no callables: bound, imported and not gated.
    let result = scan(&ScanOptions {
        root: options.root.clone(),
        coverage: Some(options.output.clone()),
        require_coverage: true,
        skip_unparsed: true,
        ..Default::default()
    })
    .unwrap();
    assert!(result.report().coverage_complete);
    assert!(!result.report().failed);
    assert_eq!(result.report().functions.len(), 1);
    assert_eq!(result.report().functions[0].name, "F");
    assert_eq!(result.report().skipped[0].path, "Bad.cs");
}

#[test]
/// `--jobs` never changes evidence bytes and rejects zero before any work.
fn cli_collect_jobs_keeps_evidence_identical_and_rejects_zero() {
    let (dir, options) = fixture(REPORT);
    for i in 0..6 {
        fs::write(
            dir.path().join(format!("Extra{i}.cs")),
            format!("class Extra{i} {{ int F() {{ return {i}; }} }}\n"),
        )
        .unwrap();
    }
    let collect_with = |jobs: &str, name: &str| {
        let output = dir.path().join(name);
        let status = std::process::Command::new(env!("CARGO_BIN_EXE_dotnet-crap"))
            .arg("collect")
            .arg("--root")
            .arg(dir.path())
            .arg("--output")
            .arg(&output)
            .arg(format!("--jobs={jobs}"))
            .args(["--", "python3", "-c", REPORT, "{results}"])
            .output()
            .unwrap();
        (status, output)
    };
    let (first, one) = collect_with("1", "one.json");
    assert_eq!(
        first.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let (second, four) = collect_with("4", "four.json");
    assert_eq!(second.status.code(), Some(0));
    assert_eq!(fs::read(&one).unwrap(), fs::read(&four).unwrap());
    let (zero, none) = collect_with("0", "zero.json");
    assert_eq!(zero.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&zero.stderr).contains("is not a positive integer"));
    assert!(!none.exists());
    assert!(!options.output.exists());
}

#[test]
/// `exclude` and ignore files remove a file from collection: a syntax-broken
/// source that would fail the snapshot is never selected, so the run succeeds.
fn collect_honors_exclude_and_ignore_files() {
    let (dir, mut options) = fixture(REPORT);
    fs::write(dir.path().join("Bad.cs"), "class Bad { void M( }\n").unwrap();
    assert_eq!(
        collect(&options).unwrap_err().kind(),
        dotnet_crap::ErrorKind::Syntax
    );
    options.exclude = vec!["Bad.cs".to_owned()];
    collect(&options).unwrap();
    fs::remove_file(&options.output).unwrap();
    options.exclude = Vec::new();
    fs::write(dir.path().join(".gitignore"), "Bad.cs\n").unwrap();
    collect(&options).unwrap();
    fs::remove_file(&options.output).unwrap();
    options.respect_ignore_files = false;
    assert_eq!(
        collect(&options).unwrap_err().kind(),
        dotnet_crap::ErrorKind::Syntax
    );
}

#[test]
/// The kept reports are the exact validated bytes at their original relative paths.
fn reports_dir_keeps_the_validated_reports_for_other_tools() {
    let (dir, mut options) = fixture(&format!(
        "{REPORT}pathlib.Path(sys.argv[1], 'run', 'notes.txt').write_text('x')\n"
    ));
    let kept = dir.path().join("reports");
    options.reports_dir = Some(kept.clone());
    collect(&options).unwrap();
    assert!(options.output.is_file());
    let report = fs::read_to_string(kept.join("run/coverage.cobertura.xml")).unwrap();
    let written = REPORT.split("write_text('").nth(1).unwrap();
    assert_eq!(report, written[..written.find("')").unwrap()]);
    let mut names: Vec<_> = walkdir::WalkDir::new(&kept)
        .into_iter()
        .map(|e| e.unwrap().path().strip_prefix(&kept).unwrap().to_owned())
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            std::path::PathBuf::from("run"),
            "run/coverage.cobertura.xml".into()
        ]
    );
}

#[test]
fn existing_reports_dir_is_rejected_before_running_the_command() {
    let (dir, mut options) = fixture("import pathlib; pathlib.Path('executed').touch()");
    let kept = dir.path().join("reports");
    fs::create_dir(&kept).unwrap();
    options.reports_dir = Some(kept.clone());

    assert_eq!(
        collect(&options).unwrap_err().kind(),
        dotnet_crap::ErrorKind::Output
    );
    assert!(!dir.path().join("executed").exists());
    assert_eq!(fs::read_dir(&kept).unwrap().count(), 0);
}

#[test]
fn failed_collection_keeps_no_reports() {
    let (dir, mut options) = fixture(REPORT);
    options.expected_reports = 2;
    let kept = dir.path().join("reports");
    options.reports_dir = Some(kept.clone());

    assert_eq!(
        collect(&options).unwrap_err().kind(),
        dotnet_crap::ErrorKind::Collection
    );
    assert!(!kept.exists());
    assert!(!options.output.exists());
    let leftovers: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .filter(|n| n.to_string_lossy().starts_with(".dotnet-crap-reports-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn collect_cli_keeps_reports_with_reports_dir() {
    let (dir, options) = fixture(REPORT);
    let kept = dir.path().join("reports");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dotnet-crap"))
        .args(["collect", "--root"])
        .arg(&options.root)
        .arg("--output")
        .arg(&options.output)
        .arg("--reports-dir")
        .arg(&kept)
        .arg("--")
        .args(&options.command)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let report = fs::read_to_string(kept.join("run/coverage.cobertura.xml")).unwrap();
    assert!(report.starts_with("<coverage>") && report.ends_with("</coverage>"));
}

#[test]
fn reports_dir_that_names_the_output_is_rejected_before_running_the_command() {
    let (dir, mut options) = fixture("import pathlib; pathlib.Path('executed').touch()");
    options.reports_dir = Some(dir.path().join(".").join("native.json"));

    assert_eq!(
        collect(&options).unwrap_err().kind(),
        dotnet_crap::ErrorKind::Output
    );
    assert!(!dir.path().join("executed").exists());
}

#[test]
fn reports_dir_without_a_parent_is_rejected_before_running_the_command() {
    let (dir, mut options) = fixture("import pathlib; pathlib.Path('executed').touch()");
    options.reports_dir = Some(dir.path().join("missing/reports"));

    assert_eq!(
        collect(&options).unwrap_err().kind(),
        dotnet_crap::ErrorKind::Output
    );
    assert!(!dir.path().join("executed").exists());
}

#[test]
/// A directory created after validation, here by the test command itself, is
/// neither replaced nor merged into, and the staged copies are removed.
fn reports_dir_created_during_collection_is_not_replaced() {
    let (dir, mut options) = fixture(&format!("{REPORT}pathlib.Path('reports').mkdir()\n"));
    let kept = dir.path().join("reports");
    options.reports_dir = Some(kept.clone());

    assert_eq!(
        collect(&options).unwrap_err().kind(),
        dotnet_crap::ErrorKind::Output
    );
    assert_eq!(fs::read_dir(&kept).unwrap().count(), 0);
    assert!(!options.output.exists());
    let leftovers: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .filter(|n| n.to_string_lossy().starts_with(".dotnet-crap-reports-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
/// A selected directory that an ignore file excludes is collected.
fn collect_selects_a_named_ignored_directory() {
    let (_dir, mut options) = fixture(REPORT);
    fs::create_dir_all(options.root.join("gen/api")).unwrap();
    fs::write(
        options.root.join("gen/api/D.cs"),
        "class D { int F() => 1; }",
    )
    .unwrap();
    fs::write(options.root.join(".gitignore"), "gen/\n").unwrap();
    options.paths = vec!["C.cs".into(), "gen/api".into()];
    options.command[2] = REPORT.replace(
        "</classes>",
        r#"<class filename="gen/api/D.cs"><lines><line number="1" hits="2"/></lines></class></classes>"#,
    )
    .into();
    collect(&options).unwrap();
    let native: Value = serde_json::from_slice(&fs::read(&options.output).unwrap()).unwrap();
    assert_eq!(native["files"]["gen/api/D.cs"]["lines"]["1"], 2);
}
