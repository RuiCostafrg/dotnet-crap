//! Same-length rewrites for valid C# the grammar rejects.
//!
//! The grammar reads `and` after a pattern as the pattern combinator even where
//! it can only be a designation (`o is T and ? and.X : y`), and `async` as the
//! modifier in some places where it can only be a name (`F(async => 1)`). A file
//! that fails to parse is rewritten in place:
//!
//! * an `and` followed by a token that cannot start a pattern becomes `an_`;
//! * an `async` followed by a token that cannot follow the modifier becomes
//!   `asyn_`.
//!
//! The rewrites keep every byte offset and line, add and remove no decision
//! point, and are only used when the rewritten text parses without errors. The
//! caller scores the rewritten tree against the text before rewriting, so
//! names, signatures and fingerprints read the tokens as written.
//!
//! A call of something named `async` (`async(x)`) starts like a lambda and is
//! left alone, so such a file still fails.
//!
//! Inside an `#if`, grammar 0.25.1 also reads the `@"` that ends the string
//! `"@"` as the start of a verbatim string, and gives an error that can span the
//! rest of the branch when a directive comes before the next quote.
//! [`hide_lone_at_signs`] replaces that `@` before a file is first parsed.

use crate::branches::is_extra;
use tree_sitter::Node;

/// Tokens that end an expression and therefore cannot start a pattern.
const NOT_A_PATTERN: &[&str] = &[
    ")", "]", "}", ";", ",", "&&", "||", "?", "??", "=>", ":", "==", "!=",
];

/// Visit the leaf tokens of a tree in source order, without comments, directives and the
/// zero-width (missing) nodes error recovery inserts.
fn for_each_leaf<'t>(root: Node<'t>, mut visit: impl FnMut(Node<'t>)) {
    let mut cursor = root.walk();
    'walk: loop {
        let node = cursor.node();
        let extra = is_extra(node);
        if node.child_count() == 0 && !extra && !node.byte_range().is_empty() {
            visit(node);
        }
        if !extra && cursor.goto_first_child() {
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
}

/// Whether `node` is the token `text` as written, not an identifier, literal
/// or string piece that happens to hold the same characters.
fn is(node: Node<'_>, source: &[u8], text: &str) -> bool {
    !node.is_named() && &source[node.byte_range()] == text.as_bytes()
}

/// `text` from its first byte outside blanks and comments, or `None` when a
/// comment has no end.
fn skip_blanks_and_comments(text: &[u8]) -> Option<&[u8]> {
    let mut rest = text.trim_ascii_start();
    while let [b'/', kind @ (b'/' | b'*'), body @ ..] = rest {
        let end = if *kind == b'/' {
            body.iter().position(|b| matches!(b, b'\r' | b'\n'))
        } else {
            body.windows(2).position(|w| w == b"*/").map(|i| i + 2)
        }?;
        rest = body[end..].trim_ascii_start();
    }
    Some(rest)
}

/// Whether the `async` that ends at `at` is a name, not the modifier. The
/// modifier comes before a word (another modifier, a type, `delegate` or a
/// parameter) or a `(`; a name can come before an operator or a closing token.
/// Error recovery may split or skip those, so this reads the text.
fn async_is_name(source: &[u8], at: usize) -> bool {
    let Some(rest) = skip_blanks_and_comments(&source[at..]) else {
        return false;
    };
    let word = rest
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_' || !b.is_ascii())
        .count();
    match &rest[..word] {
        b"" => rest
            .first()
            .is_some_and(|b| b".,;:?!=<>+-*/%&|^)]}[".contains(b)),
        // Only a `with` expression: a type named `with` has a name after it.
        b"with" => {
            skip_blanks_and_comments(&rest[word..]).is_some_and(|after| after.starts_with(b"{"))
        }
        // Reserved words, so never a type or a parameter.
        word => [&b"is"[..], b"as", b"switch", b"in"].contains(&word),
    }
}

/// `source` with the `@` of every string that holds nothing else but blanks
/// replaced, or `None` when there is none.
///
/// Only a quote and blanks before `@"` are looked for. That is a whole string
/// or text inside a longer string or a comment: no valid code has a closing
/// quote right before a verbatim string. So this needs no tree, and the tree of
/// the result has the shape that of the source should have.
pub(crate) fn hide_lone_at_signs(source: &str) -> Option<String> {
    let mut out: Option<Vec<u8>> = None;
    for (at, _) in source.match_indices("@\"") {
        let before =
            source[..at].trim_end_matches(|c: char| c.is_whitespace() && !matches!(c, '\r' | '\n'));
        if before.ends_with('"') {
            out.get_or_insert_with(|| source.as_bytes().to_vec())[at] = b'_';
        }
    }
    out.map(|bytes| String::from_utf8(bytes).expect("ASCII for ASCII keeps UTF-8"))
}

/// The rewritten text, or `None` when `tree` (of `source`) holds none of the
/// forms.
pub(crate) fn rewrite(root: Node<'_>, source: &str) -> Option<String> {
    let bytes = source.as_bytes();
    let mut out = None;
    // Only `and` needs the next leaf. Remember its final byte until then.
    let mut pending_and = None;
    for_each_leaf(root, |token| {
        if let Some(at) = pending_and.take() {
            if NOT_A_PATTERN.iter().any(|t| is(token, bytes, t)) {
                out.get_or_insert_with(|| bytes.to_vec())[at] = b'_';
            }
        }
        let end = token.end_byte();
        match &bytes[token.byte_range()] {
            b"and" => pending_and = Some(end - 1),
            b"async" if async_is_name(bytes, end) => {
                out.get_or_insert_with(|| bytes.to_vec())[end - 1] = b'_';
            }
            _ => {}
        }
    });
    out.map(|bytes| String::from_utf8(bytes).expect("ASCII-for-ASCII rewrite keeps UTF-8"))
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
    fn only_the_next_leaf_decides_each_and_rewrite() {
        let text = "class C { int F(object o) => o is int and > 0 ? 1 : 0;
            int G(object o) => o is string and /* c */ ? and.Length : 0;
            int H(int async) { return async; } }";
        let expected = text.replace("and /*", "an_ /*").replace("async", "asyn_");
        assert_eq!(fixed(text), Some(expected));
    }

    #[test]
    fn async_before_a_token_the_modifier_cannot_precede_becomes_an_identifier() {
        for (text, expected) in [
            ("await async.X();", "await asyn_.X();"),
            (
                "var x = (await async.X(o => o > 1)).Id;",
                "var x = (await asyn_.X(o => o > 1)).Id;",
            ),
            ("F(() => async.X());", "F(() => asyn_.X());"),
            ("F(() => async);", "F(() => asyn_);"),
            ("F(async => 1);", "F(asyn_ => 1);"),
            // The modifier before it is kept.
            (
                "F(async async => await async);",
                "F(async asyn_ => await asyn_);",
            ),
            ("async = 1;", "asyn_ = 1;"),
            ("async ??= 1;", "asyn_ ??= 1;"),
            ("async += 1;", "asyn_ += 1;"),
            ("async >>>= 1;", "asyn_ >>>= 1;"),
            ("return async;", "return asyn_;"),
            (
                "if (!async && async || x) F(async, 1);",
                "if (!asyn_ && asyn_ || x) F(asyn_, 1);",
            ),
            ("F(async: true);", "F(asyn_: true);"),
            (
                "F(async ? 1 : 2, async?.Y, async!.Y, async ?? z);",
                "F(asyn_ ? 1 : 2, asyn_?.Y, asyn_!.Y, asyn_ ?? z);",
            ),
            (
                "F(async[0], async++, async is 1, async as T);",
                "F(asyn_[0], asyn_++, asyn_ is 1, asyn_ as T);",
            ),
            (
                "F(async >= 1, async + 1, async * 2, async >> 1);",
                "F(asyn_ >= 1, asyn_ + 1, asyn_ * 2, asyn_ >> 1);",
            ),
            ("var x = async // (c)\r .Y;", "var x = asyn_ // (c)\r .Y;"),
            (
                "var x = async with { Y = 1 };",
                "var x = asyn_ with { Y = 1 };",
            ),
            ("if (async < 1) { }", "if (asyn_ < 1) { }"),
            (
                "var x = async /* c */ switch { 1 => 2 };",
                "var x = asyn_ /* c */ switch { 1 => 2 };",
            ),
            (
                "var x = async // (c)\n /**/ .Y;",
                "var x = asyn_ // (c)\n /**/ .Y;",
            ),
        ] {
            let wrap = |body: &str| format!("class C {{ async Task M() {{ {body} }} }}");
            let text = wrap(text);
            // Grammar 0.25.1 parses most of these itself, but another gap in the
            // file can still cause a rewrite, which must rename them correctly.
            let out = rewrite(parse(&text).root_node(), &text);
            assert_eq!(out, Some(wrap(expected)));
            assert!(!parse(&wrap(expected)).root_node().has_error(), "{text}");
        }
    }

    #[test]
    fn async_names_the_grammar_still_rejects_are_fixed() {
        for (text, expected) in [
            ("F(async => 1);", "F(asyn_ => 1);"),
            (
                "F(async async => await async);",
                "F(async asyn_ => await asyn_);",
            ),
            ("F(async: true);", "F(asyn_: true);"),
            (
                "var x = async with { Y = 1 };",
                "var x = asyn_ with { Y = 1 };",
            ),
            (
                "var x = async with /* . */ // .\n { Y = 1 };",
                "var x = asyn_ with /* . */ // .\n { Y = 1 };",
            ),
        ] {
            let wrap = |body: &str| format!("class C {{ async Task M() {{ {body} }} }}");
            assert_eq!(fixed(&wrap(text)), Some(wrap(expected)));
        }
    }

    #[test]
    fn a_string_of_one_at_sign_parses_in_a_branch() {
        for (text, expected) in [
            ("\"@\"", "\"_\""),
            ("\" \t@\"", "\" \t_\""),
            ("a + \"@\" + \"@\"u8", "a + \"_\" + \"_\"u8"),
        ] {
            let wrap = |body: &str| {
                format!("class C {{\n#if X\n object M() => {body};\n#endif\n int N() => 1; }}")
            };
            let hidden = hide_lone_at_signs(&wrap(text));
            assert_eq!(hidden.as_deref(), Some(&wrap(expected)[..]));
            assert!(!parse(&wrap(expected)).root_node().has_error(), "{text}");
        }
    }

    #[test]
    fn other_at_signs_are_kept() {
        for text in [
            "F(\"a\", @\"b\")",
            "\"a@\"",
            "'@'",
            "$\"{@\"b\"}\"",
            "\"a\"\n @\"b\"",
            "\"a\"\r\n@\"b\"",
            "@\"b\"",
        ] {
            assert_eq!(hide_lone_at_signs(text), None, "{text}");
        }
    }

    #[test]
    fn the_async_modifier_is_kept() {
        for member in [
            "async void M() { }",
            "async static Task<int> M() => 1;",
            "async (int, int) M() => x;",
            "public async partial Task M();",
            "void M() { F(async () => 1, async (x) => x, async x => x, async static x => x); }",
            "void M() { F(async delegate { }, async delegate (int x) { }, async int (x) => x); }",
            "void M() { async Task L() { } }",
            // Starts like a lambda, so it is not told apart.
            "void M() { async(1); }",
            // The same modifiers with a comment before the word that follows.
            "async /* . */ void M() { }",
            "async // .\n void M() { }",
            "async isolated M() { } async @is M() { } async with M() { }",
            "async with /* { */ M() { }",
            // Not a token.
            "string M() => \"async.X\" + $\"async.{x}async\"; // async.X",
        ] {
            let text = format!("class C {{ {member} int }}");
            let tree = parse(&text);
            assert!(tree.root_node().has_error());
            assert_eq!(rewrite(tree.root_node(), &text), None, "{text}");
        }
    }

    #[test]
    fn other_errors_and_lookalikes_are_left_alone() {
        for text in [
            // Native in the grammar since 0.25.
            "class C { void M(int[] a) { R() = 1; Unsafe.Add(ref a[0], 1) |= 2; } }",
            "class C { void M<T>(T t) where T : I, allows  ref\n struct { } }",
            // Assignments that are not valid, and a deconstruction.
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
