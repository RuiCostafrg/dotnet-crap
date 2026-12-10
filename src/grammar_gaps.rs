//! Same-length rewrites for two valid C# forms the pinned grammar rejects.
//!
//! The grammar's assignment target (`lvalue_expression`) has no invocation, so
//! an assignment to a ref-returning call (`Unsafe.Add(ref x, i) = v;`) is a
//! syntax error (tree-sitter-c-sharp#484), and it reads `and` after a pattern
//! as the pattern combinator even where it can only be a designation
//! (`o is T and ? and.X : y`). A file that still fails after conditional
//! compilation is resolved is rewritten in place:
//!
//! * the argument parentheses of a call that is directly followed by an
//!   assignment operator become brackets, so the target is an element access;
//! * an `and` followed by a token that cannot start a pattern becomes `an_`.
//!
//! Both rewrites keep every byte offset and line, add and remove no decision
//! point, and are only used when the rewritten text parses without errors. The
//! caller scores the rewritten tree against the text before rewriting, so
//! names, signatures and fingerprints read the tokens as written.
//!
//! A call with no arguments (`R() = v;`) has no same-length element access and
//! is left alone, so such a file still fails.

use tree_sitter::Node;

/// Assignment operators that can follow a ref-returning call, longest first.
/// Error recovery may split a compound operator into two tokens, so they are
/// matched against the text after the call.
const ASSIGNMENTS: &[&str] = &[
    ">>>=", "<<=", ">>=", "??=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "=",
];

/// Tokens that end an expression and therefore cannot start a pattern.
const NOT_A_PATTERN: &[&str] = &[
    ")", "]", "}", ";", ",", "&&", "||", "?", "??", "=>", ":", "==", "!=",
];

/// The leaf tokens of a tree in source order, without comments and without the
/// zero-width (missing) nodes error recovery inserts.
fn leaves<'t>(root: Node<'t>) -> Vec<Node<'t>> {
    let mut out = Vec::new();
    let mut cursor = root.walk();
    'walk: loop {
        let node = cursor.node();
        if node.child_count() == 0 && node.kind() != "comment" && !node.byte_range().is_empty() {
            out.push(node);
        }
        if cursor.goto_first_child() {
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                continue 'walk;
            }
            if !cursor.goto_parent() {
                break 'walk;
            }
        }
    }
    out
}

/// Whether `node` is the token `text` as written, not an identifier, literal
/// or string piece that happens to hold the same characters.
fn is(node: Node<'_>, source: &[u8], text: &str) -> bool {
    !node.is_named() && &source[node.byte_range()] == text.as_bytes()
}

/// Whether the text at `at`, after spaces, is an assignment operator (and not
/// `==` or `=>`).
fn assignment_at(source: &[u8], at: usize) -> bool {
    let rest = &source[at..];
    let rest = &rest[rest.iter().take_while(|b| b.is_ascii_whitespace()).count()..];
    ASSIGNMENTS.iter().any(|op| {
        rest.starts_with(op.as_bytes()) && !(*op == "=" && matches!(rest.get(1), Some(b'=' | b'>')))
    })
}

/// Whether `node` closes the callee of a call: an identifier or the `>` of
/// type arguments. Keywords (`if`, `while`, the `var` of a deconstruction)
/// are tokens of their own kinds.
fn ends_callee(node: Node<'_>, source: &[u8]) -> bool {
    node.kind() == "identifier"
        || (is(node, source, ">")
            && node
                .parent()
                .is_some_and(|p| p.kind() == "type_argument_list"))
}

/// The rewritten text, or `None` when `tree` (of `source`) holds neither form.
pub(crate) fn rewrite(root: Node<'_>, source: &str) -> Option<String> {
    let bytes = source.as_bytes();
    let tokens = leaves(root);
    let mut edits: Vec<(usize, &'static [u8])> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    for (i, &token) in tokens.iter().enumerate() {
        let next = tokens.get(i + 1).copied();
        if is(token, bytes, "(") {
            open.push(i);
        } else if is(token, bytes, ")") {
            let Some(start) = open.pop() else { continue };
            let assigned = assignment_at(bytes, token.end_byte());
            let has_arguments = start + 1 < i;
            let called = start
                .checked_sub(1)
                .is_some_and(|callee| ends_callee(tokens[callee], bytes));
            if assigned && has_arguments && called {
                edits.push((tokens[start].start_byte(), b"["));
                edits.push((token.start_byte(), b"]"));
            }
        } else if &bytes[token.byte_range()] == b"and"
            && next.is_some_and(|n| NOT_A_PATTERN.iter().any(|t| is(n, bytes, t)))
        {
            edits.push((token.start_byte(), b"an_"));
        }
    }
    if edits.is_empty() {
        return None;
    }
    let mut out = bytes.to_vec();
    for (at, with) in edits {
        out[at..at + with.len()].copy_from_slice(with);
    }
    // Only ASCII bytes replaced ASCII bytes of the same length.
    Some(String::from_utf8(out).expect("ASCII-for-ASCII rewrite keeps UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> tree_sitter::Tree {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_c_sharp::LANGUAGE.into())
            .unwrap();
        parser.parse(text, None).unwrap()
    }

    /// The rewrite of `text`, checked to keep its length and to parse cleanly.
    fn fixed(text: &str) -> Option<String> {
        let tree = parse(text);
        assert!(tree.root_node().has_error(), "already parses: {text}");
        let out = rewrite(tree.root_node(), text)?;
        assert_eq!(out.len(), text.len());
        assert!(!parse(&out).root_node().has_error(), "{out}");
        Some(out)
    }

    #[test]
    fn ref_returning_call_targets_become_element_access() {
        for (text, expected) in [
            (
                "class C { void M(int[] a, int i) { Unsafe.Add(ref a[0], i) = 1; } }",
                "class C { void M(int[] a, int i) { Unsafe.Add[ref a[0], i] = 1; } }",
            ),
            (
                "class C { void M(int[] a, int i) { Unsafe.Add(ref a[0], (nint)(uint)i++) |= F(i); } }",
                "class C { void M(int[] a, int i) { Unsafe.Add[ref a[0], (nint)(uint)i++] |= F(i); } }",
            ),
            (
                "class C { void M(int x) { Unsafe.As<byte, int>(ref x) = 1; } }",
                "class C { void M(int x) { Unsafe.As<byte, int>[ref x] = 1; } }",
            ),
            (
                "class C { void M(int x, int y) { y = R(x) = 2; } }",
                "class C { void M(int x, int y) { y = R[x] = 2; } }",
            ),
            // A `)` inside a character literal is not a token.
            (
                "class C { void M() { F(')') = 1; } }",
                "class C { void M() { F[')'] = 1; } }",
            ),
        ] {
            assert_eq!(fixed(text).as_deref(), Some(expected));
        }
    }

    #[test]
    fn and_before_a_non_pattern_token_becomes_an_identifier() {
        assert_eq!(
            fixed("class C { int M(object o) => o is string and ? and.Length : 0; }").as_deref(),
            Some("class C { int M(object o) => o is string an_ ? and.Length : 0; }")
        );
        assert_eq!(
            fixed("class C { void M(object o) { if (o is string and) { } } }").as_deref(),
            Some("class C { void M(object o) { if (o is string an_) { } } }")
        );
        // Comments and missing tokens are not the token that follows.
        assert_eq!(
            fixed("class C { int M(object o) => o is string and /* c */ ? 1 : 0; }").as_deref(),
            Some("class C { int M(object o) => o is string an_ /* c */ ? 1 : 0; }")
        );
        let text = "class C { void M(object o) { return o is string and } }";
        assert_eq!(
            rewrite(parse(text).root_node(), text).as_deref(),
            Some("class C { void M(object o) { return o is string an_ } }")
        );
    }

    #[test]
    fn other_errors_and_lookalikes_are_left_alone() {
        for text in [
            // No same-length element access for an empty argument list.
            "class C { void M() { R() = 1; } }",
            // Not a call: keywords, comparisons and deconstruction.
            "class C { void M() { if (x) = 1; } }",
            "class C { void M(int a, int b, int c) { a > (b) = c; } }",
            "class C { void M((int, int) p) { var (x, y) = p; } int }",
            "(x) = 1;",
            // A call followed by something other than an assignment.
            "class C { void M(int x) { F(x) == 1; } }",
            "class C { void M(int x) { F(x) => 1; } }",
            "class {\n",
            // A string or comment that looks like the form is not a token.
            "class C { void M() { var s = \"F(x) = 1\"; // G(y) = 2\n } int }",
        ] {
            let tree = parse(text);
            assert_eq!(rewrite(tree.root_node(), text), None, "{text}");
        }
    }

    #[test]
    fn the_pattern_combinator_is_kept() {
        let text =
            "class C { bool M(object o) => o is int and > 0 or string and { Length: 1 }; int }";
        let tree = parse(text);
        assert_eq!(rewrite(tree.root_node(), text), None);
    }
}
