use dotnet_crap::cobertura::{parse_reports, LineEvidence};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// Minimal report fixture with selected source text and real files on disk.
struct Fixture {
    directory: tempfile::TempDir,
    sources: BTreeMap<String, String>,
    reports: Vec<PathBuf>,
    next: usize,
}

impl Fixture {
    fn new() -> Self {
        Self {
            directory: tempfile::tempdir().unwrap(),
            sources: BTreeMap::new(),
            reports: Vec::new(),
            next: 0,
        }
    }

    fn root(&self) -> &Path {
        self.directory.path()
    }

    fn write(&self, relative: &str, text: &str) {
        let path = self.root().join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn source(&mut self, relative: &str, text: &str) {
        self.write(relative, text);
        self.sources.insert(relative.to_owned(), text.to_owned());
    }

    fn unselected(&mut self, relative: &str, text: &str) {
        self.write(relative, text);
    }

    fn report(&mut self, xml: &str) {
        let path = self
            .root()
            .join("reports")
            .join(format!("report-{}.xml", self.next));
        self.next += 1;
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, xml).unwrap();
        self.reports.push(path);
    }

    fn parse(&self) -> dotnet_crap::Result<LineEvidence> {
        parse_reports(self.root(), &self.sources, &self.reports)
    }
}

/// Encode synthetic XML attributes without changing the path spelling under test.
fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Build minimal package structure while leaving path ownership explicit in each test.
fn document(prefixes: &[String], classes: &[String]) -> String {
    let sources = if prefixes.is_empty() {
        String::new()
    } else {
        format!(
            "<sources>{}</sources>",
            prefixes
                .iter()
                .map(|prefix| format!("<source>{}</source>", escape(prefix)))
                .collect::<String>()
        )
    };
    format!(
        "<coverage version=\"1.9\">{sources}<packages><package name=\"Assembly\"><classes>{}</classes></package></packages></coverage>",
        classes.concat()
    )
}

/// Include conflicting method-level hits to prove only class-level records contribute evidence.
fn class(filename: &str, lines: &[(u32, u64)]) -> String {
    let line_xml = lines
        .iter()
        .map(|(number, hits)| format!("<line number=\"{number}\" hits=\"{hits}\"/>"))
        .collect::<String>();
    // Method-level copies must never be treated as additional evidence.
    format!(
        "<class name=\"C\" filename=\"{}\"><methods><method name=\"M\"><lines><line number=\"1\" hits=\"999\"/></lines></method></methods><lines>{line_xml}</lines></class>",
        escape(filename)
    )
}

#[test]
/// Keep zeros and maximum counts independently of class ordering or repeated instrumentation.
fn merges_partial_classes_and_multiple_reports_by_maximum_hits() {
    let mut fixture = Fixture::new();
    fixture.source("src/Gauge.cs", "line1\nline2\nline3\nline4\nline5\n");
    fixture.report(&document(
        &[],
        &[class("src/Gauge.cs", &[(1, 1), (2, 0), (3, 5)])],
    ));
    fixture.report(&document(
        &[],
        &[
            class("src/Gauge.cs", &[(2, 4), (3, 2), (4, 0)]),
            class("src/Gauge.cs", &[(3, 7), (5, 0)]),
        ],
    ));

    let parsed = fixture.parse().unwrap();
    assert_eq!(
        parsed.get("src/Gauge.cs").unwrap(),
        &BTreeMap::from([(1, 1), (2, 4), (3, 7), (4, 0), (5, 0)])
    );
}

#[test]
/// Use distinct literal roots to ensure assembly union retains both source identities.
fn merges_selected_files_from_multiple_assemblies() {
    let mut fixture = Fixture::new();
    fixture.source("Alpha/A.cs", "a\nb\nc\n");
    fixture.source("Beta/B.cs", "a\nb\nc\n");
    let root = fixture.root().display().to_string();
    fixture.report(&document(
        &[format!("{root}/Alpha/")],
        &[class("A.cs", &[(1, 1), (2, 0)])],
    ));
    fixture.report(&document(
        &[format!("{root}/Beta/")],
        &[class("B.cs", &[(2, 3), (3, 0)])],
    ));

    let parsed = fixture.parse().unwrap();
    assert_eq!(
        parsed.get("Alpha/A.cs").unwrap(),
        &BTreeMap::from([(1, 1), (2, 0)])
    );
    assert_eq!(
        parsed.get("Beta/B.cs").unwrap(),
        &BTreeMap::from([(2, 3), (3, 0)])
    );
}

#[test]
/// Equivalent trailing-slash prefixes must not create artificial path ambiguity.
fn literal_source_prefixes_deduplicate_canonical_candidates() {
    let mut fixture = Fixture::new();
    fixture.source("lib/A.cs", "a\nb\nc\n");
    let root = fixture.root().display().to_string();
    fixture.report(&document(
        &[format!("{root}/lib"), format!("{root}/lib/")],
        &[class("A.cs", &[(1, 1)])],
    ));

    let parsed = fixture.parse().unwrap();
    assert_eq!(parsed.get("lib/A.cs").unwrap(), &BTreeMap::from([(1, 1)]));
}

#[cfg(unix)]
#[test]
/// Coverlet may use / as a source prefix; containment applies to the resolved file.
fn accepts_a_source_prefix_outside_the_root_only_for_a_contained_file() {
    let mut fixture = Fixture::new();
    fixture.source("B.cs", "a\nb\n");
    let relative_to_slash = fixture
        .root()
        .strip_prefix("/")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    fixture.report(&document(
        &["/".to_owned()],
        &[class(&format!("{relative_to_slash}/B.cs"), &[(2, 1)])],
    ));

    let parsed = fixture.parse().unwrap();
    assert_eq!(parsed.get("B.cs").unwrap(), &BTreeMap::from([(2, 1)]));
}

#[test]
/// A real unselected namesake must never lend hits to a selected file.
fn unselected_root_files_are_ignored_without_basename_guessing() {
    let mut fixture = Fixture::new();
    fixture.source("src/A.cs", "a\nb\n");
    fixture.unselected("other/A.cs", "a\nb\n");
    let root = fixture.root().display().to_string();
    fixture.report(&document(
        &[format!("{root}/other/")],
        &[class("A.cs", &[(1, 1)])],
    ));

    assert!(fixture.parse().unwrap().is_empty());
}

#[test]
fn selected_prefix_wins_over_an_unselected_root_namesake() {
    let mut fixture = Fixture::new();
    fixture.source("lib/A.cs", "a\nb\n");
    fixture.unselected("A.cs", "x\ny\n");
    fixture.report(&document(&["lib".into()], &[class("A.cs", &[(2, 3)])]));

    assert_eq!(
        fixture.parse().unwrap(),
        BTreeMap::from([("lib/A.cs".into(), BTreeMap::from([(2, 3)]))])
    );
}

#[test]
fn missing_prefix_falls_back_to_an_existing_unselected_root_file() {
    let mut fixture = Fixture::new();
    fixture.source("lib/A.cs", "a\nb\n");
    fixture.unselected("B.cs", "x\ny\n");
    fixture.report(&document(
        &["missing".into(), "lib".into()],
        &[class("A.cs", &[(2, 3)]), class("B.cs", &[(1, 9)])],
    ));

    assert_eq!(
        fixture.parse().unwrap(),
        BTreeMap::from([("lib/A.cs".into(), BTreeMap::from([(2, 3)]))])
    );
}

#[test]
/// Retain exact root-relative identities without searching the tree by suffix.
fn root_fallback_handles_an_exact_relative_file_when_prefixes_miss() {
    let mut fixture = Fixture::new();
    fixture.source("src/A.cs", "a\nb\n");
    fixture.unselected("other/A.cs", "a\nb\n");
    let root = fixture.root().display().to_string();
    fixture.report(&document(
        &[format!("{root}/missing/")],
        &[class("src/A.cs", &[(1, 1)])],
    ));

    assert_eq!(
        fixture.parse().unwrap().get("src/A.cs").unwrap(),
        &BTreeMap::from([(1, 1)])
    );
}

#[test]
/// A missing filename must not silently resolve to a similarly named selected file.
fn unknown_relative_filename_is_not_suffix_matched() {
    let mut fixture = Fixture::new();
    fixture.source("src/A.cs", "a\nb\n");
    fixture.report(&document(&[], &[class("A.cs", &[(1, 1)])]));

    let error = format!("{:#}", fixture.parse().unwrap_err());
    assert!(error.contains("does not resolve"), "{error}");
}

#[cfg(unix)]
#[test]
fn a_file_in_place_of_a_source_directory_is_an_io_error() {
    let mut fixture = Fixture::new();
    fixture.source("src/A.cs", "a\nb\n");
    fs::remove_file(fixture.root().join("src/A.cs")).unwrap();
    fs::remove_dir(fixture.root().join("src")).unwrap();
    fixture.unselected("src", "no longer a directory");
    fixture.report(&document(&[], &[class("src/A.cs", &[(1, 1)])]));

    assert_eq!(
        fixture.parse().unwrap_err().kind(),
        dotnet_crap::ErrorKind::Io
    );
}

#[test]
/// Two real prefix candidates require an error rather than arbitrary ownership.
fn ambiguous_exact_candidates_are_rejected() {
    let mut fixture = Fixture::new();
    fixture.source("one/A.cs", "a\nb\n");
    fixture.source("two/A.cs", "a\nb\n");
    let root = fixture.root().display().to_string();
    fixture.report(&document(
        &[format!("{root}/one/"), format!("{root}/two/")],
        &[class("A.cs", &[(1, 1)])],
    ));

    let error = format!("{:#}", fixture.parse().unwrap_err());
    assert!(error.contains("ambiguous"), "{error}");
}

#[test]
/// Exercise host-native absolute identities separately from foreign-root rejection.
fn absolute_paths_and_backslash_separators_resolve_exactly() {
    let mut fixture = Fixture::new();
    fixture.source("src/A.cs", "a\nb\nc\n");
    let absolute = fixture.root().join("src/A.cs").display().to_string();
    fixture.report(&document(&[], &[class(&absolute, &[(1, 1)])]));
    fixture.report(&document(&[], &[class("src\\A.cs", &[(2, 0)])]));

    let parsed = fixture.parse().unwrap();
    assert_eq!(
        parsed.get("src/A.cs").unwrap(),
        &BTreeMap::from([(1, 1), (2, 0)])
    );
}

#[cfg(unix)]
#[test]
fn canonical_unselected_backslash_path_does_not_match_a_selected_file() {
    let mut fixture = Fixture::new();
    fixture.source("src/A.cs", "a\nb\n");
    fixture.unselected(r"src\A.cs", "x\ny\n");
    std::os::unix::fs::symlink(r"src\A.cs", fixture.root().join("alias.cs")).unwrap();
    fixture.report(&document(
        &[],
        &[class("alias.cs", &[(1, 9)]), class("src/A.cs", &[(1, 2)])],
    ));

    assert_eq!(
        fixture.parse().unwrap(),
        BTreeMap::from([("src/A.cs".to_owned(), BTreeMap::from([(1, 2)]))])
    );
}

#[test]
/// Real reports name files outside the repository, such as the
/// AutoGeneratedProgram.cs that Microsoft.NET.Test.Sdk compiles from the NuGet
/// package cache. Such a file can never be a selected source, so it is ignored
/// and the in-root evidence in the same report is kept.
fn absolute_files_outside_the_root_are_ignored() {
    let outside = tempfile::tempdir().unwrap();
    let outside_file = outside.path().join("AutoGeneratedProgram.cs");
    fs::write(&outside_file, "a\nb\n").unwrap();
    let mut fixture = Fixture::new();
    fixture.source("A.cs", "a\nb\n");
    let inside = fixture.root().join("A.cs").display().to_string();
    fixture.report(&document(
        &[],
        &[
            class(&outside_file.display().to_string(), &[(1, 1)]),
            class(&inside, &[(2, 3)]),
        ],
    ));

    let parsed = fixture.parse().unwrap();
    assert_eq!(parsed.len(), 1, "{parsed:?}");
    assert_eq!(parsed.get("A.cs").unwrap(), &BTreeMap::from([(2, 3)]));
}

#[test]
/// Coverlet names the test SDK's generated program through a `<source>` prefix
/// in the NuGet package cache and a relative filename (seen in eShopOnWeb). The
/// file exists outside the root, so it is ignored and in-root evidence is kept.
fn prefixed_files_outside_the_root_are_ignored() {
    let cache = tempfile::tempdir().unwrap();
    fs::write(
        cache.path().join("Microsoft.NET.Test.Sdk.Program.cs"),
        "a\nb\n",
    )
    .unwrap();
    let mut fixture = Fixture::new();
    fixture.source("A.cs", "a\nb\n");
    let prefixes = [
        format!("{}/", fixture.root().display()),
        format!("{}/", cache.path().display()),
    ];
    fixture.report(&document(
        &prefixes,
        &[
            class("Microsoft.NET.Test.Sdk.Program.cs", &[(1, 1)]),
            class("A.cs", &[(1, 4)]),
        ],
    ));

    let parsed = fixture.parse().unwrap();
    assert_eq!(parsed.len(), 1, "{parsed:?}");
    assert_eq!(parsed.get("A.cs").unwrap(), &BTreeMap::from([(1, 4)]));
}

#[test]
/// When one prefix resolves inside the root and another to a real file outside
/// it, the in-root file owns the evidence; the outside copy is not ambiguity.
fn in_root_resolution_wins_over_an_outside_file() {
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("A.cs"), "a\nb\n").unwrap();
    let mut fixture = Fixture::new();
    fixture.source("A.cs", "a\nb\n");
    let prefixes = [
        format!("{}/", outside.path().display()),
        format!("{}/", fixture.root().display()),
    ];
    fixture.report(&document(&prefixes, &[class("A.cs", &[(2, 5)])]));

    let parsed = fixture.parse().unwrap();
    assert_eq!(parsed.get("A.cs").unwrap(), &BTreeMap::from([(2, 5)]));
}

#[test]
/// A selected source that is missing on disk does not win over a real file of the
/// same relative name outside the root: the evidence most likely describes the
/// outside file, so the filename is ambiguous rather than attributed.
fn missing_selected_source_next_to_an_outside_file_is_ambiguous() {
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("A.cs"), "a\nb\n").unwrap();
    let mut fixture = Fixture::new();
    fixture
        .sources
        .insert("A.cs".to_owned(), "a\nb\n".to_owned());
    let prefixes = [
        format!("{}/", outside.path().display()),
        format!("{}/", fixture.root().display()),
    ];
    fixture.report(&document(&prefixes, &[class("A.cs", &[(2, 5)])]));

    let error = format!("{:#}", fixture.parse().unwrap_err());
    assert!(error.contains("missing selected source"), "{error}");
}

#[test]
/// Only existing files are ignored: an absolute directory outside the root is
/// still not a usable source path.
fn absolute_directories_outside_the_root_are_rejected() {
    let outside = tempfile::tempdir().unwrap();
    let mut fixture = Fixture::new();
    fixture.source("A.cs", "a\nb\n");
    fixture.report(&document(
        &[],
        &[class(&outside.path().display().to_string(), &[(1, 1)])],
    ));

    let error = format!("{:#}", fixture.parse().unwrap_err());
    assert!(error.contains("outside the coverage root"), "{error}");
}

#[cfg(not(windows))]
#[test]
/// A drive from another host must not be reinterpreted as a relative Unix filename.
fn foreign_windows_roots_are_rejected() {
    let mut fixture = Fixture::new();
    fixture.source("A.cs", "a\nb\n");
    fixture.report(&document(&[], &[class("C:\\repo\\src\\A.cs", &[(1, 1)])]));

    let error = format!("{:#}", fixture.parse().unwrap_err());
    assert!(error.contains("Windows"), "{error}");
}

#[test]
/// Unmapped remote and compiler-placeholder identities cannot authenticate local source.
fn source_link_and_deterministic_paths_are_rejected() {
    for filename in [
        "https://raw.githubusercontent.com/example/repo/main/A.cs",
        "file:///repo/A.cs",
        "/_/MyLibrary/A.cs",
    ] {
        let mut fixture = Fixture::new();
        fixture.source("A.cs", "a\nb\n");
        fixture.report(&document(&[], &[class(filename, &[(1, 1)])]));
        assert!(fixture.parse().is_err(), "accepted {filename}");
    }
    let mut fixture = Fixture::new();
    fixture.source("A.cs", "a\nb\n");
    fixture.report(&document(
        &["https://example.com/source/".to_owned()],
        &[class("A.cs", &[(1, 1)])],
    ));
    assert!(fixture.parse().is_err());

    let mut fixture = Fixture::new();
    fixture.source("A.cs", "a\nb\n");
    fixture.report(&document(
        &["/_/MyLibrary/".to_owned()],
        &[class("A.cs", &[(1, 1)])],
    ));
    assert!(fixture.parse().is_err(), "accepted a deterministic prefix");
    #[cfg(not(windows))]
    {
        let mut fixture = Fixture::new();
        fixture.source("A.cs", "a\nb\n");
        fixture.report(&document(
            &["C:\\repo\\".to_owned()],
            &[class("A.cs", &[(1, 1)])],
        ));
        assert!(
            fixture.parse().is_err(),
            "accepted a foreign Windows prefix"
        );
    }
}

#[test]
/// Reject lexical parent traversal before filesystem normalization can hide it.
fn parent_components_and_source_prefix_escapes_are_rejected() {
    let mut fixture = Fixture::new();
    fixture.source("A.cs", "a\nb\n");
    fixture.report(&document(&[], &[class("../A.cs", &[(1, 1)])]));
    assert!(fixture.parse().is_err());

    let mut fixture = Fixture::new();
    fixture.source("A.cs", "a\nb\n");
    fixture.report(&document(
        &["../outside/".to_owned()],
        &[class("A.cs", &[(1, 1)])],
    ));
    assert!(fixture.parse().is_err());
}

#[test]
fn empty_report_slice_is_rejected() {
    let fixture = Fixture::new();
    let error = format!("{:#}", fixture.parse().unwrap_err());
    assert!(error.contains("no Cobertura reports"), "{error}");
}

#[test]
/// Require parser/security diagnostics, not a later missing-element failure.
fn malformed_and_unsafe_xml_is_rejected() {
    let malformed = "<coverage><packages><package></coverage>";
    assert_xml_error(malformed);

    let doctype = "<!DOCTYPE coverage SYSTEM \"https://example.com/coverage.dtd\"><coverage/>";
    assert_xml_error(doctype);

    let entity = "<!DOCTYPE coverage [<!ENTITY xxe SYSTEM \"file:///etc/passwd\">]><coverage>&xxe;</coverage>";
    assert_xml_error(entity);

    let stylesheet = "<?xml-stylesheet href=\"https://example.com/style.xsl\"?><coverage/>";
    assert_xml_error(stylesheet);
}

/// Distinguish XML rejection from unrelated structural or source-resolution errors.
fn assert_xml_error(xml: &str) {
    let mut fixture = Fixture::new();
    fixture.source("A.cs", "a\nb\n");
    fixture.report(xml);
    let error = format!("{:#}", fixture.parse().unwrap_err());
    assert!(
        error.contains("forbidden") || error.contains("malformed"),
        "{error}"
    );
}

#[test]
/// Missing structural containers remain invalid even though empty classes are allowed.
fn required_coverage_structure_is_enforced() {
    for xml in [
        "<not-coverage/>",
        "<coverage><packages/></coverage>",
        "<coverage><packages><package/></packages></coverage>",
        "<coverage><packages><package><classes/></package></packages></coverage>",
        "<coverage><packages><package><classes><class filename=\"A.cs\"/></classes></package></packages></coverage>",
    ] {
        let mut fixture = Fixture::new();
        fixture.source("A.cs", "a\nb\n");
        fixture.report(xml);
        assert!(fixture.parse().is_err(), "accepted {xml}");
    }
}

#[test]
/// Reject noncanonical numeric spellings, overflow and out-of-source evidence.
fn invalid_line_numbers_and_hit_counts_are_rejected() {
    for line in [
        "<line number=\"0\" hits=\"1\"/>",
        "<line number=\"4\" hits=\"1\"/>",
        "<line number=\"-1\" hits=\"1\"/>",
        "<line number=\"+1\" hits=\"1\"/>",
        "<line number=\"01\" hits=\"1\"/>",
        "<line number=\"4294967296\" hits=\"1\"/>",
        "<line number=\"x\" hits=\"1\"/>",
        "<line hits=\"1\"/>",
        "<line number=\"1\"/>",
        "<line number=\"1\" hits=\"-1\"/>",
        "<line number=\"1\" hits=\"+1\"/>",
        "<line number=\"1\" hits=\"01\"/>",
        "<line number=\"1\" hits=\"1.5\"/>",
        "<line number=\"1\" hits=\"18446744073709551616\"/>",
    ] {
        let mut fixture = Fixture::new();
        fixture.source("A.cs", "a\nb\nc\n");
        let xml = format!(
            "<coverage><packages><package><classes><class filename=\"A.cs\"><lines>{line}</lines></class></classes></package></packages></coverage>"
        );
        fixture.report(&xml);
        assert!(fixture.parse().is_err(), "accepted {line}");
    }
}

#[test]
fn class_filename_is_required() {
    let mut fixture = Fixture::new();
    fixture.source("A.cs", "a\nb\n");
    fixture.report(
        "<coverage><packages><package><classes><class><lines><line number=\"1\" hits=\"1\"/></lines></class></classes></package></packages></coverage>",
    );
    let error = format!("{:#}", fixture.parse().unwrap_err());
    assert!(error.contains("filename"), "{error}");
}

#[test]
fn source_text_line_bounds_use_original_utf8() {
    let mut fixture = Fixture::new();
    fixture.source("A.cs", "first\r\nsecond\r\n");
    fixture.report(&document(&[], &[class("A.cs", &[(1, 0), (2, 1)])]));
    assert_eq!(
        fixture.parse().unwrap().get("A.cs").unwrap(),
        &BTreeMap::from([(1, 0), (2, 1)])
    );

    let mut fixture = Fixture::new();
    fixture.source("A.cs", "first\r\nsecond\r\n");
    fixture.report(&document(&[], &[class("A.cs", &[(3, 1)])]));
    assert!(fixture.parse().is_err());
}

#[test]
/// Class-level zero-hit lines remain present evidence rather than being dropped.
fn zero_hit_only_evidence_is_preserved_as_zero() {
    let mut fixture = Fixture::new();
    fixture.source("A.cs", "a\nb\n");
    fixture.report(&document(&[], &[class("A.cs", &[(1, 0), (2, 0)])]));
    assert_eq!(
        fixture.parse().unwrap().get("A.cs").unwrap(),
        &BTreeMap::from([(1, 0), (2, 0)])
    );
}

#[test]
/// Filesystem canonicalization must not hide ambiguous lexical path spellings.
fn noncanonical_filenames_are_rejected_even_when_they_name_existing_files() {
    for filename in ["./src/A.cs", "src/./A.cs", "src//A.cs", "src/A.cs/"] {
        let mut fixture = Fixture::new();
        fixture.source("src/A.cs", "a\nb\n");
        fixture.report(&document(&[], &[class(filename, &[(1, 1)])]));
        assert!(fixture.parse().is_err(), "accepted {filename}");
    }
}

#[test]
fn unc_paths_are_explicitly_unsupported_on_every_host() {
    let mut fixture = Fixture::new();
    fixture.source("A.cs", "a\nb\n");
    fixture.report(&document(&[], &[class(r"\\server\share\A.cs", &[(1, 1)])]));
    let error = format!("{:#}", fixture.parse().unwrap_err());
    assert!(error.contains("UNC"), "{error}");
}

#[test]
/// Two selected namesakes make text truncation an observable evidence-ownership error.
fn source_prefix_comments_and_cdata_cannot_truncate_ownership() {
    for prefix in ["alpha<!--split-->/beta", "alpha<![CDATA[/beta]]>"] {
        let mut fixture = Fixture::new();
        fixture.source("alpha/A.cs", "a\nb\n");
        fixture.source("alpha/beta/A.cs", "a\nb\n");
        fixture.report(
            &document(&["placeholder".into()], &[class("A.cs", &[(1, 1)])])
                .replace("placeholder", prefix),
        );
        let evidence = fixture.parse().unwrap();
        assert_eq!(evidence.keys().collect::<Vec<_>>(), vec!["alpha/beta/A.cs"]);
    }
    let mut fixture = Fixture::new();
    fixture.source("alpha/A.cs", "a\nb\n");
    fixture.report(
        &document(&["placeholder".into()], &[class("A.cs", &[(1, 1)])])
            .replace("placeholder", "alpha<child/>"),
    );
    assert!(format!("{:#}", fixture.parse().unwrap_err()).contains("must not contain elements"));
}

#[test]
/// Zero executable lines must not manufacture a coverage denominator or abort other evidence.
fn empty_selected_and_unselected_classes_leave_evidence_absent() {
    let mut fixture = Fixture::new();
    fixture.source("A.cs", "a\nb\n");
    fixture.unselected("B.cs", "a\nb\n");
    fixture.report(&document(&[], &[class("A.cs", &[]), class("B.cs", &[])]));
    assert!(fixture.parse().unwrap().is_empty());
}

#[test]
fn ordinary_underscore_directory_is_an_exact_local_path() {
    let mut fixture = Fixture::new();
    fixture.source("_/A.cs", "a\nb\n");
    fixture.report(&document(&[], &[class("_/A.cs", &[(1, 1)])]));
    assert_eq!(fixture.parse().unwrap()["_/A.cs"], BTreeMap::from([(1, 1)]));
}

#[test]
fn valid_xml_at_the_size_limit_preserves_evidence() {
    const LIMIT: usize = 16 * 1024 * 1024;
    let mut fixture = Fixture::new();
    fixture.source("A.cs", "a\nb\n");
    let mut xml = document(&[], &[class("A.cs", &[(2, 3)])]);
    xml.extend(std::iter::repeat_n(' ', LIMIT - xml.len()));
    assert_eq!(xml.len(), LIMIT);
    fixture.report(&xml);

    assert_eq!(
        fixture.parse().unwrap(),
        BTreeMap::from([("A.cs".into(), BTreeMap::from([(2, 3)]))])
    );
}

#[test]
fn oversized_xml_returns_a_controlled_error_before_allocation() {
    let mut fixture = Fixture::new();
    fixture.source("A.cs", "a\nb\n");
    fixture.report("<coverage/>");
    fs::OpenOptions::new()
        .write(true)
        .open(&fixture.reports[0])
        .unwrap()
        .set_len(16 * 1024 * 1024 + 1)
        .unwrap();
    let error = format!("{:#}", fixture.parse().unwrap_err());
    assert!(error.contains("size limit"), "{error}");
}

#[test]
/// Excluded assemblies are harmless beside real classes; a wholly classless report still fails.
fn empty_packages_beside_class_records_do_not_discard_valid_evidence() {
    let mut fixture = Fixture::new();
    fixture.source("A.cs", "a\nb\n");
    let valid = document(&[], &[class("A.cs", &[(1, 1), (2, 0)])]);
    fixture.report(&valid.replace(
        "<packages>",
        "<packages><package name=\"Excluded\"><classes/></package>",
    ));
    assert_eq!(
        fixture.parse().unwrap()["A.cs"],
        BTreeMap::from([(1, 1), (2, 0)])
    );
    fixture.report(
        "<coverage><packages><package name=\"Excluded\"><classes/></package></packages></coverage>",
    );
    assert!(format!("{:#}", fixture.parse().unwrap_err()).contains("no class records"));
}

#[test]
/// Literal prefix whitespace must not transfer hits between two real selected directories.
fn source_prefix_edge_whitespace_is_not_trimmed_into_another_source() {
    let mut fixture = Fixture::new();
    fixture.source("alpha/A.cs", "a\nb\n");
    fixture.source(" alpha/A.cs", "a\nb\n");
    fixture.report(&document(&[" alpha".into()], &[class("A.cs", &[(1, 1)])]));
    let evidence = fixture.parse().unwrap();
    assert_eq!(evidence.keys().collect::<Vec<_>>(), vec![" alpha/A.cs"]);
}

/// Real report from `Microsoft.Testing.Extensions.CodeCoverage` 18.12.0 on the
/// Alpha fixture: absolute `filename`s, no `<sources>`, line records repeated
/// under `<methods>` and `<lines>`. `@ROOT@` replaces the machine's fixture root.
const MICROSOFT_REPORT: &str = include_str!(
    "fixtures/coverlet/Mtp.CodeCoverage.Tests/evidence/mtp-code-coverage.cobertura.xml"
);
/// Real report from `coverlet.MTP` 10.1.1 on the same fixture: relative
/// `filename`s under a `<sources>` prefix, as the VSTest collector writes.
const COVERLET_MTP_REPORT: &str = include_str!(
    "fixtures/coverlet/Mtp.Coverlet.Tests/evidence/mtp-coverlet.coverage.cobertura.xml"
);
const GAUGE_FIRST: &str = include_str!("fixtures/coverlet/Alpha.Library/Gauge.First.cs");
const GAUGE_SECOND: &str = include_str!("fixtures/coverlet/Alpha.Library/Gauge.Second.cs");

/// The Alpha library under `Alpha.Library` in a fresh root.
fn alpha_fixture() -> Fixture {
    let mut fixture = Fixture::new();
    fixture.source("Alpha.Library/Gauge.First.cs", GAUGE_FIRST);
    fixture.source("Alpha.Library/Gauge.Second.cs", GAUGE_SECOND);
    fixture
}

/// `@ROOT@` replaced by `root`'s path, as a report written on that machine.
/// Real Windows reports use `C:\…`, never the `\\?\` verbatim form that
/// `canonicalize` returns there.
fn at_root(report: &str, root: &Path) -> String {
    let root = root.to_str().unwrap();
    report.replace("@ROOT@", root.strip_prefix(r"\\?\").unwrap_or(root))
}

/// Hit counts the Alpha tests produce: `Choose(1)` skips line 9, `Uncovered` never runs.
fn microsoft_expected() -> LineEvidence {
    LineEvidence::from([
        (
            "Alpha.Library/Gauge.First.cs".to_owned(),
            BTreeMap::from([
                (6, 1),
                (7, 1),
                (8, 1),
                (9, 0),
                (10, 1),
                (13, 1),
                (14, 1),
                (15, 1),
                (16, 1),
                (17, 1),
            ]),
        ),
        (
            "Alpha.Library/Gauge.Second.cs".to_owned(),
            BTreeMap::from([(5, 0)]),
        ),
    ])
}

#[test]
/// Absolute filenames inside the root map to the selected sources with no `<sources>`,
/// and the method-level copies of each line do not change the evidence.
fn microsoft_code_coverage_report_maps_absolute_filenames_without_sources() {
    let mut fixture = alpha_fixture();
    let xml = at_root(MICROSOFT_REPORT, &fixture.root().canonicalize().unwrap());
    assert!(!xml.contains("<sources"));
    fixture.report(&xml);
    assert_eq!(fixture.parse().unwrap(), microsoft_expected());
}

#[test]
/// An empty or unrelated `<sources>` neither maps nor blocks absolute filenames.
fn microsoft_report_ignores_empty_and_unrelated_sources() {
    for sources in [
        "<sources />",
        "<sources><source>@ROOT@/elsewhere/</source></sources>",
    ] {
        let mut fixture = alpha_fixture();
        fixture.unselected("elsewhere/Other.cs", "class Other {}\n");
        let root = fixture.root().canonicalize().unwrap();
        let xml = at_root(MICROSOFT_REPORT, &root).replacen(
            "<packages>",
            &format!("{}<packages>", at_root(sources, &root)),
            1,
        );
        fixture.report(&xml);
        assert_eq!(fixture.parse().unwrap(), microsoft_expected(), "{sources}");
    }
}

#[test]
/// A report written for another checkout whose files exist outside the root is
/// ignored like any unselected file; a missing file outside the root still fails.
fn microsoft_report_outside_the_root_keeps_the_safety_rules() {
    let mut fixture = alpha_fixture();
    let other = tempfile::tempdir().unwrap();
    let outside = other.path().canonicalize().unwrap();
    for name in ["Gauge.First.cs", "Gauge.Second.cs"] {
        fs::create_dir_all(outside.join("Alpha.Library")).unwrap();
        fs::write(outside.join("Alpha.Library").join(name), "class X {}\n").unwrap();
    }
    fixture.report(&at_root(MICROSOFT_REPORT, &outside));
    assert!(fixture.parse().unwrap().is_empty());

    fs::remove_file(outside.join("Alpha.Library/Gauge.Second.cs")).unwrap();
    let error = fixture.parse().unwrap_err();
    assert!(
        format!("{error:#}").contains("does not resolve to a root-contained file"),
        "{error:#}"
    );
}

#[test]
/// Coverlet on Microsoft Testing Platform writes the VSTest collector's dialect:
/// a source prefix and root-relative filenames.
fn coverlet_mtp_report_maps_filenames_through_the_source_prefix() {
    let mut fixture = alpha_fixture();
    let xml = at_root(COVERLET_MTP_REPORT, &fixture.root().canonicalize().unwrap());
    fixture.report(&xml);
    let mut expected = microsoft_expected();
    // Coverlet counts the two `Full` calls, where Microsoft's tool reports 1.
    for line in [13, 14, 17] {
        expected
            .get_mut("Alpha.Library/Gauge.First.cs")
            .unwrap()
            .insert(line, 2);
    }
    assert_eq!(fixture.parse().unwrap(), expected);
}
