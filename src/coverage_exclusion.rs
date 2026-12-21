//! Callables marked `[ExcludeFromCodeCoverage]`, found from syntax alone.
//!
//! See "Excluding callables by attribute" in `docs/CONFIG.md` for the rules.

use crate::branches::View;
use crate::report::Item;
use tree_sitter::{Node, Point};

/// The attribute's name without its optional `Attribute` suffix.
const ATTRIBUTE: &str = "ExcludeFromCodeCoverage";

/// The explicit attribute target that names the declaration itself, for a
/// declaration whose attribute covers callables; `None` for other nodes.
fn own_target(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "class_declaration" | "struct_declaration" | "record_declaration" => "type",
        "property_declaration" | "indexer_declaration" => "property",
        "event_declaration" => "event",
        "method_declaration"
        | "constructor_declaration"
        | "operator_declaration"
        | "conversion_operator_declaration"
        | "destructor_declaration"
        | "accessor_declaration"
        | "local_function_statement"
        | "lambda_expression" => "method",
        _ => return None,
    })
}

/// Whether `attribute` is spelled as the coverage exclusion, qualified or not.
fn excludes(attribute: Node<'_>, source: &str) -> bool {
    let Some(mut name) = attribute.child_by_field_name("name") else {
        return false;
    };
    // The last segment of `A.B.Name` or `alias::Name`.
    while let Some(last) = name.child_by_field_name("name") {
        name = last;
    }
    let text = &source[name.byte_range()];
    text.strip_suffix("Attribute").unwrap_or(text) == ATTRIBUTE
}

/// Whether `node` is a declaration that carries the attribute. A list inside
/// an `#if` does not count.
fn marked<'t>(view: View<'t>, node: Node<'t>, source: &str) -> bool {
    let Some(target) = own_target(node.kind()) else {
        return false;
    };
    view.named_children(node)
        .into_iter()
        .filter(|list| list.kind() == "attribute_list" && !view.is_conditional(*list))
        .any(|list| {
            let mut parts = list.walk();
            let parts: Vec<Node<'_>> = list.named_children(&mut parts).collect();
            let targets_node = parts
                .iter()
                .find(|part| part.kind() == "attribute_target_specifier")
                .is_none_or(|part| part.child(0).is_some_and(|word| word.kind() == target));
            targets_node
                && parts
                    .iter()
                    .any(|part| part.kind() == "attribute" && excludes(*part, source))
        })
}

/// Spans of the outermost marked declarations, in source order and disjoint.
fn marked_spans(view: View<'_>, source: &str) -> Vec<(Point, Point)> {
    let mut spans = Vec::new();
    let mut cursor = view.cursor(view.root());
    loop {
        let node = cursor.node();
        let found = marked(view, node, source);
        if found {
            spans.push((view.start(node), view.end(node)));
        }
        if !found && cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return spans;
            }
        }
    }
}

/// Drop the items declared by, or anywhere inside, a declaration marked
/// `[ExcludeFromCodeCoverage]`, and return how many were dropped. The items
/// that stay keep their scores and baseline identities.
pub(crate) fn drop_marked<'t>(
    view: impl Into<View<'t>>,
    source: &str,
    items: &mut Vec<Item>,
) -> usize {
    // Most files never name the attribute, so they skip the walk.
    if items.is_empty() || !source.contains(ATTRIBUTE) {
        return 0;
    }
    let spans = marked_spans(view.into(), source);
    let total = items.len();
    items.retain(|item| {
        let start = Point::new(item.line - 1, item.column - 1);
        let next = spans.partition_point(|(from, _)| *from <= start);
        next == 0 || spans[next - 1].1 <= start
    });
    total - items.len()
}

#[cfg(test)]
mod tests {
    use super::drop_marked;
    use crate::branches::Variants;

    /// Names of the callables kept from `source`, and the number dropped.
    fn kept(source: &str) -> (Vec<String>, usize) {
        let language: tree_sitter::Language = tree_sitter_c_sharp::LANGUAGE.into();
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&language).unwrap();
        let tree = parser.parse(source, None).unwrap();
        assert!(!tree.root_node().has_error(), "invalid sample: {source}");
        let all = Variants::read(source, tree, true, |text| parser.parse(text, None));
        let joined = all.join();
        let mut items = Vec::new();
        crate::analysis::collect(
            &crate::analysis::KindTable::new(&language),
            joined.view(),
            source,
            "a.cs",
            None,
            &mut items,
            1_000_000,
            1_000_000,
        )
        .unwrap();
        let dropped = drop_marked(joined.view(), source, &mut items);
        (items.into_iter().map(|i| i.name).collect(), dropped)
    }

    fn assert_kept(source: &str, names: &[&str], dropped: usize) {
        let (actual, count) = kept(source);
        assert_eq!(actual, names, "{source}");
        assert_eq!(count, dropped, "{source}");
    }

    #[test]
    fn every_spelling_of_the_attribute_excludes_the_member() {
        for attribute in [
            "[ExcludeFromCodeCoverage]",
            "[ExcludeFromCodeCoverageAttribute]",
            "[ExcludeFromCodeCoverage()]",
            "[ExcludeFromCodeCoverage(Justification = \"glue\")]",
            "[System.Diagnostics.CodeAnalysis.ExcludeFromCodeCoverage]",
            "[global::System.Diagnostics.CodeAnalysis.ExcludeFromCodeCoverageAttribute]",
            "[CA::ExcludeFromCodeCoverage]",
            "[Obsolete, ExcludeFromCodeCoverage]",
            "[Obsolete] [ExcludeFromCodeCoverage]",
            "[ /* why */ ExcludeFromCodeCoverage ]",
            "[method: ExcludeFromCodeCoverage]",
        ] {
            assert_kept(
                &format!("class A {{ int B() => 1; {attribute} int M() => 1; int C() => 1; }}"),
                &["B", "C"],
                1,
            );
        }
    }

    #[test]
    fn look_alikes_exclude_nothing() {
        for attribute in [
            "[Obsolete(\"ExcludeFromCodeCoverage\")]",
            "[Obsolete(nameof(ExcludeFromCodeCoverage))]",
            "[ExcludeFromCodeCoverage.Other]",
            "[NotExcludeFromCodeCoverage]",
            "[ExcludeFromCodeCoverageToo]",
            "[excludefromcodecoverage]",
            "[return: ExcludeFromCodeCoverage]",
            "/* [ExcludeFromCodeCoverage] */",
        ] {
            assert_kept(
                &format!("class A {{ {attribute} int M() => 1; }}"),
                &["M"],
                0,
            );
        }
        assert_kept(
            "class A { int M([ExcludeFromCodeCoverage] int x) => x; }",
            &["M"],
            0,
        );
        assert_kept(
            "class A { string M() => \"[ExcludeFromCodeCoverage]\"; }",
            &["M"],
            0,
        );
    }

    #[test]
    fn every_kind_of_callable_can_be_marked() {
        for member in [
            "A() { }",
            "~A() { }",
            "int P => 1;",
            "int P { get { return 1; } }",
            "int this[int i] => i;",
            "event Action E { add { } }",
            "public static A operator +(A a, A b) => a;",
            "public static implicit operator int(A a) => 1;",
        ] {
            assert_kept(
                &format!("class A {{ [ExcludeFromCodeCoverage] {member} int C() => 1; }}"),
                &["C"],
                1,
            );
        }
    }

    #[test]
    fn a_marked_type_excludes_everything_inside_it() {
        for kind in ["class", "struct", "record", "record struct"] {
            assert_kept(
                &format!(
                    "[ExcludeFromCodeCoverage] {kind} A {{ int M() => 1; class N {{ int O() => 1; }} }}\n\
                     class B {{ int C() => 1; }}"
                ),
                &["C"],
                2,
            );
        }
        assert_kept(
            "[type: ExcludeFromCodeCoverage] class A { int M() => 1; }",
            &[],
            1,
        );
        // This targets the primary constructor, not the type.
        assert_kept(
            "[method: ExcludeFromCodeCoverage] class A(int x) { int M() => x; }",
            &["M"],
            0,
        );
    }

    #[test]
    fn a_marked_accessor_leaves_its_sibling() {
        assert_kept(
            "class A { int P { [ExcludeFromCodeCoverage] get { return 1; } set { } } }",
            &["set"],
            1,
        );
    }

    #[test]
    fn nested_callables_can_be_marked_alone_or_with_their_parent() {
        assert_kept(
            "class A { void M() { [ExcludeFromCodeCoverage] int L() { return 1; } \
             Func<int> f = [ExcludeFromCodeCoverage] () => 1; Func<int> g = () => 2; } }",
            &["M", "lambda_expression"],
            2,
        );
        assert_kept(
            "class A { [ExcludeFromCodeCoverage] void M() { int L() { return 1; } \
             Func<int> f = () => 1; } }",
            &[],
            3,
        );
    }

    #[test]
    fn assembly_and_conditional_attributes_exclude_nothing() {
        assert_kept(
            "[assembly: ExcludeFromCodeCoverage]\nclass A { int M() => 1; }",
            &["M"],
            0,
        );
        assert_kept(
            "class A {\n#if X\n[ExcludeFromCodeCoverage]\n#endif\nint M() { return 1; }\n}",
            &["M"],
            0,
        );
    }
}
