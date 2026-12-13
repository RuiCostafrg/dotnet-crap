//! Same-length rewrites for four valid C# forms the pinned grammar rejects.
//!
//! The grammar's assignment target (`lvalue_expression`) has no invocation, so
//! an assignment to a ref-returning call (`Unsafe.Add(ref x, i) = v;`) is a
//! syntax error (tree-sitter-c-sharp#484). It reads `and` after a pattern as the
//! pattern combinator even where it can only be a designation
//! (`o is T and ? and.X : y`), and `async` at the start of an expression as the
//! modifier even where it can only be a name (`await async.M()`). It has no
//! C# 13 `allows ref struct` constraint. A file that still fails after conditional
//! compilation is resolved is rewritten in place:
//!
//! * the argument parentheses of a call that is directly followed by an
//!   assignment operator become brackets, so the target is an element access;
//! * an `and` followed by a token that cannot start a pattern becomes `an_`;
//! * an `async` followed by a token that cannot follow the modifier becomes
//!   `asyn_`;
//! * the spaces of an `allows ref struct` in a `where` clause become
//!   underscores, so the constraint is a type name.
//!
//! The rewrites keep every byte offset and line, add and remove no decision
//! point, and are only used when the rewritten text parses without errors. The
//! caller scores the rewritten tree against the text before rewriting, so
//! names, signatures and fingerprints read the tokens as written.
//!
//! A call with no arguments (`R() = v;`) has no same-length element access and
//! is left alone, so such a file still fails. So is a call of something named
//! `async` (`async(x)`), which starts like a lambda, and an `allows ref struct`
//! written with anything but single spaces, whose one token would fingerprint
//! differently from the three it stands for.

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

/// The C# 13 anti-constraint as it is rewritten, and what it is rewritten to.
const ALLOWS: &[u8] = b"allows ref struct";
const ALLOWS_NAME: &[u8] = b"allows_ref_struct";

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

/// Whether the `async` that ends at `at` is a name, not the modifier. The
/// modifier comes before a word (another modifier, a type, `delegate` or a
/// parameter) or a `(`; a name can come before an operator or a closing token.
/// Error recovery may split or skip those, so this reads the text.
fn async_is_name(source: &[u8], at: usize) -> bool {
    let mut rest = source[at..].trim_ascii_start();
    while let [b'/', kind @ (b'/' | b'*'), body @ ..] = rest {
        let end = if *kind == b'/' {
            body.iter().position(|b| matches!(b, b'\r' | b'\n'))
        } else {
            body.windows(2).position(|w| w == b"*/").map(|i| i + 2)
        };
        let Some(end) = end else { return false };
        rest = body[end..].trim_ascii_start();
    }
    let word = rest
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_' || !b.is_ascii())
        .count();
    match &rest[..word] {
        b"" => rest
            .first()
            .is_some_and(|b| b".,;:?!=<>+-*/%&|^)]}[".contains(b)),
        // Only a `with` expression: a type named `with` has a name after it.
        b"with" => rest[word..].trim_ascii_start().starts_with(b"{"),
        // Reserved words, so never a type or a parameter.
        word => [&b"is"[..], b"as", b"switch", b"in"].contains(&word),
    }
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

/// Whether `tokens[i..]` starts with an `allows ref struct` that ends a
/// constraint list. Only a declaration body or another `where` can follow it.
fn allows_ref_struct(tokens: &[Node<'_>], i: usize, source: &[u8]) -> bool {
    let &[allows, r#ref, r#struct, after, ..] = &tokens[i..] else {
        return false;
    };
    source[allows.start_byte()..].starts_with(ALLOWS)
        && &source[r#ref.byte_range()] == b"ref"
        && &source[r#struct.byte_range()] == b"struct"
        && r#struct.end_byte() == allows.start_byte() + ALLOWS.len()
        && ["{", ";", "=>", "where"]
            .iter()
            .any(|t| &source[after.byte_range()] == t.as_bytes())
}

/// The rewritten text, or `None` when `tree` (of `source`) holds none of the
/// forms.
pub(crate) fn rewrite(root: Node<'_>, source: &str) -> Option<String> {
    let bytes = source.as_bytes();
    let tokens = leaves(root);
    let mut edits: Vec<(usize, &'static [u8])> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    // Whether the token is in the constraint list of a `where T : ...`.
    let mut constraints = false;
    for (i, &token) in tokens.iter().enumerate() {
        let next = tokens.get(i + 1).copied();
        let text = &bytes[token.byte_range()];
        match text {
            b":" if i >= 2 && &bytes[tokens[i - 2].byte_range()] == b"where" => constraints = true,
            b"{" | b";" | b"=>" => constraints = false,
            _ => {}
        }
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
        } else if text == b"and"
            && next.is_some_and(|n| NOT_A_PATTERN.iter().any(|t| is(n, bytes, t)))
        {
            edits.push((token.start_byte(), b"an_"));
        } else if text == b"async" && async_is_name(bytes, token.end_byte()) {
            edits.push((token.start_byte(), b"asyn_"));
        } else if constraints
            && i > 0
            && (is(tokens[i - 1], bytes, ":") || is(tokens[i - 1], bytes, ","))
            && allows_ref_struct(&tokens, i, bytes)
        {
            edits.push((token.start_byte(), ALLOWS_NAME));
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
            assert_eq!(fixed(&wrap(text)), Some(wrap(expected)));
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
    fn allows_ref_struct_becomes_a_type_constraint() {
        for text in [
            "class C { void M<T>(ref T s) where T : I, allows ref struct => F(); }",
            "class C { void M<T>(ref T s) where T : new(), allows ref struct { } }",
            "class C { void M() { void L<T>(T t) where T : allows ref struct { } } }",
            "class C<T, U> where T : struct, I<int, T>, allows ref struct where U : allows ref struct { }",
            "delegate void D<T>(T x) where T : allows ref struct;",
            "interface I<T> where T : allows ref struct { void F(); }",
            // `where` is an ordinary type name here.
            "class C<T, U> where T : where, allows ref struct where U : I { }",
            "class C { abstract void M<T>() where T : A::B, allows ref struct /* c */ ; }",
        ] {
            let expected = text.replace("allows ref struct", "allows_ref_struct");
            assert_eq!(fixed(text), Some(expected));
        }
    }

    #[test]
    fn allows_outside_a_constraint_list_is_left_alone() {
        for text in [
            // Ordinary names, next to a `ref struct` or a `ref` argument.
            "class C { int allows; } ref struct S { } class {",
            "class C { void M(int allows) { F(allows, ref allows); } int }",
            "class C<T> where T : allows { } ref struct S { } class {",
            // Not a constraint list, or not the end of one.
            "class C : allows ref struct { }",
            "class C { void M() { F(x, allows ref struct); } }",
            "class C<T> where T : allows ref struct, I { }",
            "class C<T> where T : I allows ref struct { }",
            // Incomplete or longer words.
            "class C<T> where T : allows ref { }",
            "class C<T> where T : allows ref structs { }",
            "class C<T> where T : allows ref struct",
            // One token would not fingerprint like the three as written.
            "class C<T> where T : allows  ref struct { }",
            "class C<T> where T : allows ref\n struct { }",
            "class C<T> where T : allows /**/ ref struct { }",
            // Not a token.
            "class C { string s = \"where T : allows ref struct {\"; int }",
        ] {
            let tree = parse(text);
            assert!(tree.root_node().has_error(), "{text}");
            assert_eq!(rewrite(tree.root_node(), text), None, "{text}");
        }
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
