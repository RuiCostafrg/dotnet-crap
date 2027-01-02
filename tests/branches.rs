//! Scores of the callables in every branch of an `#if`.
//!
//! The grammar has parsed only the first branch since 0.25, and the rest is
//! joined to it from further parses (`src/branches.rs`). The fixture holds what
//! 2.5.0 reported with the 0.24 grammar, which parsed every branch itself:
//! location, complexity, scope, signature and the start of the fingerprint.
use dotnet_crap::{scan, ErrorKind, ScanOptions};
use serde_json::{json, Value};
use std::{collections::HashMap, fs, path::Path, process::Command};

fn write(root: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        fs::write(root.join(name), text).unwrap();
    }
}

fn run(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_dotnet-crap"))
        .arg("--root")
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}

fn report(root: &Path, args: &[&str]) -> Value {
    let args = [&["--format", "json", "--threshold", "99999"], args].concat();
    let output = run(root, &args);
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)))
}

/// `line:scope.signature=complexity` of every callable of one source.
fn scores(source: &str, args: &[&str]) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), &[("a.cs", source)]);
    report(dir.path(), args)["functions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            let text = |key: &str| f[key].as_str().unwrap().to_owned();
            format!(
                "{}:{}.{}={}",
                f["line"],
                text("scope"),
                text("signature"),
                f["complexity"]
            )
        })
        .collect()
}

#[test]
fn every_branch_is_scored_as_by_the_grammar_that_parsed_them_all() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/branches/scores-2.5.0.json")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    for case in &cases {
        let name = format!("{}.cs", case["name"].as_str().unwrap());
        write(dir.path(), &[(&name, case["source"].as_str().unwrap())]);
    }
    for (key, define) in [("none", &[][..]), ("a", &["--define", "A"][..])] {
        let out = tempfile::tempdir().unwrap();
        let baseline = out.path().join("baseline.json");
        let args = [
            &["--threshold", "0.5", "--write-baseline"],
            &[baseline.to_str().unwrap()][..],
            define,
        ]
        .concat();
        run(dir.path(), &args);
        let entries: Value =
            serde_json::from_slice(&fs::read(&baseline).expect("a baseline")).unwrap();
        let mut fingerprints = HashMap::new();
        for e in entries["entries"].as_array().unwrap() {
            let id = [
                &e["file"],
                &e["kind"],
                &e["scope"],
                &e["signature"],
                &e["occurrence"],
            ]
            .map(Value::to_string);
            let start = e["fingerprint"].as_str().unwrap()[..16].to_owned();
            fingerprints.insert(id, start);
        }
        let mut actual: HashMap<String, Vec<Value>> = HashMap::new();
        let mut seen: HashMap<[String; 4], u64> = HashMap::new();
        for f in report(dir.path(), define)["functions"].as_array().unwrap() {
            let [file, kind, scope, signature] =
                [&f["file"], &f["kind"], &f["scope"], &f["signature"]].map(Value::to_string);
            let count = seen
                .entry([file.clone(), kind.clone(), scope.clone(), signature.clone()])
                .or_insert(0);
            let id = [file, kind, scope, signature, count.to_string()];
            *count += 1;
            let file = f["file"].as_str().unwrap().to_owned();
            actual.entry(file).or_default().push(json!([
                f["line"],
                f["column"],
                f["end_line"],
                f["complexity"],
                f["scope"],
                f["signature"],
                fingerprints[&id]
            ]));
        }
        for case in &cases {
            let name = case["name"].as_str().unwrap();
            let found = actual.remove(&format!("{name}.cs")).unwrap_or_default();
            assert_eq!(
                Value::Array(found),
                case[key],
                "{name}, defines: {define:?}"
            );
        }
    }
}

#[test]
fn conditions_around_attributes_are_not_decisions() {
    let source = "class C {\n#if A || B && D\n[X]\n#elif E || F\n[Y]\n#endif\nint M(bool a) => a ? 1 : 2;\n}\n";
    assert_eq!(scores(source, &[]), ["2:C.M(bool)=2"]);
}

#[test]
fn a_file_scoped_namespace_scopes_only_its_own_branch() {
    let source = "#if A\nnamespace N;\nclass C { int M() => 1; }\n#else\nnamespace O;\nclass C { int M() => 1; }\n#endif\nclass D { int M() => 1; }\n";
    assert_eq!(
        scores(source, &[]),
        ["3:N.C.M()=1", "6:O.C.M()=1", "8:D.M()=1"]
    );
}

#[test]
fn an_exclusion_attribute_in_any_branch_is_ignored() {
    for source in [
        "class C {\n#if A\n[ExcludeFromCodeCoverage]\n#endif\nint M() => 1;\n}\n",
        "class C {\n#if A\n#elif B\n[ExcludeFromCodeCoverage]\n#endif\nint M() => 1;\n}\n",
        "class C {\n#if A\n[X]\n#else\n[ExcludeFromCodeCoverage]\n#endif\nint M() => 1;\n}\n",
    ] {
        assert_eq!(
            scores(source, &["--skip-coverage-excluded"]),
            ["2:C.M()=1"],
            "{source}"
        );
    }
    // Outside the group it counts, whatever the group holds.
    let source = "class C {\n[ExcludeFromCodeCoverage]\n#if A\n[X]\n#endif\nint M() => 1;\nint N() => 1;\n#if A\n[ExcludeFromCodeCoverage] int O() => 1;\n#else\nint P() => 1;\n#endif\n}\n";
    assert_eq!(
        scores(source, &["--skip-coverage-excluded"]),
        ["7:C.N()=1", "11:C.P()=1"]
    );
}

#[test]
fn braces_before_a_raw_string_hole_are_text() {
    let source = "class C { string M(bool a) => $$\"\"\"{{{(a ? 1 : 2)}}}\"\"\"; }\n";
    assert_eq!(scores(source, &[]), ["1:C.M(bool)=2"]);
}

#[test]
fn a_branch_that_is_not_a_whole_operand_is_resolved() {
    let source =
        "class C { bool M(bool a, bool b) => a ||\n#if A\nb && a || b\n#else\nb\n#endif\n; }\n";
    assert_eq!(scores(source, &[]), ["1:C.M(bool,bool)=2"]);
    assert_eq!(scores(source, &["--define", "A"]), ["1:C.M(bool,bool)=4"]);
}

/// A class whose only group has `branches` branches with a method each.
fn chain(branches: usize) -> String {
    let mut text = "class C {\n#if S0\nint M0() => 1;\n".to_owned();
    for i in 1..branches {
        text.push_str(&format!("#elif S{i}\nint M{i}() => 1;\n"));
    }
    text + "#endif\nint N() => 1;\n}\n"
}

#[test]
fn a_chain_of_up_to_64_branches_is_scored_as_written() {
    assert_eq!(scores(&chain(64), &[]).len(), 65);
    // One more is scored with the conditionals resolved.
    assert_eq!(scores(&chain(65), &[]), ["133:C.N()=1"]);
    assert_eq!(
        scores(&chain(65), &["--define", "S2"]),
        ["7:C.M2()=1", "133:C.N()=1"]
    );
}

#[test]
fn the_texts_of_a_file_are_scored_as_written_up_to_16_mib() {
    // A comment pads the file: it costs one node, whatever its length.
    let padded = |branches: usize, bytes: usize| {
        let mut text = chain(branches) + "//";
        text.push_str(&"x".repeat(bytes - text.len() - 1));
        text + "\n"
    };
    const MIB: usize = 1024 * 1024;
    assert_eq!(scores(&padded(16, MIB), &[]).len(), 17);
    // One byte or one branch more is scored with the conditionals resolved.
    assert_eq!(scores(&padded(16, MIB + 1), &[]), ["35:C.N()=1"]);
    assert_eq!(scores(&padded(17, MIB), &[]), ["37:C.N()=1"]);
    assert_eq!(
        scores(&padded(17, MIB), &["--define", "S2"]),
        ["7:C.M2()=1", "37:C.N()=1"]
    );
    // A file with one text has no limit of its own.
    assert_eq!(scores(&padded(1, 16 * MIB + 1), &[]).len(), 2);
}

#[test]
fn groups_nested_up_to_128_deep_are_scored_as_written() {
    let nested = |depth: usize| {
        format!(
            "class C {{\n{}int M() => 1;\n{}int N() => 1;\n}}\n",
            "#if A\n".repeat(depth),
            "#endif\n".repeat(depth)
        )
    };
    assert_eq!(scores(&nested(128), &[]), ["130:C.M()=1", "259:C.N()=1"]);
    assert_eq!(scores(&nested(129), &[]), ["261:C.N()=1"]);
}

#[test]
fn a_nested_group_discovered_after_later_siblings_keeps_their_scores() {
    let source = "class D {\n#if X\nvoid F() {}\n#else\n#if Y\nvoid G() {}\n#endif\n#endif\n}\nclass C {\n#if X\nint M() => 1;\n#endif\n}\n";
    assert_eq!(
        scores(source, &[]),
        ["3:D.F()=1", "6:D.G()=1", "12:C.M()=1"]
    );
}

#[test]
fn a_branch_after_the_else_is_a_syntax_error() {
    for tail in ["#else\nint D() => 1;\n", "#elif Y\nint D() => 1;\n"] {
        let source =
            format!("class C {{\n#if X\nint A() => 1;\n#else\nint B() => 1;\n{tail}#endif\n}}\n");
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), &[("a.cs", &source)]);
        let error = scan(&ScanOptions {
            root: dir.path().to_path_buf(),
            threshold: 1e9,
            ..ScanOptions::default()
        })
        .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Syntax, "{source}");
    }
}

#[test]
fn directives_lost_in_a_syntax_error_are_an_error_not_a_crash() {
    // The verbatim string hides the `#else` of the first group from one text
    // and not from the next.
    for source in [
        "class C {\n#if A\n string M() => @\"\n#else\n\";\n#endif\n#if B\n#elif D\n#endif\n}\n",
        "class C {\n#if A\n#if D\n /* \n#else\n */\n#elif !B\n#if (A || \n#endif\n;\n# else\n#endif\n}\n",
        "class C {\n#if A\n#if B\n#elif\nint M() => 1;\n",
    ] {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), &[("a.cs", source)]);
        for partial_unparsed in [false, true] {
            let result = scan(&ScanOptions {
                root: dir.path().to_path_buf(),
                threshold: 1e9,
                partial_unparsed,
                ..ScanOptions::default()
            });
            if let Err(error) = result {
                assert_eq!(error.kind(), ErrorKind::Syntax, "{source}");
            }
        }
    }
}

#[test]
fn sibling_groups_with_nested_alternatives_emit_each_method_once() {
    let mut source = String::from("class C {\n");
    let mut expected = Vec::new();
    for i in 0..128 {
        source.push_str(&format!(
            "#if A\n#if B\nint F{i}() => 1;\n#else\nint G{i}() => 2;\n#endif\n#else\nint H{i}() => 3;\n#endif\n"
        ));
        for (line, name) in [(4, "F"), (6, "G"), (9, "H")] {
            expected.push(format!("{}:C.{name}{i}()=1", 9 * i + line));
        }
    }
    source.push_str("}\n");
    assert_eq!(scores(&source, &[]), expected);
}

#[test]
fn groups_after_a_clipped_namespace_keep_their_own_branches() {
    let source = "#if A\nnamespace N;\nclass C { int M() => 1; }\n#endif\n#if B\nclass D { int F() => 2; }\n#else\nclass E { int G() => 3; }\n#endif\n";
    assert_eq!(
        scores(source, &[]),
        ["3:N.C.M()=1", "6:D.F()=1", "8:E.G()=1"]
    );
}

#[test]
fn separate_classes_keep_their_methods_after_empty_branches() {
    let source = "class A {
#if X
void F() {}
#endif
}
class B {
#if X
#elif Y
void G() {}
#else
void H() {}
#endif
}
class C {
#if X
#else
void I() {}
#endif
}
";
    assert_eq!(
        scores(source, &[]),
        ["3:A.F()=1", "9:B.G()=1", "11:B.H()=1", "17:C.I()=1"]
    );
}
