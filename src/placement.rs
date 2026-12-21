//! Where a conditional-compilation group may stand for its file to be scored as
//! written.
//!
//! `docs/PREPROCESSOR.md` promises that a file that parses as written is scored
//! as written and that only a file the parser rejects uses the conditional
//! compilation fallback. What "parses" means is fixed by the grammar the promise
//! was made with, tree-sitter-c-sharp 0.23.5, where a conditional was a node
//! that only some positions allowed. It rejected an `#if` that splits a
//! declaration (`int G()` then `#if X { return 1; } #else ; #endif`). Later
//! grammars accept a directive anywhere: 0.24 built a declaration without its
//! body, and since 0.25 directives are extras, like comments, that the parser
//! does not check at all. Scoring such a file as written would silently change
//! results, so a group outside these tables sends it to the fallback, exactly
//! like a file with a syntax error.
//!
//! # The allowlist
//!
//! `crate::branches` finds, for every branch of a group, the node that holds it
//! and the nodes it is made of, and asks [`allows`]. The tables were derived
//! mechanically from `src/node-types.json` of 0.23.5: for every named node type
//! that is not a supertype, take each `children` slot (unnamed, key `""`) and
//! each `fields` entry (key = field name), expand supertypes (`statement`,
//! `expression`, `declaration`, ...) to their concrete subtypes, and keep
//! `(parent kind, slot)` when the expansion contains `preproc_if`, or
//! `preproc_if_in_attribute_list` for the second table. Three entries differ:
//!
//! * 0.23.5's types also allow `expression_element`, the element of a collection
//!   expression, but its parser rejected a conditional there, so it is left out;
//! * `file_scoped_namespace_declaration` is added: up to 0.24 the declarations
//!   after a file-scoped namespace were children of the `compilation_unit`;
//! * `Name = value` in an attribute was an assignment inside its argument, and
//!   is an argument with a name since 0.25, so [`allows`] takes a whole argument
//!   of an attribute.
//!
//! The tables keep kinds that 0.25 no longer has; they never match.
//!
//! Other directives (`#region`, `#pragma`, `#nullable`, `#line`, `#define`,
//! `#undef`, `#error`, `#warning`) are accepted anywhere and are never checked.
//!
//! Further shape rules complete the picture:
//!
//! * A branch is made of whole nodes: a separator (`{ 1, #if X 2, 3, #endif }`)
//!   or one token of a construct never made up a branch.
//! * A group in an initializer must be its last element, after `{` or `,`.
//! * A group nested in an enum member or attribute list group is rejected.
//!
//! Anything not covered here needs the fallback, so an unknown placement can
//! only cost a second parse, never a wrongly shaped score.

use tree_sitter::Node;

/// `(parent kind, field name)` slots, sorted, where 0.23.5 allowed `preproc_if`.
/// An empty field name is an unnamed child.
const IF_SLOTS: &[(&str, &str)] = &[
    ("anonymous_object_creation_expression", ""),
    ("argument", ""),
    ("array_rank_specifier", ""),
    ("arrow_expression_clause", ""),
    ("as_expression", "left"),
    ("assignment_expression", "right"),
    ("attribute_argument", ""),
    ("await_expression", ""),
    ("binary_expression", "left"),
    ("binary_expression", "right"),
    ("block", ""),
    ("cast_expression", "value"),
    ("catch_filter_clause", ""),
    ("checked_expression", ""),
    ("compilation_unit", ""),
    ("conditional_access_expression", "condition"),
    ("conditional_expression", "alternative"),
    ("conditional_expression", "condition"),
    ("conditional_expression", "consequence"),
    ("declaration_list", ""),
    ("do_statement", "body"),
    ("do_statement", "condition"),
    ("element_access_expression", "expression"),
    ("enum_member_declaration", "value"),
    ("enum_member_declaration_list", ""),
    ("file_scoped_namespace_declaration", ""),
    ("fixed_statement", ""),
    ("for_statement", "body"),
    ("for_statement", "condition"),
    ("for_statement", "initializer"),
    ("for_statement", "update"),
    ("foreach_statement", "body"),
    ("foreach_statement", "left"),
    ("foreach_statement", "right"),
    ("from_clause", ""),
    ("global_statement", ""),
    ("goto_statement", ""),
    ("group_clause", ""),
    ("if_statement", "alternative"),
    ("if_statement", "condition"),
    ("if_statement", "consequence"),
    ("initializer_expression", ""),
    ("interpolation", ""),
    ("interpolation_alignment_clause", ""),
    ("invocation_expression", "function"),
    ("is_expression", "left"),
    ("is_pattern_expression", "expression"),
    ("join_clause", ""),
    ("labeled_statement", ""),
    ("lambda_expression", "body"),
    ("let_clause", ""),
    ("lock_statement", ""),
    ("makeref_expression", ""),
    ("member_access_expression", "expression"),
    ("order_by_clause", ""),
    ("parameter", ""),
    ("parenthesized_expression", ""),
    ("postfix_unary_expression", ""),
    ("prefix_unary_expression", ""),
    ("preproc_elif", ""),
    ("preproc_else", ""),
    ("preproc_if", ""),
    ("property_declaration", "value"),
    ("range_expression", ""),
    ("ref_expression", ""),
    ("reftype_expression", ""),
    ("refvalue_expression", "value"),
    ("relational_pattern", ""),
    ("return_statement", ""),
    ("select_clause", ""),
    ("spread_element", ""),
    ("subpattern", ""),
    ("switch_expression", ""),
    ("switch_expression_arm", ""),
    ("switch_section", ""),
    ("switch_statement", "value"),
    ("throw_expression", ""),
    ("throw_statement", ""),
    ("using_statement", ""),
    ("using_statement", "body"),
    ("variable_declarator", ""),
    ("when_clause", ""),
    ("where_clause", ""),
    ("while_statement", "body"),
    ("while_statement", "condition"),
    ("with_expression", ""),
    ("with_initializer", ""),
    ("yield_statement", ""),
];

/// Parent kinds, sorted, where 0.23.5 allowed `preproc_if_in_attribute_list`
/// as an unnamed child.
const ATTRIBUTE_LIST_PARENTS: &[&str] = &[
    "accessor_declaration",
    "bracketed_parameter_list",
    "class_declaration",
    "constructor_declaration",
    "conversion_operator_declaration",
    "delegate_declaration",
    "destructor_declaration",
    "enum_declaration",
    "enum_member_declaration",
    "event_declaration",
    "event_field_declaration",
    "field_declaration",
    "indexer_declaration",
    "interface_declaration",
    "lambda_expression",
    "local_function_statement",
    "method_declaration",
    "operator_declaration",
    "parameter",
    "parameter_list",
    "property_declaration",
    "record_declaration",
    "struct_declaration",
    "type_parameter",
];

/// Whether 0.23.5 allowed a conditional among the attribute lists of a `parent`.
pub(crate) fn allows_attributes(parent: &str) -> bool {
    ATTRIBUTE_LIST_PARENTS.binary_search(&parent).is_ok()
}

/// Whether 0.23.5 allowed a conditional in `field` of a `parent` node with
/// `nodes` as one branch; no nodes for a group whose branches are all empty.
pub(crate) fn allows(parent: &str, field: &str, nodes: &[Node<'_>]) -> bool {
    if !nodes.is_empty() && nodes.iter().all(|n| n.kind() == "attribute_list") {
        return field.is_empty() && allows_attributes(parent);
    }
    if let ("attribute_argument_list", "", [argument]) = (parent, field, nodes) {
        let mut cursor = argument.walk();
        let named = argument.children(&mut cursor).any(|n| n.kind() == ":");
        return argument.kind() == "attribute_argument" && !named;
    }
    // A token of its own (`,`, `;`, `{`, `else`, `=`) and these parts of a
    // declaration never made up a branch.
    let whole = |n: &Node<'_>| {
        n.is_named()
            && !matches!(
                n.kind(),
                "attribute_list" | "modifier" | "arrow_expression_clause"
            )
    };
    IF_SLOTS.binary_search(&(parent, field)).is_ok()
        && (field.is_empty() || nodes.len() == 1)
        && nodes.iter().all(whole)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::branches::Variants;
    use tree_sitter::Parser;

    fn tree(source: &str) -> tree_sitter::Tree {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_c_sharp::LANGUAGE.into())
            .expect("C# grammar");
        parser.parse(source, None).expect("tree")
    }

    /// Run the check on a tree that must be free of syntax errors.
    fn misplaced_in(source: &str) -> bool {
        let tree = tree(source);
        assert!(
            !tree.root_node().has_error(),
            "fixture must parse: {source}"
        );
        misplaced(source, tree)
    }

    fn misplaced(source: &str, first: tree_sitter::Tree) -> bool {
        let all = Variants::read(source, first, true, |text| Some(tree(text)));
        assert!(!all.has_error(), "every branch must parse: {source}");
        let joined = all.join();
        !joined.misplaced().is_empty()
    }

    #[test]
    fn tables_are_sorted_for_binary_search() {
        assert!(IF_SLOTS.windows(2).all(|w| w[0] < w[1]));
        assert!(ATTRIBUTE_LIST_PARENTS.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn tables_exclude_the_parents_only_024_allows() {
        for parent in [
            "method_declaration",
            "constructor_declaration",
            "destructor_declaration",
            "operator_declaration",
            "conversion_operator_declaration",
            "accessor_declaration",
            "local_function_statement",
            "collection_expression",
        ] {
            assert!(
                !IF_SLOTS.iter().any(|&(p, _)| p == parent),
                "{parent} must not be allowed"
            );
        }
        // `if_statement` is allowed through its fields only.
        assert!(IF_SLOTS
            .iter()
            .any(|&(p, f)| p == "if_statement" && f == "alternative"));
        assert!(!IF_SLOTS.contains(&("if_statement", "")));
        assert!(!ATTRIBUTE_LIST_PARENTS.contains(&"extension_declaration"));
        assert!(!ATTRIBUTE_LIST_PARENTS.contains(&"receiver_parameter"));
    }

    #[test]
    fn a_split_method_body_is_misplaced() {
        assert!(misplaced_in(
            "class B {\n int G()\n#if X\n { return 1; }\n#else\n ;\n#endif\n}\n"
        ));
    }

    /// Each of these parses with grammar 0.24.0 and was a syntax error with
    /// 0.23.5 (checked against both when the table was written).
    #[test]
    fn declarations_and_bodies_that_0235_rejected_are_misplaced() {
        for source in [
            // A local function, an accessor, a destructor and an operator whose
            // body differs per branch.
            "class B { void F() {\n void L()\n#if X\n { }\n#else\n ;\n#endif\n} }\n",
            "class B { int P { get\n#if X\n { return 1; }\n#else\n ;\n#endif\n } }\n",
            "class B { ~B()\n#if X\n { }\n#else\n ;\n#endif\n}\n",
            "class B { public static B operator +(B x, B y)\n#if X\n { return x; }\n#else\n => y;\n#endif\n}\n",
            "class B { void M()\n#if A\n { }\n#else\n => x();\n#endif\n}\n",
            // The `;` of a conditional's last operand sits inside each branch.
            "class B { int F(bool c, int a, int d) {\n return c ? a :\n#if X\n a;\n#else\n d;\n#endif\n} }\n",
            // An empty conditional between initializer elements, no comma around it.
            "class B { int[] F() { return new int[] { 1,\n#if X\n#endif\n 2, 3 }; } }\n",
            // An `else` branch that lives inside the conditional.
            "class B { void F() { if (a) { b(); }\n#if X\n else if (c) { d(); }\n#endif\n else { e(); } } }\n",
        ] {
            assert!(misplaced_in(source), "{source}");
        }
    }

    #[test]
    fn an_else_inside_a_conditional_after_an_if_statement_is_misplaced() {
        assert!(misplaced_in(
            "class B { void F(int x) {\n if (x > 0) { a(); }\n#if X\n else { b(); }\n#endif\n} }\n"
        ));
    }

    #[test]
    fn a_conditional_collection_or_initializer_element_list_is_misplaced() {
        assert!(misplaced_in(
            "class B { int[] F() { int[] a = [\n#if X\n 1, 2,\n#endif\n 3 ]; return a; } }\n"
        ));
        assert!(misplaced_in(
            "class B { int[] F() { return new int[] {\n#if X\n 1,\n 2,\n#endif\n 3 }; } }\n"
        ));
    }

    #[test]
    fn a_conditional_around_whole_members_is_not_misplaced() {
        assert!(!misplaced_in(
            "class B {\n#if X\n int G() { return 1; }\n#else\n int G() { return 2; }\n#endif\n}\n"
        ));
        assert!(!misplaced_in(
            "#if X\nusing System;\n#endif\nnamespace N {\n#if X\n class C { }\n#endif\n}\n"
        ));
    }

    #[test]
    fn a_conditional_around_whole_statements_is_not_misplaced() {
        assert!(!misplaced_in(
            "class B { void F(int x) {\n#if X\n a();\n#elif Y\n b();\n#else\n c();\n#endif\n if (x > 0) a();\n} }\n"
        ));
        // `else` outside the conditional: the conditional is the alternative.
        assert!(!misplaced_in(
            "class B { void F(int x) {\n if (x > 0) { a(); }\n else\n#if X\n { b(); }\n#else\n { c(); }\n#endif\n} }\n"
        ));
    }

    #[test]
    fn a_conditional_expression_or_single_element_is_not_misplaced() {
        assert!(!misplaced_in(
            "class B { int F() =>\n#if X\n 1\n#else\n 2\n#endif\n ; }\n"
        ));
        assert!(!misplaced_in(
            "class B { int[] F() { return new int[] {\n 1,\n#if X\n 2\n#endif\n }; } }\n"
        ));
    }

    #[test]
    fn nested_conditionals_follow_their_enclosing_one() {
        assert!(!misplaced_in(
            "class B {\n#if X\n#if Y\n int G() { return 1; }\n#endif\n int H() { return 2; }\n#endif\n}\n"
        ));
        // A split declaration stays misplaced when it is itself nested.
        assert!(misplaced_in(
            "class B {\n#if X\n int G()\n#if Y\n { return 1; }\n#else\n ;\n#endif\n#endif\n}\n"
        ));
    }

    #[test]
    fn attribute_list_conditionals_on_whole_declarations_are_not_misplaced() {
        assert!(!misplaced_in(
            "class B {\n#if X\n [Obsolete]\n#endif\n int G() { return 1; }\n}\n"
        ));
    }

    #[test]
    fn extras_are_accepted_anywhere() {
        assert!(!misplaced_in(
            "class B {\n#region R\n int G()\n#pragma warning disable 1\n { return 1; }\n#endregion\n}\n"
        ));
    }

    #[test]
    fn resolving_leaves_no_directive_for_the_second_parse() {
        // `resolve` blanks every directive line it reads as code, so the tree
        // of the resolved text needs no second placement check.
        let source = "class B {\n int G()\n#if X\n { return 1; }\n#else\n ;\n#endif\n#region R\n#endregion\n}\n";
        let resolved = crate::preprocess::resolve(source, &Default::default()).expect("resolves");
        assert!(!resolved.contains('#'));
        assert!(!misplaced_in(&resolved));
    }
}
