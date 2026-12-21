//! Partial scoring of a file that does not parse: keep only the callables
//! whose syntax is intact.

use crate::branches::Joined;
use crate::report::Item;
use std::collections::HashMap;
use tree_sitter::Node;

/// Split the items scored from an erroneous tree into the callables whose
/// syntax is intact, in their original order, and the number dropped.
///
/// A callable is kept only when its node contains no error or missing node,
/// holds no misplaced conditional directive, is not inside an error node, and
/// is not nested in a callable that contains an error. Anything that cannot
/// be traced back to its node is dropped.
pub(crate) fn keep_intact<'t>(joined: &'t Joined<'t>, items: Vec<Item>) -> (Vec<Item>, usize) {
    let view = joined.view();
    let key = |n: Node<'t>| {
        let start = view.start(n);
        (start.row + 1, start.column + 1, n.kind())
    };
    // The node each item was scored from.
    let mut nodes: HashMap<(usize, usize, &str), Option<Node<'t>>> = items
        .iter()
        .map(|i| ((i.line, i.column, i.kind.as_str()), None))
        .collect();
    let mut cursor = view.cursor(view.root());
    'walk: loop {
        let node = cursor.node();
        if let Some(found) = nodes.get_mut(&key(node)) {
            found.get_or_insert(node);
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                break 'walk;
            }
        }
    }
    // Whether a misplaced group is in part of `node`. A group around all of it
    // does not change it.
    let misplaced_in = |node: Node<'_>| {
        joined.misplaced().iter().any(|group| {
            group.start < node.end_byte()
                && group.end > node.start_byte()
                && !(group.start <= node.start_byte() && group.end >= node.end_byte())
        })
    };
    let intact = |item: &Item| {
        let found = nodes.get(&(item.line, item.column, item.kind.as_str()));
        let Some(node) = found.copied().flatten() else {
            return false;
        };
        if node.has_error() || misplaced_in(node) {
            return false;
        }
        let mut ancestor = node.parent();
        while let Some(a) = ancestor {
            let callable = nodes.contains_key(&key(a));
            if a.is_error() || callable && (a.has_error() || misplaced_in(a)) {
                return false;
            }
            ancestor = a.parent();
        }
        true
    };
    let keep: Vec<bool> = items.iter().map(intact).collect();
    let total = items.len();
    let kept: Vec<Item> = items
        .into_iter()
        .zip(keep)
        .filter_map(|(item, keep)| keep.then_some(item))
        .collect();
    let dropped = total - kept.len();
    (kept, dropped)
}

#[cfg(test)]
mod tests {
    use super::keep_intact;
    use crate::branches::Variants;

    /// Names of the callables kept from `source`, and the number dropped.
    fn intact(source: &str) -> (Vec<String>, usize) {
        let language: tree_sitter::Language = tree_sitter_c_sharp::LANGUAGE.into();
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&language).unwrap();
        let tree = parser.parse(source, None).unwrap();
        assert!(tree.root_node().has_error(), "the sample must not parse");
        let all = Variants::read(source, tree, true, |text| parser.parse(text, None));
        let joined = all.join();
        let kinds = crate::analysis::KindTable::new(&language);
        let mut items = Vec::new();
        crate::analysis::collect(
            &kinds,
            joined.view(),
            source,
            "a.cs",
            None,
            &mut items,
            1_000_000,
            1_000_000,
        )
        .unwrap();
        let (kept, dropped) = keep_intact(&joined, items);
        (kept.into_iter().map(|i| i.name).collect(), dropped)
    }

    #[test]
    fn a_callable_with_an_error_and_everything_nested_in_it_is_dropped() {
        let (kept, dropped) = intact(
            "class K {\n int Good() { return 1; }\n int Bad(int x) { if (x > 0 return 1; return 0; }\n\
             int Outer() {\n int Local() { return 1; }\n var z = ) ;\n return Local();\n }\n\
             int AlsoGood() { return 2; }\n}\n",
        );
        assert_eq!(kept, ["Good", "AlsoGood"]);
        assert_eq!(dropped, 3);
    }

    #[test]
    fn errors_outside_every_callable_drop_nothing() {
        let (kept, dropped) =
            intact("class K {\n int A() { return 1; }\n ) ) ]\n int B() { return 2; }\n}\n");
        assert_eq!(kept, ["A", "B"]);
        assert_eq!(dropped, 0);
    }

    #[test]
    fn callables_inside_an_error_node_are_dropped() {
        // Without its closing brace the class is recovered as an error node.
        let (kept, dropped) = intact("class K {\n int A() { return 1; }\n int B() { return 2; }\n");
        assert!(kept.is_empty(), "{kept:?}");
        assert_eq!(dropped, 2);
    }

    #[test]
    fn a_callable_with_a_misplaced_directive_is_dropped() {
        // Scored as written, F would count both branches of the `#if`.
        let (kept, dropped) = intact(
            "class B {\n int Ok() { return 1; }\n int Bad() { return ) ; }\n\
             int F(bool c, int a, int d) {\n return c ? a :\n#if X\n a;\n#else\n d;\n#endif\n}\n}\n",
        );
        assert_eq!(kept, ["Ok"]);
        assert_eq!(dropped, 2);
    }

    #[test]
    fn callables_nested_in_one_with_a_misplaced_directive_are_dropped() {
        let (kept, dropped) = intact(
            "class B {
 int Bad() { return ) ; }
             void M() { F(() => { void L() { } }\n#if X\n);\n#else\n;\n#endif\n }\n int N() => 1;\n}\n",
        );
        assert_eq!(kept, ["N"]);
        assert_eq!(dropped, 4);
    }
}
