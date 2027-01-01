//! Syntax traversal and CRAP scoring of C# callables.

use crate::branches::{directive_word, is_extra, Cursor, View};
use crate::error::{fail, ErrorKind, OptionExt, Result};
use crate::Item;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, num::NonZeroU16, ops::Range};
use tree_sitter::{Language, Node, TreeCursor};

/// Recognize implemented callable bodies, leaving explicit property/indexer accessors separate.
fn callable(n: Node<'_>) -> bool {
    matches!(
        n.kind(),
        "method_declaration"
            | "constructor_declaration"
            | "operator_declaration"
            | "conversion_operator_declaration"
            | "destructor_declaration"
            | "local_function_statement"
            | "accessor_declaration"
            | "lambda_expression"
            | "anonymous_method_expression"
    ) && (n.child_by_field_name("body").is_some() || n.kind() == "anonymous_method_expression")
        // Expression-bodied indexers store their arrow clause in `value`, not `body`.
        // Indexers with explicit accessors have no direct body; their accessors are callables.
        || matches!(n.kind(), "property_declaration" | "indexer_declaration")
            && n.child_by_field_name("value")
                .is_some_and(|v| v.kind() == "arrow_expression_clause")
}
/// Collapse whitespace in a syntax node's spelling without semantic type normalization.
fn normalized_text(n: Node<'_>, source: &str) -> String {
    n.utf8_text(source.as_bytes())
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
/// Collect ordered parameter types, omitting parameter names and modifiers.
/// Ordinary parameters wrap their type in `parameter`; `params` arrays expose
/// `type` directly on the list.
fn parameter_types(list: Option<Node<'_>>, source: &str) -> String {
    let Some(list) = list else {
        return String::new();
    };
    let mut types = Vec::new();
    for i in 0..list.child_count() {
        let Some(child) = list.child(i) else {
            continue;
        };
        // A directive after a type carries the type's field.
        if is_extra(child) {
            continue;
        }
        let ty = if child.kind() == "parameter" {
            child.child_by_field_name("type")
        } else {
            (list.field_name_for_child(i) == Some("type")).then_some(child)
        };
        if let Some(ty) = ty {
            types.push(normalized_text(ty, source));
        }
    }
    types.join(",")
}
/// Preserve the checked modifier when naming arithmetic and conversion operators.
fn checked_prefix(n: Node<'_>) -> &'static str {
    let mut c = n.walk();
    if n.children(&mut c).any(|child| child.kind() == "checked") {
        "checked "
    } else {
        ""
    }
}
/// Derive display names from syntax, including operator signatures and indexer types.
/// These names are not compilation-resolved or globally qualified overload identities.
fn callable_name(n: Node<'_>, source: &str) -> String {
    match n.kind() {
        "operator_declaration" => format!(
            "operator {}{}({})",
            checked_prefix(n),
            n.child_by_field_name("operator")
                .map(|x| normalized_text(x, source))
                .unwrap_or_default(),
            parameter_types(n.child_by_field_name("parameters"), source)
        ),
        "conversion_operator_declaration" => {
            let mut c = n.walk();
            let direction = n
                .children(&mut c)
                .map(|x| x.kind())
                .find(|k| matches!(*k, "implicit" | "explicit"))
                .unwrap_or("conversion");
            format!(
                "{direction} operator {}{}({})",
                checked_prefix(n),
                n.child_by_field_name("type")
                    .map(|x| normalized_text(x, source))
                    .unwrap_or_default(),
                parameter_types(n.child_by_field_name("parameters"), source)
            )
        }
        "destructor_declaration" => format!(
            "~{}",
            n.child_by_field_name("name")
                .map(|x| normalized_text(x, source))
                .unwrap_or_default()
        ),
        "indexer_declaration" => format!(
            "this[{}]",
            parameter_types(n.child_by_field_name("parameters"), source)
        ),
        _ => n
            .child_by_field_name("name")
            .and_then(|x| x.utf8_text(source.as_bytes()).ok())
            .unwrap_or(n.kind())
            .to_owned(),
    }
}
/// Most enclosing scope segments kept in an item's `scope`, innermost last. It
/// bounds the text per callable: a method holding thousands of nested lambdas
/// would otherwise give each one a scope as long as its nesting depth.
const MAX_SCOPE_SEGMENTS: usize = 64;

/// Role of a syntax node as an enclosing scope of the callables inside it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ScopeKind {
    None,
    /// `namespace N { }` or `namespace N;`: encloses its declarations.
    Namespace,
    /// Class, struct, record, interface, enum, union or extension block.
    Type,
    /// Property, indexer or event, whose accessors are callables.
    Member,
}

/// Scope role of a node kind name.
fn scope_kind(name: &str) -> ScopeKind {
    match name {
        "namespace_declaration" | "file_scoped_namespace_declaration" => ScopeKind::Namespace,
        "class_declaration"
        | "struct_declaration"
        | "record_declaration"
        | "interface_declaration"
        | "enum_declaration"
        | "union_declaration"
        | "extension_declaration" => ScopeKind::Type,
        "property_declaration" | "indexer_declaration" | "event_declaration" => ScopeKind::Member,
        _ => ScopeKind::None,
    }
}

/// One enclosing scope while a traversal is below it.
struct Scope {
    /// Depth at which a traversal drops this scope again.
    depth: usize,
    segment: String,
}

/// A type's name with its generic arity, as in ``Foo`2``. An extension block has no name.
fn type_segment(n: Node<'_>, source: &str) -> String {
    let name = n
        .child_by_field_name("name")
        .map_or_else(|| "extension".to_owned(), |x| normalized_text(x, source));
    let mut c = n.walk();
    let arity = n
        .children(&mut c)
        .find(|child| child.kind() == "type_parameter_list")
        .map_or(0, |list| {
            let mut c = list.walk();
            let count = list
                .named_children(&mut c)
                .filter(|p| p.kind() == "type_parameter")
                .count();
            count
        });
    if arity == 0 {
        name
    } else {
        format!("{name}`{arity}")
    }
}

/// The scope a node opens for what is inside it. `known_name` is the display
/// name when the node is a callable, whose nested callables it encloses.
fn scope_for(
    kind: ScopeKind,
    known_name: Option<&str>,
    n: Node<'_>,
    source: &str,
) -> Option<String> {
    match kind {
        ScopeKind::None => known_name.map(str::to_owned),
        ScopeKind::Namespace => n
            .child_by_field_name("name")
            .map(|x| normalized_text(x, source)),
        ScopeKind::Type => Some(type_segment(n, source)),
        ScopeKind::Member => {
            Some(known_name.map_or_else(|| callable_name(n, source), str::to_owned))
        }
    }
}

/// Join the innermost [`MAX_SCOPE_SEGMENTS`] scopes with `.`.
fn join_scopes(scopes: &[Scope]) -> String {
    scopes[scopes.len().saturating_sub(MAX_SCOPE_SEGMENTS)..]
        .iter()
        .map(|s| s.segment.as_str())
        .collect::<Vec<_>>()
        .join(".")
}

/// Open the scope of `n`, if it has one, at `depth`; `known_name` is as for
/// [`scope_for`].
fn open_scope(
    scopes: &mut Vec<Scope>,
    kind: ScopeKind,
    known_name: Option<&str>,
    n: Node<'_>,
    source: &str,
    depth: usize,
) {
    if let Some(segment) = scope_for(kind, known_name, n, source) {
        scopes.push(Scope { depth, segment });
    }
}

/// Name plus parameter types, as `Parse(string,int)`. Operator, conversion and
/// indexer names already spell their parameter types, and properties have none.
fn signature(n: Node<'_>, name: &str, source: &str) -> String {
    match n.kind() {
        "operator_declaration"
        | "conversion_operator_declaration"
        | "indexer_declaration"
        | "property_declaration" => name.to_owned(),
        _ => format!(
            "{name}({})",
            parameter_types(n.child_by_field_name("parameters"), source)
        ),
    }
}

/// Hash a callable's leaf tokens in order, skipping comments, with single spaces
/// between tokens, so whitespace and comments do not matter and any token does.
///
/// The callable's own name, when an identifier, is left out so that renaming it
/// alone keeps the fingerprint; the baseline matcher relies on that to follow a
/// renamed callable. Operators, accessors and other callables whose name is not
/// an identifier keep it.
///
/// A directly nested callable contributes its own fingerprint as one token in
/// place of its tokens. Every token is then read and hashed once, by its innermost
/// callable, where hashing each callable's whole subtree would repeat the work
/// for every level of nesting. `nested` maps callable node ids to indices of
/// `items`, whose fingerprints must already be set for nested callables.
///
/// Baselines store these hashes, so tokens are cut as the grammars up to 0.24
/// cut them: a directive's `#` and name are one token, its free text runs to the
/// end of its line, a verbatim string is one token, and the text of a raw
/// string with several `$` is cut before each run of `{`.
fn fingerprint<'t>(
    view: View<'t>,
    root: Node<'t>,
    source: &str,
    nested: &HashMap<usize, usize>,
    items: &[Item],
) -> String {
    let mut hasher = Sha256::new();
    let mut first = true;
    let mut token = |text: &[u8]| {
        if !first {
            hasher.update(b" ");
        }
        first = false;
        hasher.update(text);
    };
    let own_name = root
        .child_by_field_name("name")
        .filter(|name| name.kind() == "identifier")
        .map(|name| name.id());
    let mut cursor = view.cursor(root);
    // The name of the directive whose `#` was just read.
    let mut directive: Option<&str> = None;
    let mut named = false;
    // The end of the last directive's free text.
    let mut covered = 0;
    'walk: loop {
        let node = cursor.node();
        let mut descend = true;
        let kind = node.kind();
        if node.start_byte() < covered {
            // Text that the directive's free text took in.
            descend = false;
        } else if let Some(name) = directive.take() {
            // An `#else` was parsed as an `#if` with a made-up condition.
            descend = name != "else";
            named = descend;
        } else if named {
            // The directive's name, already part of the `#` token.
            named = false;
            descend = false;
        } else if matches!(kind, "comment" | "documentation_comment") || Some(node.id()) == own_name
        {
            descend = false;
        } else if kind == "#" && !node.is_named() {
            let (range, name) = directive_word(source, node.start_byte());
            token(&source.as_bytes()[range]);
            directive = Some(name);
        } else if kind == "preproc_arg" {
            let (texts, end) = directive_argument(&source.as_bytes()[node.start_byte()..]);
            for text in texts {
                token(text);
            }
            covered = node.start_byte() + end;
            descend = false;
        } else if kind == "string_content"
            && node
                .parent()
                .is_some_and(|s| source[s.start_byte()..].starts_with("$$"))
        {
            let text = &source.as_bytes()[node.byte_range()];
            let mut start = 0;
            for i in 1..text.len() {
                if text[i] == b'{' && text[i - 1] != b'{' {
                    token(&text[start..i]);
                    start = i;
                }
            }
            token(&text[start..]);
            descend = false;
        } else if kind == "verbatim_string_literal" {
            token(&source.as_bytes()[node.byte_range()]);
            descend = false;
        } else if let Some(&i) = nested.get(&node.id()).filter(|_| node.id() != root.id()) {
            token(items[i].fingerprint.as_bytes());
            descend = false;
        } else if node.child_count() == 0 {
            token(&source.as_bytes()[node.byte_range()]);
        }
        if descend && cursor.goto_first_child() {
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
    hex::encode(hasher.finalize())
}

/// The free text of a directive as grammars up to 0.24 cut it, from the start of
/// `rest`: tokens that run to the line break, but over a `\` or `/` that ends a
/// line, with `/* */` comments between them left out. Returns the tokens and
/// where the text ends.
fn directive_argument(rest: &[u8]) -> (Vec<&[u8]>, usize) {
    let mut tokens = Vec::new();
    let mut at = 0;
    loop {
        if rest[at..].starts_with(b"/*") {
            let Some(close) = rest[at + 2..].windows(2).position(|w| w == b"*/") else {
                return (tokens, rest.len());
            };
            at += close + 4;
            while matches!(rest.get(at), Some(b' ' | b'\t' | b'\r')) {
                at += 1;
            }
            continue;
        }
        let start = at;
        while let Some(&byte) = rest.get(at) {
            let next = rest.get(at + 1).copied();
            at += match (byte, next) {
                (b'\n', _) | (b'/', Some(b'*') | None) => break,
                (b'/', Some(_)) => 2,
                (b'\\', Some(b'\n')) => 2,
                (b'\\', Some(b'\r')) if rest.get(at + 2) == Some(&b'\n') => 3,
                _ => 1,
            };
        }
        if at > start {
            tokens.push(&rest[start..at]);
        }
        if !rest[at..].starts_with(b"/*") {
            return (tokens, at);
        }
    }
}

/// Finish the identity of a file's callables, given their nodes in item order:
/// fingerprints, innermost first, and occurrence numbers in scan order.
fn seal<'t>(view: View<'t>, nodes: &[Node<'t>], items: &mut [Item], source: &str) {
    debug_assert_eq!(nodes.len(), items.len());
    let nested: HashMap<usize, usize> =
        nodes.iter().enumerate().map(|(i, n)| (n.id(), i)).collect();
    // A nested callable follows its enclosing callable in pre-order, so walking
    // backwards finishes it first.
    for i in (0..nodes.len()).rev() {
        let digest = fingerprint(view, nodes[i], source, &nested, items);
        items[i].fingerprint = digest;
    }
    let occurrences: Vec<usize> = {
        let mut seen: HashMap<(&str, &str, &str), usize> = HashMap::new();
        items
            .iter()
            .map(|item| {
                let count = seen
                    .entry((&item.kind, &item.scope, &item.signature))
                    .or_insert(0);
                *count += 1;
                *count - 1
            })
            .collect()
    };
    for (item, occurrence) in items.iter_mut().zip(occurrences) {
        item.occurrence = occurrence;
    }
}
/// Return this node's direct contribution under the documented complexity convention.
fn decision(n: Node<'_>, source: &str) -> u32 {
    match n.kind() {
        "if_statement"
        | "for_statement"
        | "foreach_statement"
        | "while_statement"
        | "do_statement"
        | "catch_clause"
        | "conditional_expression"
        | "when_clause"
        | "and_pattern"
        | "or_pattern" => 1,
        "switch_section" => {
            let mut c = n.walk();
            let result = n
                .children(&mut c)
                .filter(|child| child.kind() == "case")
                .count() as u32;
            result
        }
        "switch_expression_arm" => {
            let mut c = n.walk();
            let result = u32::from(
                n.named_children(&mut c)
                    .next()
                    .is_none_or(|child| child.kind() != "discard"),
            );
            result
        }
        "binary_expression" | "assignment_expression" => {
            let mut c = n.walk();
            let result = u32::from(n.children(&mut c).any(|x| {
                matches!(
                    x.utf8_text(source.as_bytes()).unwrap_or(""),
                    "&&" | "||" | "??" | "??="
                )
            }));
            result
        }
        _ => 0,
    }
}
/// Per-file coverage evidence indexed for logarithmic range counts.
///
/// `lines` holds every covered line number once in ascending order and
/// `hit_prefix[i]` holds how many of `lines[..i]` have a positive hit count.
/// A callable therefore costs O(log P) per queried interval instead of walking
/// every coverage point in its span, which made deeply nested callables
/// quadratic in the number of points.
pub(crate) struct CoverageIndex {
    /// Covered line numbers in ascending order.
    lines: Vec<usize>,
    /// Prefix sums of `hits > 0` over `lines`, with `hit_prefix.len() == lines.len() + 1`.
    hit_prefix: Vec<usize>,
}

impl CoverageIndex {
    /// Build a sorted line index and its positive-hit prefix sums from coverage points.
    pub(crate) fn new(points: impl IntoIterator<Item = (usize, u64)>) -> Self {
        let mut points: Vec<(usize, u64)> = points.into_iter().collect();
        points.sort_unstable_by_key(|&(line, _)| line);
        let mut lines = Vec::with_capacity(points.len());
        let mut hit_prefix = Vec::with_capacity(points.len() + 1);
        hit_prefix.push(0);
        for (line, hits) in points {
            lines.push(line);
            hit_prefix.push(hit_prefix[hit_prefix.len() - 1] + usize::from(hits > 0));
        }
        Self { lines, hit_prefix }
    }

    /// Whether `line` has a coverage point.
    fn contains(&self, line: usize) -> bool {
        self.lines.binary_search(&line).is_ok()
    }

    /// Count coverage points with `a <= line <= b`, and how many of them have hits > 0.
    /// Callers guarantee `a <= b` (callable spans and clipped non-empty ranges).
    fn count(&self, a: usize, b: usize) -> (usize, usize) {
        let lo = self.lines.partition_point(|&line| line < a);
        let hi = self.lines.partition_point(|&line| line <= b);
        (hi - lo, self.hit_prefix[hi] - self.hit_prefix[lo])
    }
}

/// Sort and merge excluded line intervals into disjoint ascending ranges.
fn merge_ranges(ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    let mut ranges = ranges;
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in ranges {
        if let Some(last) = merged.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    merged
}

/// In the disjoint output of `merge_ranges`, only the first range ending
/// at or after this line can contain it. Queries may arrive in any order.
fn in_merged_ranges(ranges: &[(usize, usize)], line: usize) -> bool {
    let i = ranges.partition_point(|&(_, end)| end < line);
    ranges.get(i).is_some_and(|&(start, _)| start <= line)
}

/// Count included and hit coverage points for one callable span.
/// `ranges` must be merged and disjoint; intervals are clipped to the span so
/// nested callable evidence is removed exactly once.
fn span_counts(
    c: &CoverageIndex,
    start: usize,
    end: usize,
    ranges: &[(usize, usize)],
) -> (usize, usize) {
    let (mut total, mut hit) = c.count(start, end);
    for &(range_start, range_end) in ranges {
        let range_start = range_start.max(start);
        let range_end = range_end.min(end);
        if range_start <= range_end {
            let (excluded_total, excluded_hit) = c.count(range_start, range_end);
            debug_assert!(excluded_total <= total && excluded_hit <= hit);
            total -= excluded_total;
            hit -= excluded_hit;
        }
    }
    (total, hit)
}

/// Return the hit fraction for one callable, or `None` when it owns no points.
fn span_coverage(
    c: &CoverageIndex,
    start: usize,
    end: usize,
    ranges: &[(usize, usize)],
) -> Option<f64> {
    let (total, hit) = span_counts(c, start, end, ranges);
    (total > 0).then_some(hit as f64 / total as f64)
}

/// Count the points, and those with hits, on the lines where `callable_node`
/// has code of its own. This is the fallback for a callable whose every point
/// lies in a nested callable's line span, such as a method and a lambda written
/// on one line.
///
/// Comments, closing brackets, `;` and `,` do not make a line the callable's
/// own: the `});` after a multi-line lambda says nothing about where the
/// enclosing code ran.
fn own_line_counts(view: View<'_>, callable_node: Node<'_>, cov: &CoverageIndex) -> (usize, usize) {
    let (start, end) = (view.start(callable_node), view.end(callable_node));
    if cov.count(start.row + 1, end.row + 1).0 == 0 {
        return (0, 0);
    }
    let mut lines = std::collections::BTreeSet::new();
    let mut cursor = view.cursor(callable_node);
    // The root is never skipped, so a callable's walk ends at the nested ones
    // and walking every callable of a file visits each node once.
    let mut enter = cursor.goto_first_child();
    while enter {
        let node = cursor.node();
        let skipped = callable(node)
            || matches!(
                node.kind(),
                "comment" | "documentation_comment" | ")" | "]" | "}" | ";" | ","
            );
        if !skipped {
            if cursor.goto_first_child() {
                continue;
            }
            lines.extend(view.start(node).row + 1..=view.end(node).row + 1);
        }
        while !cursor.goto_next_sibling() {
            enter = cursor.goto_parent();
            if !enter {
                break;
            }
        }
    }
    lines.into_iter().fold((0, 0), |(total, hit), line| {
        let (point, covered) = cov.count(line, line);
        (total + point, hit + covered)
    })
}

/// Give each item without coverage the points on its own lines, if any.
fn cover_shared_lines(
    view: View<'_>,
    nodes: &[Node<'_>],
    items: &mut [Item],
    cov: Option<&CoverageIndex>,
) {
    let Some(cov) = cov else { return };
    for (item, &node) in items.iter_mut().zip(nodes) {
        if item.coverage.is_none() {
            let (total, hit) = own_line_counts(view, node, cov);
            if total > 0 {
                set_coverage(item, hit as f64 / total as f64);
            }
        }
    }
}

/// Record `coverage` and the CRAP score it gives.
fn set_coverage(item: &mut Item, coverage: f64) {
    let missed = 1.0 - coverage;
    item.coverage = Some(coverage);
    item.crap = f64::from(item.complexity).powi(2) * missed.powi(3) + f64::from(item.complexity);
}

/// A preprocessor directive's `condition` expression, which the compiler
/// evaluates before the program runs and so contributes no decision point.
fn directive_condition(n: Node<'_>) -> Option<Node<'_>> {
    if n.kind() == "preproc_if" {
        n.child_by_field_name("condition")
    } else {
        None
    }
}

/// Whether `child` is the compile-time condition of `parent`, which scoring
/// must skip while still visiting the directive's branch content.
fn is_directive_condition(parent: Node<'_>, child: Node<'_>) -> bool {
    directive_condition(parent).is_some_and(|condition| condition.id() == child.id())
}

/// Syntactic role of a node kind, as the string comparisons in [`callable`] and
/// [`decision`] classify it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Class {
    Other,
    /// A callable only when it has a `body` field.
    CallableWithBody,
    /// `anonymous_method_expression`: always a callable.
    AnonymousMethod,
    /// Property or indexer: a callable when its `value` is an arrow clause.
    CallableWithArrowValue,
    Arrow,
    /// Contributes exactly one decision.
    Decision,
    /// Contributes one decision per `case` token among its children.
    SwitchSection,
    /// Contributes one decision unless its pattern is a discard.
    SwitchArm,
    /// `binary_expression` or `assignment_expression`: one decision for a logical operator.
    Operation,
    Case,
    Discard,
    LogicalOperator,
    /// `preproc_if`: its `condition` is not runtime code.
    Preprocessor,
}

/// Kind names and their roles. Must stay in step with [`callable`] and [`decision`];
/// the differential tests compare both classifications on every node of their corpus.
const CLASSES: &[(&str, Class)] = &[
    ("method_declaration", Class::CallableWithBody),
    ("constructor_declaration", Class::CallableWithBody),
    ("operator_declaration", Class::CallableWithBody),
    ("conversion_operator_declaration", Class::CallableWithBody),
    ("destructor_declaration", Class::CallableWithBody),
    ("local_function_statement", Class::CallableWithBody),
    ("accessor_declaration", Class::CallableWithBody),
    ("lambda_expression", Class::CallableWithBody),
    ("anonymous_method_expression", Class::AnonymousMethod),
    ("property_declaration", Class::CallableWithArrowValue),
    ("indexer_declaration", Class::CallableWithArrowValue),
    ("arrow_expression_clause", Class::Arrow),
    ("if_statement", Class::Decision),
    ("for_statement", Class::Decision),
    ("foreach_statement", Class::Decision),
    ("while_statement", Class::Decision),
    ("do_statement", Class::Decision),
    ("catch_clause", Class::Decision),
    ("conditional_expression", Class::Decision),
    ("when_clause", Class::Decision),
    ("and_pattern", Class::Decision),
    ("or_pattern", Class::Decision),
    ("switch_section", Class::SwitchSection),
    ("switch_expression_arm", Class::SwitchArm),
    ("binary_expression", Class::Operation),
    ("assignment_expression", Class::Operation),
    ("case", Class::Case),
    ("discard", Class::Discard),
    ("&&", Class::LogicalOperator),
    ("||", Class::LogicalOperator),
    ("??", Class::LogicalOperator),
    ("??=", Class::LogicalOperator),
    ("preproc_if", Class::Preprocessor),
];

/// How a node marks an executable line of the callable that owns it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Exec {
    No,
    /// Its first line always carries a sequence point.
    Statement,
    /// A local declaration: executable only when a declarator has an initializer.
    Declaration,
}

/// Statements the C# compiler always gives a sequence point on their first
/// line. Deliberately incomplete: `try`, `do`, `for`, `foreach`, `lock`,
/// blocks, labels, constants and declarations without an initializer are left
/// out, because their sequence points sit elsewhere or may not exist (Coverlet
/// reports none for a `lock` line, and a constant compiles to no code). Leaving a statement out only
/// keeps today's rule (the tool's points) for its line.
const EXECUTABLE: &[(&str, Exec)] = &[
    ("expression_statement", Exec::Statement),
    ("return_statement", Exec::Statement),
    ("throw_statement", Exec::Statement),
    ("break_statement", Exec::Statement),
    ("continue_statement", Exec::Statement),
    ("goto_statement", Exec::Statement),
    ("yield_statement", Exec::Statement),
    ("if_statement", Exec::Statement),
    ("while_statement", Exec::Statement),
    ("switch_statement", Exec::Statement),
    ("using_statement", Exec::Statement),
    ("local_declaration_statement", Exec::Declaration),
];

/// Node-kind classification indexed by kind id, so the traversal dispatches on
/// integers instead of comparing kind names and reading operator text.
///
/// Build it once per scan: it costs one pass over the grammar's symbols. It is
/// immutable, so one table can be shared by reference across threads.
pub(crate) struct KindTable {
    /// Role of every kind id, filled by name, so aliases and named/anonymous
    /// kinds that share a name classify exactly as the string comparisons do.
    classes: Box<[Class]>,
    /// Scope role of every kind id, as [`scope_kind`] gives by name.
    scopes: Box<[ScopeKind]>,
    /// Executable-statement role of every kind id, as [`EXECUTABLE`] names it.
    executable: Box<[Exec]>,
    body: Option<NonZeroU16>,
    value: Option<NonZeroU16>,
    operator: Option<NonZeroU16>,
    condition: Option<NonZeroU16>,
}

impl KindTable {
    /// Classify every node kind of `language`.
    pub(crate) fn new(language: &Language) -> Self {
        let classes = (0..language.node_kind_count())
            .map(|id| {
                let name = u16::try_from(id)
                    .ok()
                    .and_then(|id| language.node_kind_for_id(id));
                CLASSES
                    .iter()
                    .find(|&&(known, _)| Some(known) == name)
                    .map_or(Class::Other, |&(_, class)| class)
            })
            .collect();
        let scopes = (0..language.node_kind_count())
            .map(|id| {
                u16::try_from(id)
                    .ok()
                    .and_then(|id| language.node_kind_for_id(id))
                    .map_or(ScopeKind::None, scope_kind)
            })
            .collect();
        let executable = (0..language.node_kind_count())
            .map(|id| {
                let name = u16::try_from(id)
                    .ok()
                    .and_then(|id| language.node_kind_for_id(id));
                EXECUTABLE
                    .iter()
                    .find(|&&(known, _)| Some(known) == name)
                    .map_or(Exec::No, |&(_, exec)| exec)
            })
            .collect();
        Self {
            classes,
            scopes,
            executable,
            body: language.field_id_for_name("body"),
            value: language.field_id_for_name("value"),
            operator: language.field_id_for_name("operator"),
            condition: language.field_id_for_name("condition"),
        }
    }

    /// Role of a node. Ids outside the table, such as the `ERROR` symbol, have none.
    fn class(&self, n: Node<'_>) -> Class {
        self.classes
            .get(usize::from(n.kind_id()))
            .copied()
            .unwrap_or(Class::Other)
    }

    /// Scope role of a node, as [`scope_kind`] gives for its kind name.
    fn scope(&self, n: Node<'_>) -> ScopeKind {
        self.scopes
            .get(usize::from(n.kind_id()))
            .copied()
            .unwrap_or(ScopeKind::None)
    }

    /// The line, one-based, that `n` marks as executable for its owning
    /// callable, if any: the first line of an executable statement, or the
    /// first line of an arrow clause's expression.
    fn executable_line(&self, n: Node<'_>) -> Option<usize> {
        let line = |n: Node<'_>| n.start_position().row + 1;
        match self.executable.get(usize::from(n.kind_id())).copied() {
            Some(Exec::Statement) => return Some(line(n)),
            Some(Exec::Declaration) => {
                // A local constant compiles to no code.
                let mut modifiers = n.walk();
                let constant = n.named_children(&mut modifiers).any(|m| {
                    m.kind() == "modifier" && m.child(0).is_some_and(|t| t.kind() == "const")
                });
                if constant {
                    return None;
                }
                // local_declaration_statement > variable_declaration > variable_declarator,
                // whose `=` token marks an initializer.
                let mut outer = n.walk();
                let initialized = n.named_children(&mut outer).any(|declaration| {
                    let mut inner = declaration.walk();
                    let found = declaration.named_children(&mut inner).any(|declarator| {
                        let mut tokens = declarator.walk();
                        let has = declarator
                            .children(&mut tokens)
                            .any(|t| !t.is_named() && t.kind() == "=");
                        has
                    });
                    found
                });
                return initialized.then(|| line(n));
            }
            _ => {}
        }
        // An arrow clause's expression, past any comment after the `=>`.
        if self.class(n) != Class::Arrow {
            return None;
        }
        let mut cursor = n.walk();
        let expression = n.named_children(&mut cursor).find(|c| !is_extra(*c));
        expression.map(line)
    }

    /// Same result as [`callable`].
    fn callable(&self, n: Node<'_>) -> bool {
        let field = |id: Option<NonZeroU16>| id.and_then(|id| n.child_by_field_id(id.get()));
        match self.class(n) {
            Class::CallableWithBody => field(self.body).is_some(),
            Class::AnonymousMethod => true,
            Class::CallableWithArrowValue => {
                field(self.value).is_some_and(|v| self.class(v) == Class::Arrow)
            }
            _ => false,
        }
    }

    /// Same result as [`directive_condition`].
    fn condition<'t>(&self, n: Node<'t>) -> Option<Node<'t>> {
        if self.class(n) == Class::Preprocessor {
            self.condition.and_then(|id| n.child_by_field_id(id.get()))
        } else {
            None
        }
    }

    /// Same result as [`decision`]; `scratch` is a reusable cursor for this tree.
    fn decision<'t>(&self, n: Node<'t>, scratch: &mut TreeCursor<'t>) -> u32 {
        match self.class(n) {
            Class::Decision => 1,
            Class::SwitchSection => n
                .children(scratch)
                .filter(|child| self.class(*child) == Class::Case)
                .count() as u32,
            Class::SwitchArm => u32::from(
                n.named_child(0)
                    .is_none_or(|child| self.class(child) != Class::Discard),
            ),
            // The grammar stores the operator token in `operator`, and a token's text
            // is its kind name, so no source text is read. Other children of a valid
            // expression cannot spell exactly an operator. This relies on the caller
            // rejecting trees with errors before `collect`: an `ERROR` child may
            // spell an operator outside the field. `#if A && B` conditions are
            // aliased to `binary_expression` and keep the operator in the same field.
            Class::Operation => u32::from(
                self.operator
                    .and_then(|id| n.child_by_field_id(id.get()))
                    .is_some_and(|op| self.class(op) == Class::LogicalOperator),
            ),
            _ => 0,
        }
    }
}

/// Lines inside a conditional-compilation region (`#if` to `#endif`,
/// inclusive, at any nesting), indexed by zero-based line. Such lines may not
/// be compiled, so they never count as executable. `None` when the source
/// remaps lines with `#line`, which makes derived lines meaningless.
///
/// `inside` holds the zero-based lines that start inside a comment or string,
/// as disjoint ranges in source order. A `#` there is text, not a directive.
fn conditional_lines(source: &str, inside: &[Range<usize>]) -> Option<Vec<bool>> {
    let mut depth = 0usize;
    let mut lines = Vec::new();
    let mut inside = inside.iter().peekable();
    for (row, text) in source.lines().enumerate() {
        while inside.next_if(|rows| rows.end <= row).is_some() {}
        let directive = text
            .trim_start()
            .strip_prefix('#')
            .filter(|_| !inside.peek().is_some_and(|rows| rows.contains(&row)))
            .map(str::trim_start);
        let word = |w: &str| {
            directive.is_some_and(|d| {
                d.strip_prefix(w).is_some_and(|rest| {
                    !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')
                })
            })
        };
        if word("line") {
            return None;
        }
        if word("if") {
            depth += 1;
        }
        lines.push(depth > 0);
        if word("endif") {
            depth = depth.saturating_sub(1);
        }
    }
    Some(lines)
}

/// The zero-based lines that start inside `node` when it is a token that spans
/// lines: a block comment or the text of a string. Directives also end on a
/// later line, and the opaque one of unread branches holds other directives.
fn lines_inside(node: Node<'_>) -> Option<Range<usize>> {
    let (start, end) = (node.start_position(), node.end_position());
    let rows = start.row + 1..end.row + usize::from(end.column > 0);
    (!rows.is_empty() && node.child_count() == 0 && !node.kind().starts_with("preproc_"))
        .then_some(rows)
}

/// A callable met by [`complete_coverage`]'s walk.
struct Owned<'t> {
    node: Node<'t>,
    /// Start position and kind, which identify the callable's item.
    key: (usize, usize, String),
    depth: usize,
    /// Executable lines owned directly, not by a nested callable.
    lines: Vec<usize>,
    /// Line spans of directly nested callables.
    excluded: Vec<(usize, usize)>,
}

/// Count, as uncovered, the executable lines of each callable that have no
/// coverage point, and record them in `Item::unevidenced_lines`.
///
/// The denominator becomes the tool's points plus these lines. Executable
/// lines are the first lines of the statements in [`EXECUTABLE`] and of arrow
/// and lambda expression bodies that the callable owns, outside nested
/// callables' line spans and outside conditional-compilation regions. A
/// callable whose points all lie in those spans is measured on its own lines
/// instead (see [`own_line_counts`]), so its executable lines there count too. A
/// callable with no coverage point at all keeps absent coverage.
pub(crate) fn complete_coverage<'t>(
    kinds: &KindTable,
    view: impl Into<View<'t>>,
    source: &str,
    cov: &CoverageIndex,
    items: &mut [Item],
) {
    let view = view.into();
    let has_directives = source.lines().any(|l| l.trim_start().starts_with('#'));
    let mut inside = Vec::new();
    let mut done: HashMap<(usize, usize, String), Owned<'t>> = HashMap::new();
    let mut open: Vec<Owned<'t>> = Vec::new();
    let mut stack = vec![(view.root(), 0usize)];
    while let Some((node, depth)) = stack.pop() {
        while open.last().is_some_and(|o| o.depth >= depth) {
            let owned = open.pop().expect("checked");
            done.insert(owned.key.clone(), owned);
        }
        if has_directives {
            inside.extend(lines_inside(node));
        }
        let start = view.start(node);
        if kinds.callable(node) {
            if let Some(parent) = open.last_mut() {
                parent
                    .excluded
                    .push((start.row + 1, view.end(node).row + 1));
            }
            let mut lines = Vec::new();
            // A lambda's expression body is its executable line.
            if node.kind() == "lambda_expression" {
                if let Some(body) = kinds.body.and_then(|id| node.child_by_field_id(id.get())) {
                    if body.kind() != "block" {
                        lines.push(body.start_position().row + 1);
                    }
                }
            }
            open.push(Owned {
                node,
                key: (start.row + 1, start.column + 1, node.kind().to_owned()),
                depth,
                lines,
                excluded: Vec::new(),
            });
        } else if let Some(owner) = open.last_mut() {
            if let Some(line) = kinds.executable_line(node) {
                owner.lines.push(line);
            }
        }
        let children = view.named_children(node);
        stack.extend(children.into_iter().rev().map(|c| (c, depth + 1)));
    }
    for owned in open {
        done.insert(owned.key.clone(), owned);
    }
    inside.sort_unstable_by_key(|rows| rows.start);
    let Some(conditional) = conditional_lines(source, &inside) else {
        return;
    };
    for item in items.iter_mut() {
        let Some(owned) = done.get(&(item.line, item.column, item.kind.clone())) else {
            continue;
        };
        let mut ranges = merge_ranges(owned.excluded.clone());
        let (mut total, mut hit) = span_counts(cov, item.line, item.end_line, &ranges);
        if total == 0 {
            (total, hit) = own_line_counts(view, owned.node, cov);
            ranges.clear();
        }
        if total == 0 {
            continue;
        }
        let mut missing: Vec<usize> = owned
            .lines
            .iter()
            .copied()
            .filter(|&line| {
                !conditional.get(line - 1).copied().unwrap_or(false)
                    && !in_merged_ranges(&ranges, line)
                    && !cov.contains(line)
            })
            .collect();
        missing.sort_unstable();
        missing.dedup();
        if missing.is_empty() {
            continue;
        }
        set_coverage(item, hit as f64 / (total + missing.len()) as f64);
        item.unevidenced_lines = missing;
    }
}

/// Which traversal produced a [`collect`] result.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Traversal {
    /// The single pass finished within every limit.
    SinglePass,
    /// The single pass hit a limit and the reference traversal decided the result.
    Reference,
}

/// Collect callable scores with bounded traversal and merged nested-coverage exclusions.
/// The caller supplies independent whole-tree and per-callable named-node budgets.
///
/// One depth-first pass visits every named node once, in the reference's pre-order.
/// If it hits any limit, its items are discarded and the reference traversal runs
/// instead, so the error, and which limit is reported first, stay the reference's.
#[allow(clippy::too_many_arguments)]
pub(crate) fn collect<'t>(
    kinds: &KindTable,
    view: impl Into<View<'t>>,
    source: &str,
    file: &str,
    cov: Option<&CoverageIndex>,
    out: &mut Vec<Item>,
    traversal_budget: usize,
    callable_budget: usize,
) -> Result<Traversal> {
    let view = view.into();
    let len = out.len();
    let budgets = (traversal_budget, callable_budget);
    let mut nodes = Vec::new();
    if single_pass(kinds, view, source, file, cov, out, &mut nodes, budgets).is_ok() {
        seal(view, &nodes, &mut out[len..], source);
        cover_shared_lines(view, &nodes, &mut out[len..], cov);
        return Ok(Traversal::SinglePass);
    }
    out.truncate(len);
    collect_reference(
        view,
        source,
        file,
        cov,
        out,
        traversal_budget,
        callable_budget,
    )?;
    Ok(Traversal::Reference)
}

/// The single pass hit a budget or overflowed; the reference decides the error.
struct Exceeded;

/// Count one node against a budget.
fn count(counter: &mut usize, budget: usize) -> std::result::Result<(), Exceeded> {
    *counter += 1;
    if *counter > budget {
        return Err(Exceeded);
    }
    Ok(())
}

/// A callable whose subtree the single pass is still walking.
struct Open {
    /// Index of its reserved item in `out`.
    item: usize,
    /// Cursor depth of the callable node below the walk's root.
    depth: usize,
    complexity: u32,
    /// Named nodes scored for this callable, as the reference counts them.
    scored: usize,
    /// Line spans of directly nested callables.
    excluded: Vec<(usize, usize)>,
}

impl Open {
    /// Fill in the callable's reserved item once its subtree is done.
    fn finish(self, cov: Option<&CoverageIndex>, out: &mut [Item]) {
        let item = &mut out[self.item];
        let ranges = merge_ranges(self.excluded);
        let coverage = cov.and_then(|c| span_coverage(c, item.line, item.end_line, &ranges));
        let missed = 1.0 - coverage.unwrap_or(0.0);
        item.complexity = self.complexity;
        item.coverage = coverage;
        item.crap =
            f64::from(self.complexity).powi(2) * missed.powi(3) + f64::from(self.complexity);
    }
}

/// Score every callable under `root` in one walk with one reused cursor.
///
/// Each named node counts once against the traversal budget and once against the
/// innermost open callable, exactly as the reference counts it. A nested callable
/// also counts against its parent, which excludes its lines. Items are reserved in
/// pre-order when a callable opens and filled in when its subtree closes, which is
/// the reference's output order.
#[allow(clippy::too_many_arguments)]
fn single_pass<'t>(
    kinds: &KindTable,
    view: View<'t>,
    source: &str,
    file: &str,
    cov: Option<&CoverageIndex>,
    out: &mut Vec<Item>,
    nodes: &mut Vec<Node<'t>>,
    (traversal_budget, callable_budget): (usize, usize),
) -> std::result::Result<(), Exceeded> {
    // The cursor is rooted at `root`: it never moves to root's siblings or parent,
    // which ends the walk. Depth is tracked by hand because `TreeCursor::depth()`
    // is O(depth) and would make the walk quadratic on deep nesting.
    let mut cursor = view.cursor(view.root());
    let mut scratch = view.root().walk();
    let mut open: Vec<Open> = Vec::new();
    let mut scopes: Vec<Scope> = Vec::new();
    let mut visited = 0usize;
    let mut depth = 0usize;
    // Id of the most recent directive condition, which the walk never enters.
    let mut skip: Option<usize> = None;
    'visit: loop {
        let node = cursor.node();
        count(&mut visited, traversal_budget)?;
        let is_callable = kinds.callable(node);
        if let Some(parent) = open.last_mut() {
            count(&mut parent.scored, callable_budget)?;
            if is_callable {
                parent
                    .excluded
                    .push((view.start(node).row + 1, view.end(node).row + 1));
            } else {
                parent.complexity = parent
                    .complexity
                    .checked_add(kinds.decision(node, &mut scratch))
                    .ok_or(Exceeded)?;
            }
        }
        if is_callable {
            let mut scored = 0;
            count(&mut scored, callable_budget)?;
            let complexity = 1u32
                .checked_add(kinds.decision(node, &mut scratch))
                .ok_or(Exceeded)?;
            let start = view.start(node);
            let name = callable_name(node, source);
            out.push(Item {
                file: file.to_owned(),
                kind: node.kind().to_owned(),
                line: start.row + 1,
                column: start.column + 1,
                end_line: view.end(node).row + 1,
                complexity: 0,
                coverage: None,
                crap: 0.0,
                scope: join_scopes(&scopes),
                signature: signature(node, &name, source),
                baseline: None,
                unevidenced_lines: Vec::new(),
                fingerprint: String::new(),
                occurrence: 0,
                baseline_crap: None,
                name,
            });
            nodes.push(node);
            open.push(Open {
                item: out.len() - 1,
                depth,
                complexity,
                scored,
                excluded: Vec::new(),
            });
        }
        let scope = kinds.scope(node);
        if is_callable || scope != ScopeKind::None {
            let known = is_callable.then(|| out[out.len() - 1].name.as_str());
            open_scope(&mut scopes, scope, known, node, source, depth);
        }
        // Descend to the first named child; anonymous tokens are skipped, never entered.
        // A directive condition is compile-time only, so its subtree is skipped
        // wherever it sits among the directive's children (a comment may precede it).
        // Node ids are unique within the tree, so a stale `skip` never matches.
        if let Some(condition) = kinds.condition(node) {
            skip = Some(condition.id());
        }
        if cursor.goto_first_child() {
            depth += 1;
            if seek_scored(&mut cursor, skip) {
                continue 'visit;
            }
            cursor.goto_parent();
            depth -= 1;
        }
        // The current node's subtree is done. Close it if it is a callable, then move
        // to the next named sibling of the nearest ancestor that has one.
        loop {
            if let Some(callable) = open.pop_if(|callable| callable.depth == depth) {
                callable.finish(cov, out);
            }
            while scopes.pop_if(|scope| scope.depth == depth).is_some() {}
            if cursor.goto_next_sibling() && seek_scored(&mut cursor, skip) {
                continue 'visit;
            }
            if !cursor.goto_parent() {
                debug_assert!(open.is_empty());
                return Ok(());
            }
            depth -= 1;
        }
    }
}

/// Move to the first named node among the current node and its following
/// siblings, passing over the node whose id is `skip`.
fn seek_scored(cursor: &mut Cursor<'_>, skip: Option<usize>) -> bool {
    loop {
        if !seek_named(cursor) {
            return false;
        }
        if Some(cursor.node().id()) != skip {
            return true;
        }
        if !cursor.goto_next_sibling() {
            return false;
        }
    }
}

/// Move to the first named node among the current node and its following siblings.
fn seek_named(cursor: &mut Cursor<'_>) -> bool {
    loop {
        if cursor.node().is_named() {
            return true;
        }
        if !cursor.goto_next_sibling() {
            return false;
        }
    }
}

/// Reference traversal: an outer pre-order walk plus one inner walk per callable.
///
/// It defines the budget semantics, including which limit is reported first, so
/// [`collect`] falls back to it whenever the single pass hits a limit. Tests use it
/// as the oracle for the single pass.
fn collect_reference<'t>(
    view: impl Into<View<'t>>,
    source: &str,
    file: &str,
    cov: Option<&CoverageIndex>,
    out: &mut Vec<Item>,
    traversal_budget: usize,
    callable_budget: usize,
) -> Result<()> {
    let view = view.into();
    let len = out.len();
    let mut pending = vec![(view.root(), 0usize)];
    let mut callables = Vec::new();
    let mut scopes: Vec<Scope> = Vec::new();
    let mut visited = 0usize;
    while let Some((n, depth)) = pending.pop() {
        visited += 1;
        if visited > traversal_budget {
            fail!(ResourceLimit, "syntax tree resource limit exceeded");
        }
        // Pre-order: whatever is at or below this depth belongs to an earlier node.
        while scopes.pop_if(|scope| scope.depth >= depth).is_some() {}
        let children: Vec<_> = view
            .named_children(n)
            .into_iter()
            .filter(|&child| !is_directive_condition(n, child))
            .collect();
        pending.extend(children.into_iter().rev().map(|child| (child, depth + 1)));
        let kind = scope_kind(n.kind());
        if !callable(n) {
            open_scope(&mut scopes, kind, None, n, source, depth);
            continue;
        }
        let mut complexity = 1u32;
        let mut excluded = Vec::new();
        let mut stack = vec![(n, true)];
        let mut scored = 0usize;
        while let Some((node, outer)) = stack.pop() {
            scored += 1;
            if scored > callable_budget {
                fail!(ResourceLimit, "callable resource limit exceeded");
            }
            if !outer && callable(node) {
                excluded.push((view.start(node).row + 1, view.end(node).row + 1));
                continue;
            }
            complexity = complexity
                .checked_add(decision(node, source))
                .context(ErrorKind::ResourceLimit, "complexity overflow")?;
            stack.extend(
                view.named_children(node)
                    .into_iter()
                    .filter(|&child| !is_directive_condition(node, child))
                    .map(|child| (child, false)),
            );
        }
        // Exclude nested spans as intervals, never one allocation per source
        // line. Long overlapping local-function spans must not expand work.
        let ranges = merge_ranges(excluded);
        let start = view.start(n).row + 1;
        let end = view.end(n).row + 1;
        let coverage = cov.and_then(|c| span_coverage(c, start, end, &ranges));
        let missed = 1.0 - coverage.unwrap_or(0.0);
        let name = callable_name(n, source);
        out.push(Item {
            file: file.to_owned(),
            kind: n.kind().to_owned(),
            line: view.start(n).row + 1,
            column: view.start(n).column + 1,
            end_line: view.end(n).row + 1,
            complexity,
            coverage,
            crap: f64::from(complexity).powi(2) * missed.powi(3) + f64::from(complexity),
            scope: join_scopes(&scopes),
            signature: signature(n, &name, source),
            baseline: None,
            unevidenced_lines: Vec::new(),
            fingerprint: String::new(),
            occurrence: 0,
            baseline_crap: None,
            name: name.clone(),
        });
        callables.push(n);
        open_scope(&mut scopes, kind, Some(&name), n, source, depth);
    }
    seal(view, &callables, &mut out[len..], source);
    cover_shared_lines(view, &callables, &mut out[len..], cov);
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use tree_sitter::{Parser as TsParser, Tree};

    fn csharp() -> Language {
        tree_sitter_c_sharp::LANGUAGE.into()
    }

    fn parse(source: &str) -> Tree {
        let mut parser = TsParser::new();
        parser.set_language(&csharp()).unwrap();
        let tree = parser.parse(source, None).unwrap();
        assert!(
            !tree.root_node().has_error(),
            "invalid test source: {source}"
        );
        tree
    }

    /// Run the actual collector with deliberately small independent resource limits.
    fn collect_with_limits(source: &str, traversal: usize, scoring: usize) -> Result<Vec<Item>> {
        let mut parser = TsParser::new();
        parser
            .set_language(&tree_sitter_c_sharp::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(source, None).unwrap();
        assert!(!tree.root_node().has_error());
        let mut items = Vec::new();
        collect(
            &KindTable::new(&csharp()),
            tree.root_node(),
            source,
            "C.cs",
            None,
            &mut items,
            traversal,
            scoring,
        )?;
        Ok(items)
    }

    fn items_of(source: &str) -> Vec<Item> {
        collect_with_limits(source, 1_000_000, 1_000_000).unwrap()
    }

    /// `(scope, signature)` of every callable in source order.
    fn identities(source: &str) -> Vec<(String, String)> {
        items_of(source)
            .into_iter()
            .map(|item| (item.scope, item.signature))
            .collect()
    }

    fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
        expected
            .iter()
            .map(|&(scope, signature)| (scope.to_owned(), signature.to_owned()))
            .collect()
    }

    /// Every kind [`scope_kind`] names, nested namespaces, generic and non-generic
    /// types, members with accessors and nested callables.
    const SCOPES: &str = r#"
namespace Outer.Inner {
    class A<T, U> {
        void M(int x) { int Local() { return 1; } System.Action a = () => { }; }
        class B { void N() { } }
        int P { get { return 1; } set { } }
        int Q => 1;
        int this[int i] { get => i; }
        event System.Action E { add { } remove { } }
    }
    record R(int X) { void RM() { } }
    record struct RS(int X) { void RSM() { } }
    interface I<T> { void D() { } }
    struct S { S(int a) { } }
    enum En { One }
}
namespace Second { class Y { void G() { } } }
"#;

    #[test]
    /// Scope joins namespaces, types with generic arity, accessor-bearing members
    /// and enclosing callables, and each scope ends with the node that opened it.
    fn scope_chains_namespaces_types_members_and_enclosing_callables() {
        assert_eq!(
            identities(SCOPES),
            pairs(&[
                ("Outer.Inner.A`2", "M(int)"),
                ("Outer.Inner.A`2.M", "Local()"),
                ("Outer.Inner.A`2.M", "lambda_expression()"),
                ("Outer.Inner.A`2.B", "N()"),
                ("Outer.Inner.A`2.P", "get()"),
                ("Outer.Inner.A`2.P", "set()"),
                ("Outer.Inner.A`2", "Q"),
                ("Outer.Inner.A`2.this[int]", "get()"),
                ("Outer.Inner.A`2.E", "add()"),
                ("Outer.Inner.A`2.E", "remove()"),
                ("Outer.Inner.R", "RM()"),
                ("Outer.Inner.RS", "RSM()"),
                ("Outer.Inner.I`1", "D()"),
                ("Outer.Inner.S", "S(int)"),
                ("Second.Y", "G()"),
            ])
        );
    }

    #[test]
    /// A file-scoped namespace covers the declarations after it, an extension
    /// block is a type without a name, and the top level has an empty scope.
    fn file_scoped_namespaces_and_extension_blocks_open_scopes() {
        let source = "using System;\nnamespace Ns.Deep;\nclass C { void F() { } }\nclass D<T> { void G() { } }\nstatic class X { extension<T>(T t) { void H() { } } }\n";
        assert_eq!(
            identities(source),
            pairs(&[
                ("Ns.Deep.C", "F()"),
                ("Ns.Deep.D`1", "G()"),
                ("Ns.Deep.X.extension`1", "H()"),
            ])
        );
        assert_eq!(
            identities("class C { void F() { } }"),
            pairs(&[("C", "F()")])
        );
    }

    #[test]
    /// Only the innermost segments are kept, so deep nesting cannot grow scopes without bound.
    fn scope_keeps_only_the_innermost_segments() {
        let depth = MAX_SCOPE_SEGMENTS + 6;
        let mut source = String::new();
        for i in 0..depth {
            source.push_str(&format!("class C{i} {{ "));
        }
        source.push_str("void F() { }");
        source.push_str(&" }".repeat(depth));
        let items = items_of(&source);
        let segments: Vec<&str> = items[0].scope.split('.').collect();
        assert_eq!(segments.len(), MAX_SCOPE_SEGMENTS);
        assert_eq!(segments[0], "C6");
        assert_eq!(segments[MAX_SCOPE_SEGMENTS - 1], format!("C{}", depth - 1));
    }

    #[test]
    /// Signatures spell the parameter types, so overloads differ, and use the
    /// callable's display name for lambdas, operators, indexers and destructors.
    fn signatures_name_parameter_types() {
        let source = r#"
class C<T> {
    C(int a) { }
    ~C() { }
    string Parse(string s, int n) { return s; }
    void Parse(int n) { }
    void Many(List<int> xs, Dictionary<string, int[]> map, params string[] rest, ref int r, out int o, T t) { o = 1; }
    public static C<T> operator +(C<T> a, C<T> b) => a;
    public static explicit operator int(C<T> c) { return 0; }
    int this[int i, string s] => i;
    int P => 1;
    void L() {
        System.Action<int> a = (int x) => { };
        System.Func<int, int> b = x => x;
        System.Action c = delegate (string s) { };
        System.Action d = delegate { };
    }
}"#;
        let signatures: Vec<String> = items_of(source)
            .into_iter()
            .map(|item| item.signature)
            .collect();
        assert_eq!(
            signatures,
            [
                "C(int)",
                "~C()",
                "Parse(string,int)",
                "Parse(int)",
                "Many(List<int>,Dictionary<string, int[]>,string[],int,int,T)",
                "operator +(C<T>,C<T>)",
                "explicit operator int(C<T>)",
                "this[int,string]",
                "P",
                "L()",
                "lambda_expression(int)",
                "lambda_expression()",
                "anonymous_method_expression(string)",
                "anonymous_method_expression()",
            ]
        );
    }

    #[test]
    /// Callables of the same file with one kind, scope and signature count up in scan order.
    fn occurrences_count_identical_identities_per_file() {
        let source = "class C { void F() { } void F() { } void G() { } void F() { } }";
        let occurrences: Vec<(String, usize)> = items_of(source)
            .into_iter()
            .map(|item| (item.signature, item.occurrence))
            .collect();
        assert_eq!(
            occurrences,
            [
                ("F()".to_owned(), 0),
                ("F()".to_owned(), 1),
                ("G()".to_owned(), 0),
                ("F()".to_owned(), 2)
            ]
        );
        // A different kind or scope starts its own count.
        let source = "class C { void F() { void F() { } } class D { void F() { } } }";
        let occurrences: Vec<usize> = items_of(source).iter().map(|i| i.occurrence).collect();
        assert_eq!(occurrences, [0, 0, 0]);
    }

    fn fingerprints(source: &str) -> Vec<String> {
        items_of(source)
            .into_iter()
            .map(|i| i.fingerprint)
            .collect()
    }

    #[test]
    /// Whitespace and comments never change a fingerprint; any token does; the
    /// callable's own name is not part of it.
    fn fingerprints_ignore_whitespace_comments_and_the_own_name_but_not_tokens() {
        let base = "class C { int F(int x) { if (x > 1) { return x + 1; } return 0; } }";
        let reformatted = "class C {\n  // about F\n  int F ( int x )\n  {\n    /* c */ if (x>1)\n    { return x+1; } // tail\n    return 0;\n  }\n}";
        let reference = fingerprints(base);
        assert_eq!(reference.len(), 1);
        assert_eq!(reference[0].len(), 64);
        assert!(reference[0].bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(fingerprints(reformatted), reference);
        // The callable's own name is not hashed; a literal, an operator, a
        // parameter, a keyword or the return type are.
        assert_eq!(fingerprints(&base.replace(" F(", " Renamed(")), reference);
        for edited in [
            base.replace("x + 1", "x + 2"),
            base.replace("x > 1", "x < 1"),
            base.replace("int x", "int y").replace("x", "y"),
            base.replace("return 0", "return 1"),
            base.replace("int F", "long F"),
            base.replace("{ return x + 1; }", "{ return x + 1; } else { }"),
        ] {
            assert_ne!(fingerprints(&edited), reference, "{edited}");
        }
        // The hash is over leaf tokens separated by single spaces.
        let tokens = "int ( int x ) { if ( x > 1 ) { return x + 1 ; } return 0 ; }";
        let expected = hex::encode(Sha256::digest(tokens.as_bytes()));
        assert_eq!(reference[0], expected);
    }

    #[test]
    /// The free text of a directive is cut as grammars up to 0.24 cut it, so
    /// baselines keep matching: over a `\` or `/` that ends its line, and
    /// without its `/* */` comments.
    fn fingerprints_cut_directive_text_as_before() {
        let with =
            |text: &str| fingerprints(&format!("class C {{ int M() {{\n{text}\nreturn 1; }} }}"));
        // The continued line is part of the text, not a statement.
        let continued = with("#region a\\\nX();\n#endregion");
        assert_eq!(with("#region a\\\r\nX();\r\n#endregion").len(), 1);
        assert_ne!(continued, with("#region a\\\n#endregion"));
        assert_ne!(continued, with("#region a\\X();\n#endregion"));
        assert_ne!(
            with("#region a/\nX();\n#endregion"),
            with("#region a/\n#endregion")
        );
        // Comments are left out, wherever they stand.
        let plain = with("#region a\n#endregion");
        assert_eq!(with("#region /* x */ a\n#endregion"), plain);
        assert_eq!(with("#region a/*x*/\n#endregion"), plain);
        assert_eq!(
            with("#region a /* x\n#endregion */\n#endregion"),
            with("#region a \n#endregion")
        );
        assert_ne!(with("#region a // x\n#endregion"), plain);
    }

    #[test]
    /// A callable that is not identified by an identifier keeps its name token.
    fn fingerprints_keep_names_that_are_not_identifiers() {
        let source = "class C { int P { get { return 1; } set { return 1; } } public static C operator +(C a, C b) => a; public static C operator -(C a, C b) => a; }";
        let f = fingerprints(source);
        assert_ne!(f[0], f[1], "get and set");
        assert_ne!(f[2], f[3], "operators");
    }

    #[test]
    /// A nested callable's tokens count for its enclosing callable, without being rehashed.
    fn fingerprints_cover_nested_callables() {
        let base = "class C { void F() { System.Func<int> g = () => { return 1; }; int L() { return 2; } } }";
        let reference = fingerprints(base);
        assert_eq!(reference.len(), 3);
        assert_eq!(
            fingerprints(&base.replace("{ return 1; }", "{\n // c\n return  1 ; }")),
            reference
        );
        for edited in [
            base.replace("return 1", "return 3"),
            base.replace("return 2", "return 3"),
        ] {
            let changed = fingerprints(&edited);
            assert_ne!(changed[0], reference[0], "outer: {edited}");
        }
        // Only the lambda changed, so only it and its enclosing callable differ.
        let changed = fingerprints(&base.replace("return 1", "return 3"));
        assert_ne!(changed[1], reference[1]);
        assert_eq!(changed[2], reference[2]);
        // Nesting depth does not multiply work: a deep chain finishes at once.
        let mut deep = String::from("class C { void F() { ");
        deep.push_str(&"System.Action a = () => { ".repeat(200));
        deep.push_str(&"};".repeat(200));
        deep.push_str(" } }");
        assert_eq!(fingerprints(&deep).len(), 201);
    }

    #[test]
    /// Distinct callables with equal tokens hash alike, wherever they are.
    fn equal_bodies_have_equal_fingerprints() {
        let f = fingerprints(
            "class A { int F() { return 1; } } namespace N { class B { int G() { return 1; } } }",
        );
        assert_eq!(f[0], f[1]);
    }

    #[test]
    /// The scope table agrees with the kind names it is built from, and every
    /// scope kind occurs in the scope source and exists in the grammar.
    fn scope_table_matches_names_on_the_corpus() {
        let language = csharp();
        let kinds = KindTable::new(&language);
        for (name, source) in corpus() {
            let tree = parse(&source);
            for node in named_nodes(tree.root_node()) {
                assert_eq!(
                    kinds.scope(node),
                    scope_kind(node.kind()),
                    "{} in {name}",
                    node.kind()
                );
            }
        }
        let tree = parse(SCOPES);
        let seen: std::collections::BTreeSet<&str> = named_nodes(tree.root_node())
            .iter()
            .map(|n| n.kind())
            .collect();
        let names = [
            ("namespace_declaration", ScopeKind::Namespace),
            ("class_declaration", ScopeKind::Type),
            ("struct_declaration", ScopeKind::Type),
            ("record_declaration", ScopeKind::Type),
            ("interface_declaration", ScopeKind::Type),
            ("enum_declaration", ScopeKind::Type),
            ("property_declaration", ScopeKind::Member),
            ("indexer_declaration", ScopeKind::Member),
            ("event_declaration", ScopeKind::Member),
        ];
        for (name, kind) in names {
            assert!(seen.contains(name), "{name} does not occur in SCOPES");
            assert_eq!(scope_kind(name), kind);
            assert_ne!(language.id_for_node_kind(name, true), 0, "{name}");
        }
        assert_eq!(scope_kind("identifier"), ScopeKind::None);
        let file_scoped = "file_scoped_namespace_declaration";
        assert_eq!(scope_kind(file_scoped), ScopeKind::Namespace);
        assert_ne!(language.id_for_node_kind(file_scoped, true), 0);
        let extension = "extension_declaration";
        assert_eq!(scope_kind(extension), ScopeKind::Type);
        assert_ne!(language.id_for_node_kind(extension, true), 0);
    }

    #[test]
    /// A file-scoped namespace holds the declarations after it, so a walk that
    /// starts at one scores them in its scope.
    fn a_walk_rooted_at_a_file_scoped_namespace_scores_its_declarations() {
        let source = "namespace N;\nclass C { void F() { } }";
        let tree = parse(source);
        let namespace = tree.root_node().named_child(0).unwrap();
        assert_eq!(namespace.kind(), "file_scoped_namespace_declaration");
        let mut items = Vec::new();
        collect(
            &KindTable::new(&csharp()),
            namespace,
            source,
            "C.cs",
            None,
            &mut items,
            1000,
            1000,
        )
        .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].scope, "N.C");
    }

    #[test]
    /// Count even the root node and stop whole-tree traversal independently of scoring.
    fn traversal_budget_counts_nodes_and_accepts_the_exact_limit() {
        assert!(collect_with_limits("", 1, 0).unwrap().is_empty());
        let error = collect_with_limits("", 0, 100).err().unwrap();
        assert_eq!(error.to_string(), "syntax tree resource limit exceeded");
        let error = collect_with_limits("class C { void F() {} }", 1, 100)
            .err()
            .unwrap();
        assert_eq!(error.to_string(), "syntax tree resource limit exceeded");
    }

    #[test]
    /// Bound callable scoring separately; this empty method has five named syntax nodes.
    fn callable_budget_counts_nodes_and_accepts_the_exact_limit() {
        let source = "class C { void F() {} }";
        let items = collect_with_limits(source, 100, 5).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].complexity, 1);
        for budget in [0, 4] {
            let error = collect_with_limits(source, 100, budget).err().unwrap();
            assert_eq!(error.to_string(), "callable resource limit exceeded");
        }
    }

    /// Run the collector against native coverage points for one source file.
    fn collect_with_coverage(source: &str, points: &[(usize, u64)]) -> Vec<Item> {
        let mut parser = TsParser::new();
        parser
            .set_language(&tree_sitter_c_sharp::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(source, None).unwrap();
        assert!(!tree.root_node().has_error());
        let coverage = CoverageIndex::new(points.iter().copied());
        let mut items = Vec::new();
        let traversal = collect(
            &KindTable::new(&csharp()),
            tree.root_node(),
            source,
            "C.cs",
            Some(&coverage),
            &mut items,
            1_000_000,
            1_000_000,
        )
        .unwrap();
        assert_eq!(traversal, Traversal::SinglePass);
        items
    }

    /// Deterministic pseudo-random state for test-case generation.
    fn lcg_next(state: &mut u64) -> u64 {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        *state >> 33
    }

    /// Draw a deterministic value below `bound`.
    fn lcg_below(state: &mut u64, bound: u64) -> u64 {
        lcg_next(state) % bound
    }

    #[test]
    /// Merge hand-written intervals, including touching, overlapping and nested spans.
    fn merge_ranges_merges_touching_overlapping_and_nested_intervals() {
        assert_eq!(merge_ranges(vec![]), Vec::<(usize, usize)>::new());
        assert_eq!(merge_ranges(vec![(5, 8)]), vec![(5, 8)]);
        assert_eq!(merge_ranges(vec![(9, 12), (5, 8)]), vec![(5, 8), (9, 12)]);
        // Intervals that abut without sharing a line stay separate.
        assert_eq!(merge_ranges(vec![(5, 8), (9, 12)]), vec![(5, 8), (9, 12)]);
        assert_eq!(merge_ranges(vec![(5, 8), (8, 12)]), vec![(5, 12)]);
        // Nested and overlapping intervals collapse to the outer span.
        assert_eq!(merge_ranges(vec![(5, 12), (7, 9)]), vec![(5, 12)]);
        assert_eq!(merge_ranges(vec![(7, 9), (5, 12)]), vec![(5, 12)]);
        assert_eq!(
            merge_ranges(vec![(1, 3), (2, 5), (4, 8), (10, 10)]),
            vec![(1, 8), (10, 10)]
        );
        assert_eq!(merge_ranges(vec![(10, 10), (1, 3)]), vec![(1, 3), (10, 10)]);
        assert_eq!(merge_ranges(vec![(5, 8), (5, 8)]), vec![(5, 8)]);
        // A span covering only the first and last callable lines still merges.
        assert_eq!(
            merge_ranges(vec![(1, 1), (1, 100), (100, 100)]),
            vec![(1, 100)]
        );
    }

    #[test]
    /// The indexed range count and clipped subtraction match a point-by-point reference.
    fn coverage_index_and_clipped_subtraction_match_brute_force() {
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        // 3000 deterministic cases exceed the requested 2000 without new crates.
        for case in 0..3000 {
            let point_count = lcg_below(&mut state, 20) as usize;
            let mut points = Vec::with_capacity(point_count);
            for _ in 0..point_count {
                // Bias toward 9/10/100: their decimal strings sort in a
                // different order than their numeric line numbers.
                let line = match lcg_below(&mut state, 6) {
                    0 => 9 + lcg_below(&mut state, 2) as usize,
                    1 => 100,
                    2 => 10,
                    3 => 1 + lcg_below(&mut state, 15) as usize,
                    _ => 1 + lcg_below(&mut state, 140) as usize,
                };
                let hits = lcg_below(&mut state, 4);
                points.push((line, hits));
            }
            points.sort_unstable_by_key(|&(line, _)| line);
            points.dedup_by_key(|&mut (line, _)| line);
            let start = lcg_below(&mut state, 150) as usize;
            let end = start + lcg_below(&mut state, 20) as usize;
            let mut exclusions = Vec::new();
            match case % 7 {
                // Exclusions touching the first and last line of the span.
                0 => exclusions.push((start, start)),
                1 => exclusions.push((end, end)),
                // Overlapping and nested exclusions.
                2 => {
                    exclusions.push((start, end));
                    exclusions.push((start.saturating_add(3), end.saturating_add(5)));
                }
                // Empty exclusions.
                3 => {}
                // Adjacent intervals, both sharing and not sharing an endpoint.
                4 => {
                    exclusions.push((start.saturating_add(2), start.saturating_add(4)));
                    exclusions.push((start.saturating_add(5), start.saturating_add(7)));
                    exclusions.push((start.saturating_add(9), start.saturating_add(11)));
                    exclusions.push((start.saturating_add(11), start.saturating_add(13)));
                }
                _ => {
                    for _ in 0..lcg_below(&mut state, 5) {
                        let a = lcg_below(&mut state, 160) as usize;
                        let b = a + lcg_below(&mut state, 15) as usize;
                        exclusions.push((a, b));
                    }
                }
            }
            let merged = merge_ranges(exclusions.clone());
            // Reference walks every point and every raw exclusion, independent
            // of the merged index used by the production path.
            let mut reference_total = 0usize;
            let mut reference_hit = 0usize;
            for &(line, hits) in &points {
                let excluded = exclusions.iter().any(|&(a, b)| a <= line && line <= b);
                if start <= line && line <= end && !excluded {
                    reference_total += 1;
                    reference_hit += usize::from(hits > 0);
                }
            }
            let reference_coverage =
                (reference_total > 0).then_some(reference_hit as f64 / reference_total as f64);
            let index = CoverageIndex::new(points.iter().copied());
            assert_eq!(
                span_counts(&index, start, end, &merged),
                (reference_total, reference_hit),
                "case {case}: start={start} end={end} points={points:?} exclusions={exclusions:?}"
            );
            assert_eq!(
                span_coverage(&index, start, end, &merged),
                reference_coverage,
                "case {case}: start={start} end={end}"
            );
        }
    }

    #[test]
    /// Empty evidence stays absent while zero-hit evidence forms a zero denominator ratio.
    fn coverage_index_handles_empty_points_and_out_of_span_lines() {
        let empty = CoverageIndex::new(Vec::<(usize, u64)>::new());
        assert_eq!(empty.count(1, 100), (0, 0));
        assert_eq!(span_counts(&empty, 1, 100, &[]), (0, 0));
        assert_eq!(span_coverage(&empty, 1, 100, &[]), None);

        let index = CoverageIndex::new([(9, 0), (10, 2), (11, 0), (100, 1)]);
        assert_eq!(index.count(10, 99), (2, 1));
        assert_eq!(index.count(9, 9), (1, 0));
        assert_eq!(index.count(12, 99), (0, 0));
        assert_eq!(span_coverage(&index, 9, 11, &[]), Some(1.0 / 3.0));
        assert_eq!(span_coverage(&index, 9, 9, &[]), Some(0.0));
        assert_eq!(span_coverage(&index, 12, 99, &[]), None);
        // A clipped exclusion outside the span removes nothing.
        assert_eq!(span_counts(&index, 10, 11, &[(1, 9), (12, 200)]), (2, 1));
    }

    #[test]
    /// Native coverage maps are keyed by strings ("10" < "9"), so the index must sort numerically.
    fn coverage_index_sorts_points_given_in_string_key_order() {
        let index = CoverageIndex::new([(10, 0), (100, 1), (9, 1), (99, 0)]);
        assert_eq!(index.lines, vec![9, 10, 99, 100]);
        assert_eq!(index.hit_prefix, vec![0, 1, 1, 1, 2]);
        assert_eq!(index.count(9, 10), (2, 1));
        assert_eq!(index.count(11, 100), (2, 1));
    }

    #[test]
    /// Assign coverage to the innermost callable and exclude nested callable spans.
    fn collect_owns_coverage_by_innermost_callable_with_nested_lambdas() {
        let source = "class C
{
    void Outer()
    {
        System.Action a = () =>
        {
            int x = 1;
        };
        int Local()
        {
            System.Action b = () =>
            {
                int z = 3;
            };
            b();
            return 2;
        }
        int y = Local();
    }
}";
        // Every line is covered except 7 (outer lambda), 13 (inner lambda)
        // and 15 (local function body).
        let points: Vec<(usize, u64)> = (1..=20)
            .map(|line| (line, if matches!(line, 7 | 13 | 15) { 0 } else { 1 }))
            .collect();
        let items = collect_with_coverage(source, &points);
        assert_eq!(items.len(), 4);

        let at = |line| items.iter().find(|item| item.line == line).unwrap();

        // Outer: 3, 4, 18, 19 all hit; nested spans 5..=8 and 9..=17 removed.
        let outer = at(3);
        assert_eq!(
            (outer.name.as_str(), outer.end_line, outer.complexity),
            ("Outer", 19, 1)
        );
        assert_eq!(outer.coverage, Some(4.0 / 4.0));

        // Outer lambda: 5, 6, 8 hit and 7 misses.
        let outer_lambda = at(5);
        assert_eq!(outer_lambda.name, "lambda_expression");
        assert_eq!((outer_lambda.end_line, outer_lambda.complexity), (8, 1));
        assert_eq!(outer_lambda.coverage, Some(3.0 / 4.0));

        // Local: 9, 10, 16, 17 hit and 15 misses; nested span 11..=14 removed.
        let local = at(9);
        assert_eq!(
            (local.name.as_str(), local.end_line, local.complexity),
            ("Local", 17, 1)
        );
        assert_eq!(local.coverage, Some(4.0 / 5.0));

        // Inner lambda: 11, 12, 14 hit and 13 misses.
        let inner_lambda = at(11);
        assert_eq!(inner_lambda.name, "lambda_expression");
        assert_eq!((inner_lambda.end_line, inner_lambda.complexity), (14, 1));
        assert_eq!(inner_lambda.coverage, Some(3.0 / 4.0));
    }

    #[test]
    /// Directive conditions are compile-time expressions and add no decisions,
    /// while code inside their branches is scored as usual.
    fn directive_conditions_add_no_decisions_but_branch_code_does() {
        let score = |source: &str| {
            let items = collect_with_limits(source, 1_000_000, 1_000_000).unwrap();
            assert_eq!(items.len(), 1);
            items[0].complexity
        };
        let plain = "class C { void M() { int a = 1; int b = 2; int c = 3; } }";
        let directives = "class C { void M() {
#if A && B
        int a = 1;
#elif C || D
        int b = 2;
#else
        int c = 3;
#endif
    } }";
        assert_eq!(score(directives), score(plain));
        assert_eq!(score(directives), 1);

        // Base 1, the branch's `if`, and its `&&`: two decisions beyond the base.
        let inside = "class C { void M() {
#if A && B
        if (x && y) { int a = 1; }
#elif C || D
        int b = 2;
#endif
    } }";
        assert_eq!(score(inside), 3);

        // A comment before or after the condition does not expose it.
        let commented = "class C { void M() {
#if /* a && b */ A && B // c && d
        int a = 1;
#elif /* x */ C || D
        int b = 2;
#endif
    } }";
        assert_eq!(score(commented), 1);
    }

    /// Hand-written source that uses every kind named in [`CLASSES`]: every callable
    /// form, nested callables, every decision form, logical and other operators,
    /// comments as extras, and operator spellings inside literals and comments.
    const EDGE: &str = r#"
class C<T> {
    /* c0 */ int P => a && b ? 1 : 2; // c1
    int this[int i, params string[] r] => i ?? 0;
    int Q { get { return x ?? y; } set => z ??= value; }
    int R { get; set; }
    abstract void A();
    public static C<T> operator checked +(C<T> a, C<T> b) => a;
    public static explicit operator checked int(C<T> c) { return 0; }
    ~C() { }
    C() : base() { Action a = delegate { if (x) { } }; Func<int,int> f = x => x switch { 1 => 2, _ => 3, var y when y > 2 => 4 }; }
    void M() {
        switch (x) { case 1: case 2 when q: break; default: break; }
        int L() { Action b = () => { while (p || q) { } }; return 1; }
        try { } catch (E e) when (e != null) { } catch { }
        foreach (var i in xs) for (;;) do { } while (a /* && */ || b);
        var s = "&&" + '|' + (a & b) + (c | d);
        z += 1;
    }
    bool Patterns(int x) => x is > 0 and < 10 or 20;
    void N() {
#if A && B
        int x = 1;
#elif C || !D
        void L() { if (y) { } }
#else
        int z = a ?? b;
#endif
    }
    void O() {
#if /* c && d */ A && B // e || f
        int w = 1;
#endif
    }
}"#;

    /// Small sources for the budget grid, where limits fall inside nested callables.
    const SMALL: [&str; 5] = [
        "",
        "class C { void F() {} }",
        "class C { void F() { Action a = () => { int x = 1; }; } int G() => 1; }",
        "class C { void F() { if (a && b) { void L() { var f = () => () => 1; } } } }",
        "class C { int P { get => 1; set { } } void G() { switch (x) { case 1: break; } } }",
    ];

    /// Deterministic generator of valid C# with nested callables and decisions.
    struct Generator(u64);

    impl Generator {
        fn below(&mut self, bound: u64) -> u64 {
            lcg_below(&mut self.0, bound)
        }

        fn gap(&mut self) -> &'static str {
            if self.below(3) == 0 {
                "\n"
            } else {
                " "
            }
        }

        fn block(&mut self, depth: u32) -> String {
            let count = self.below(4);
            let mut text = String::new();
            for _ in 0..count {
                text.push_str(&self.statement(depth));
                text.push_str(self.gap());
            }
            text
        }

        fn statement(&mut self, depth: u32) -> String {
            if depth == 0 {
                return ["x++;", "z ??= q;", "var u = a != b;", "var t = c ? a : b;"]
                    [self.below(4) as usize]
                    .to_owned();
            }
            let d = depth - 1;
            let g = self.gap();
            match self.below(18) {
                0 => format!(
                    "if (a && b) {{{g}{}}} else {{ {} }}",
                    self.block(d),
                    self.block(d)
                ),
                1 => format!("if (c) x++; else {{ {} }}", self.block(d)),
                2 => format!("for (int i = 0; i < n; i++) {{{g}{}}}", self.block(d)),
                3 => format!("foreach (var e in xs) {{ {} }}", self.block(d)),
                4 => format!("while (a || b) {{{g}{}}}", self.block(d)),
                5 => format!("do {{ {} }} while (p ?? q);", self.block(d)),
                6 => format!(
                    "try {{ {} }} catch (E e) when (e != null) {{{g}{}}} catch {{ }}",
                    self.block(d),
                    self.block(d)
                ),
                7 => format!(
                    "switch (x) {{ case 1:{g}case 2: {{ {} }} break; default: break; }}",
                    self.block(d)
                ),
                8 => "var s = x switch { 1 => a, var y when y > 2 => b, _ => c };".to_owned(),
                9 => format!("Action a = () => {{{g}{}}};", self.block(d)),
                10 => "Func<int, int> f = y => y ?? 0;".to_owned(),
                11 => format!("Action h = delegate {{ {} }};", self.block(d)),
                12 => format!("int L(int p) {{{g}{} return p; }}", self.block(d)),
                13 => "int K(int p) => p > 0 ? p : -p;".to_owned(),
                14 => format!(
                    "Func<Func<int>> w = () =>{g}() => {{ {} return 1; }};",
                    self.block(d)
                ),
                15 => "// a && b || c\n".to_owned(),
                16 => format!(
                    "\n#if A && B\n{}\n#elif C || D\n{}\n#else\nx++;\n#endif\n",
                    self.block(d),
                    self.block(d)
                ),
                _ => self.statement(0),
            }
        }

        fn member(&mut self, index: usize) -> String {
            let b = self.block(3);
            let g = self.gap();
            match self.below(10) {
                0 => format!("int P{index} => a && b ? 1 : 2;"),
                1 => "int this[int i] => i ?? 0;".to_owned(),
                2 => format!("int Q{index} {{ get {{{g}{b} return 1; }} set => z ??= value; }}"),
                3 => format!("C() {{{g}{b}}}"),
                4 => format!("~C() {{ {b} }}"),
                5 => format!("public static C operator +(C a, C b) {{{g}{b} return a; }}"),
                6 => "public static explicit operator int(C c) => 0;".to_owned(),
                7 => format!("int R{index} {{ get; set; }}"),
                _ => format!("void M{index}() {{{g}{b}}}"),
            }
        }

        fn program(&mut self) -> String {
            let mut text = String::from("class C {\n");
            for index in 0..1 + self.below(6) as usize {
                text.push_str(&self.member(index));
                text.push('\n');
            }
            text.push('}');
            text
        }
    }

    /// Repository C# files, the hand-written sources and generated programs.
    fn corpus() -> Vec<(String, String)> {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            let mut entries: Vec<_> = std::fs::read_dir(dir)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .collect();
            entries.sort();
            for path in entries {
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|e| e == "cs") {
                    out.push(path);
                }
            }
        }
        let mut files = Vec::new();
        walk(std::path::Path::new("tests"), &mut files);
        walk(std::path::Path::new("examples"), &mut files);
        assert!(files.len() >= 10, "repository C# fixtures not found");
        let mut sources: Vec<(String, String)> = files
            .iter()
            .map(|p| (p.display().to_string(), std::fs::read_to_string(p).unwrap()))
            .collect();
        sources.push(("<edge>".into(), EDGE.into()));
        sources.push(("<scopes>".into(), SCOPES.into()));
        sources.push((
            "<file-scoped>".into(),
            "namespace A.B;\nclass C<T> { void F() { } }\nclass D { int P { get { return 1; } } }\n".into(),
        ));
        sources.extend(
            SMALL
                .iter()
                .map(|s| ("<small>".to_owned(), (*s).to_owned())),
        );
        let mut generator = Generator(0x5eed_cafe_f00d_0001);
        sources.extend((0..150).map(|i| (format!("<generated {i}>"), generator.program())));
        sources
    }

    /// Every named node under `root`, in pre-order.
    fn named_nodes(root: Node<'_>) -> Vec<Node<'_>> {
        let mut cursor = root.walk();
        let mut stack = vec![root];
        let mut nodes = Vec::new();
        while let Some(node) = stack.pop() {
            nodes.push(node);
            let children: Vec<_> = node.named_children(&mut cursor).collect();
            stack.extend(children.into_iter().rev());
        }
        nodes
    }

    /// Run one traversal and render its items and outcome, partial items included.
    fn render(out: &[Item], result: Result<()>) -> String {
        match result {
            Ok(()) => format!("{out:?}"),
            Err(error) => format!("ERR {:?} {error} {out:?}", error.kind()),
        }
    }

    fn sentinel() -> Item {
        Item {
            file: "Earlier.cs".into(),
            name: "Earlier".into(),
            kind: "method_declaration".into(),
            line: 1,
            column: 1,
            end_line: 1,
            complexity: 1,
            coverage: None,
            crap: 1.0,
            scope: String::new(),
            signature: "Earlier()".into(),
            baseline: None,
            unevidenced_lines: Vec::new(),
            fingerprint: String::new(),
            occurrence: 0,
            baseline_crap: None,
        }
    }

    /// Compare [`collect`] with the reference on one root and budget pair, starting from
    /// an earlier file's item. Returns the traversal and whether the reference succeeded.
    fn compare(
        kinds: &KindTable,
        root: Node<'_>,
        source: &str,
        cov: Option<&CoverageIndex>,
        budgets: (usize, usize),
        context: &str,
    ) -> (Traversal, bool) {
        let (tb, cb) = budgets;
        let mut want = vec![sentinel()];
        let reference = collect_reference(root, source, "F.cs", cov, &mut want, tb, cb);
        let reference_ok = reference.is_ok();
        let want = render(&want, reference);
        let mut got = vec![sentinel()];
        let result = collect(kinds, root, source, "F.cs", cov, &mut got, tb, cb);
        let traversal = *result.as_ref().unwrap_or(&Traversal::Reference);
        let got = render(&got, result.map(|_| ()));
        assert_eq!(got, want, "{context} tb={tb} cb={cb}");
        (traversal, reference_ok)
    }

    #[test]
    /// The kind table classifies every node of the corpus exactly as the string comparisons do.
    fn kind_table_matches_string_classification_on_every_corpus_node() {
        let kinds = KindTable::new(&csharp());
        for (name, source) in corpus() {
            let tree = parse(&source);
            let mut scratch = tree.walk();
            for node in named_nodes(tree.root_node()) {
                let context = format!("{} at {:?} in {name}", node.kind(), node.start_position());
                assert_eq!(kinds.callable(node), callable(node), "callable: {context}");
                assert_eq!(
                    kinds.decision(node, &mut scratch),
                    decision(node, &source),
                    "decision: {context}"
                );
            }
        }
    }

    #[test]
    /// Every classified name and field exists in the grammar and occurs in the edge source,
    /// so the classification test above exercises every entry of the table.
    fn kind_table_entries_exist_in_the_grammar_and_the_edge_source() {
        let language = csharp();
        let kinds = KindTable::new(&language);
        assert_eq!(kinds.classes.len(), language.node_kind_count());
        assert!(
            kinds.body.is_some()
                && kinds.value.is_some()
                && kinds.operator.is_some()
                && kinds.condition.is_some()
        );
        let tree = parse(EDGE);
        let mut seen = std::collections::BTreeSet::new();
        let mut cursor = tree.walk();
        let mut stack = vec![tree.root_node()];
        while let Some(node) = stack.pop() {
            seen.insert(node.kind());
            stack.extend(node.children(&mut cursor));
        }
        for &(name, class) in CLASSES {
            let ids: Vec<u16> = (0..language.node_kind_count() as u16)
                .filter(|&id| language.node_kind_for_id(id) == Some(name))
                .collect();
            assert!(!ids.is_empty(), "{name} is not a kind of the grammar");
            for id in ids {
                assert_eq!(kinds.classes[usize::from(id)], class, "{name}");
            }
            assert!(seen.contains(name), "{name} does not occur in EDGE");
        }
        let unclassified = language.id_for_node_kind("identifier", true);
        assert_eq!(kinds.classes[usize::from(unclassified)], Class::Other);
    }

    #[test]
    /// With production budgets the single pass finishes on every corpus source, with and
    /// without coverage, and its items equal the reference's.
    fn single_pass_matches_reference_on_corpus() {
        let kinds = KindTable::new(&csharp());
        let mut callables = 0;
        for (name, source) in corpus() {
            let tree = parse(&source);
            let lines = source.lines().count().max(1);
            let index = CoverageIndex::new((1..=lines).map(|l| (l, (l % 3) as u64)));
            for cov in [None, Some(&index)] {
                let budgets = (1_000_000, 1_000_000);
                let (traversal, ok) =
                    compare(&kinds, tree.root_node(), &source, cov, budgets, &name);
                assert!(ok, "{name}");
                assert_eq!(traversal, Traversal::SinglePass, "{name}");
            }
            callables += named_nodes(tree.root_node())
                .into_iter()
                .filter(|&n| callable(n))
                .count();
        }
        assert!(callables > 1000, "corpus has only {callables} callables");
    }

    #[test]
    /// Started below the tree root, the single pass stays inside the given subtree.
    fn single_pass_matches_reference_on_every_subtree() {
        let kinds = KindTable::new(&csharp());
        let mut generator = Generator(0x0dd_ba11);
        let sources = [EDGE.to_owned(), generator.program(), generator.program()];
        for source in &sources {
            let tree = parse(source);
            let index = CoverageIndex::new((1..=40).map(|l| (l, (l % 2) as u64)));
            for node in named_nodes(tree.root_node()) {
                let context = format!("subtree {} at {:?}", node.kind(), node.start_position());
                let budgets = (1_000_000, 1_000_000);
                let (traversal, _) = compare(&kinds, node, source, Some(&index), budgets, &context);
                assert_eq!(traversal, Traversal::SinglePass, "{context}");
            }
        }
    }

    #[test]
    /// On every budget pair up to 40, the result, error, partial items and limit reported
    /// first equal the reference's, and the reference runs exactly when a limit is hit.
    fn collect_matches_reference_on_budget_boundaries() {
        let kinds = KindTable::new(&csharp());
        let mut generator = Generator(0x00b0_d6e7);
        let mut sources: Vec<String> = SMALL.iter().map(|s| (*s).to_owned()).collect();
        sources.push(EDGE.to_owned());
        sources.extend((0..3).map(|_| generator.program()));
        let (mut fast, mut fallback) = (0, 0);
        for source in &sources {
            let tree = parse(source);
            for tb in 0..=40 {
                for cb in 0..=40 {
                    let context = format!("{source:.60}");
                    let (traversal, ok) =
                        compare(&kinds, tree.root_node(), source, None, (tb, cb), &context);
                    let expected = if ok {
                        Traversal::SinglePass
                    } else {
                        Traversal::Reference
                    };
                    assert_eq!(traversal, expected, "{context} tb={tb} cb={cb}");
                    if ok {
                        fast += 1;
                    } else {
                        fallback += 1;
                    }
                }
            }
        }
        assert!(
            fast > 100 && fallback > 100,
            "fast={fast} fallback={fallback}"
        );
    }

    #[test]
    /// The callable limit fires inside the first callable before the tree limit is reached,
    /// and the fallback reports it, as the reference does.
    fn fallback_reports_the_limit_the_reference_reports_first() {
        let source = "class C { void F() { int a = 1; int b = 2; } void G() {} }";
        let tree = parse(source);
        let kinds = KindTable::new(&csharp());
        let mut items = Vec::new();
        let error = collect(
            &kinds,
            tree.root_node(),
            source,
            "C.cs",
            None,
            &mut items,
            9,
            6,
        )
        .err()
        .unwrap();
        assert_eq!(error.to_string(), "callable resource limit exceeded");
        assert!(items.is_empty());
    }

    #[test]
    /// One table built once serves parsers on several threads by shared reference.
    fn kind_table_is_shared_across_threads() {
        let kinds = KindTable::new(&csharp());
        let mut generator = Generator(0x7ead);
        let sources: Vec<String> = (0..8).map(|_| generator.program()).collect();
        let sequential: Vec<String> = sources
            .iter()
            .map(|source| {
                let tree = parse(source);
                let mut items = Vec::new();
                collect_reference(
                    tree.root_node(),
                    source,
                    "F.cs",
                    None,
                    &mut items,
                    1_000_000,
                    1_000_000,
                )
                .unwrap();
                format!("{items:?}")
            })
            .collect();
        let kinds = &kinds;
        let parallel: Vec<String> = std::thread::scope(|scope| {
            let workers: Vec<_> = sources
                .iter()
                .map(|source| {
                    scope.spawn(move || {
                        let tree = parse(source);
                        let mut items = Vec::new();
                        let traversal = collect(
                            kinds,
                            tree.root_node(),
                            source,
                            "F.cs",
                            None,
                            &mut items,
                            1_000_000,
                            1_000_000,
                        )
                        .unwrap();
                        assert_eq!(traversal, Traversal::SinglePass);
                        format!("{items:?}")
                    })
                })
                .collect();
            workers.into_iter().map(|w| w.join().unwrap()).collect()
        });
        assert_eq!(parallel, sequential);
    }

    /// Score `source` with every line in `supplied` given a point (hit when
    /// the second value is positive), then complete the coverage.
    fn completed(source: &str, supplied: &[(usize, u64)]) -> Vec<Item> {
        let language: Language = tree_sitter_c_sharp::LANGUAGE.into();
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&language).unwrap();
        let tree = parser.parse(source, None).unwrap();
        let kinds = KindTable::new(&language);
        let index = CoverageIndex::new(supplied.iter().copied());
        let mut items = Vec::new();
        collect(
            &kinds,
            tree.root_node(),
            source,
            "a.cs",
            Some(&index),
            &mut items,
            1_000_000,
            1_000_000,
        )
        .unwrap();
        complete_coverage(&kinds, tree.root_node(), source, &index, &mut items);
        items
    }

    fn unevidenced<'a>(items: &'a [Item], name: &str) -> &'a [usize] {
        &items
            .iter()
            .find(|i| i.name == name)
            .unwrap()
            .unevidenced_lines
    }

    #[test]
    fn merged_membership_matches_scanning_the_original_spans() {
        for spans in [
            vec![],
            vec![(9, 9), (3, 5), (4, 7), (3, 3), (10, 12), (12, 14)],
        ] {
            let merged = merge_ranges(spans.clone());
            for line in (1..=16).rev().chain([3, 9, 8, 9]) {
                assert_eq!(
                    in_merged_ranges(&merged, line),
                    spans.iter().any(|&(a, b)| a <= line && line <= b),
                    "line {line}, spans {spans:?}"
                );
            }
        }
    }

    #[test]
    fn completion_excludes_both_ends_of_nested_spans_but_keeps_gaps() {
        let source = "class C { void F() {
            A();
            B();
            G(() => {
                H();
            }); B();
            B(); B();
            B(); void L() {} B();
            B();
        } }";
        let items = completed(source, &[(2, 1)]);
        assert_eq!(unevidenced(&items, "F"), [3, 7, 9]);
        assert_eq!(coverage_of(&items, "F"), Some(0.25));
    }

    #[test]
    fn executable_lines_without_points_count_as_uncovered() {
        let source = "class C {\n int F(int x) {\n  if (x > 0)\n   return 1;\n  return 0;\n }\n}\n";
        let items = completed(source, &[(3, 1), (4, 1)]);
        assert_eq!(items[0].unevidenced_lines, [5]);
        assert_eq!(items[0].coverage, Some(2.0 / 3.0));
        // CRAP uses the completed coverage: 2^2 * (1/3)^3 + 2.
        assert!((items[0].crap - (4.0 / 27.0 + 2.0)).abs() < 1e-12);
        // With every line supplied nothing changes.
        let items = completed(source, &[(3, 1), (4, 1), (5, 0)]);
        assert!(items[0].unevidenced_lines.is_empty());
        assert_eq!(items[0].coverage, Some(2.0 / 3.0));
    }

    /// The coverage of the item named `name`.
    fn coverage_of(items: &[Item], name: &str) -> Option<f64> {
        items.iter().find(|i| i.name == name).unwrap().coverage
    }

    #[test]
    fn a_callable_sharing_every_covered_line_is_measured_on_its_own_lines() {
        for (source, name) in [
            ("class C {\n public int this[string k] => Score(k, s => s.Length > 3 ? 1 : 0);\n}\n", "this[string]"),
            ("class C {\n int F(string k) { return Score(k, s => s.Length > 3 ? 1 : 0); }\n}\n", "F"),
            ("class C {\n int F() { int L() => 1; return L(); }\n}\n", "F"),
        ] {
            for (hits, coverage) in [(1, 1.0), (0, 0.0)] {
                let items = completed(source, &[(2, hits)]);
                assert_eq!(coverage_of(&items, name), Some(coverage), "{source}");
                assert!(unevidenced(&items, name).is_empty(), "{source}");
                let complexity = f64::from(items[0].complexity);
                let missed = 1.0 - coverage;
                assert_eq!(items[0].crap, complexity * complexity * missed + complexity);
            }
            // A point on another callable's line is still no evidence.
            assert_eq!(coverage_of(&completed(source, &[(1, 1), (3, 1)]), name), None);
        }
    }

    #[test]
    fn a_callable_with_a_line_outside_nested_spans_ignores_the_shared_ones() {
        // Line 3 holds the lambda, whose miss stays the lambda's.
        let source = "class C {\n int F()\n { G(() => 1);\n  return 2;\n }\n}\n";
        let items = completed(source, &[(3, 0), (4, 1)]);
        assert_eq!(coverage_of(&items, "F"), Some(1.0));
        assert_eq!(coverage_of(&items, "lambda_expression"), Some(0.0));
    }

    #[test]
    fn only_lines_with_code_of_the_callable_itself_are_its_own() {
        // Line 2: the call. Lines 3 and 4: the lambda alone, and a comment.
        // Line 5: the lambda's end and another argument of the call.
        let source = "class C {\n int F() => G(() => {\n   A();\n  /* F */ B();\n  }, 7);\n}\n";
        assert_eq!(
            coverage_of(&completed(source, &[(2, 1), (3, 0), (4, 0), (5, 0)]), "F"),
            Some(0.5)
        );
        let closers = "class C {\n int F() => G[H(() => {\n   A();\n  })];\n}\n";
        assert_eq!(
            coverage_of(&completed(closers, &[(2, 1), (3, 0), (4, 0)]), "F"),
            Some(1.0)
        );
        assert_eq!(
            coverage_of(&completed(closers, &[(3, 1), (4, 1)]), "F"),
            None
        );
        // Line 4 is owned only by the end of a token that starts on line 2.
        let text = "class C {\n string F() => G(() => 1, @\"a\nb\nc\", () => {\n  });\n}\n";
        assert_eq!(
            coverage_of(&completed(text, &[(2, 0), (4, 1)]), "F"),
            Some(0.5)
        );
    }

    #[test]
    fn shared_lines_count_with_executable_lines_that_have_no_point() {
        let source = "class C {\n void F() {\n  G(() => 1);\n  G(() => 2);\n  H();\n }\n}\n";
        let items = completed(source, &[(3, 1)]);
        assert_eq!(unevidenced(&items, "F"), [4, 5]);
        assert_eq!(coverage_of(&items, "F"), Some(1.0 / 3.0));
    }

    #[test]
    fn a_callable_without_any_point_stays_absent() {
        let items = completed(
            "class C {\n int F() {\n  return 0;\n }\n int G() {\n  return 1;\n }\n}\n",
            &[(6, 1)],
        );
        assert_eq!(items[0].coverage, None);
        assert!(items[0].unevidenced_lines.is_empty());
        assert_eq!(items[1].coverage, Some(1.0));
    }

    #[test]
    fn every_counted_statement_kind_marks_its_first_line() {
        let source = "class C {\n int F(object o, int[] xs) {\n  M();\n  int a = 1;\n  while (a < 2) {\n   a++;\n   if (a > 5) break;\n   continue;\n  }\n  switch (a) { default: goto end; }\n  end:\n  lock (o) { }\n  using (var d = (System.IDisposable)o) { }\n  throw new System.Exception();\n }\n System.Collections.Generic.IEnumerable<int> G() {\n  yield return 1;\n }\n}\n";
        let items = completed(source, &[(2, 1), (16, 1)]);
        // `lock` (12) is left out: Coverlet reports no point for its line.
        assert_eq!(unevidenced(&items, "F"), [3, 4, 5, 6, 7, 8, 10, 13, 14]);
        assert_eq!(unevidenced(&items, "G"), [17]);
    }

    #[test]
    fn uncertain_statements_are_not_counted() {
        // Declarations without an initializer, `try`, `do`, `for`, `foreach`,
        // blocks and labels may have no sequence point on their first line.
        let source = "class C {\n void F(int[] xs) {\n  const int k = 1;\n  try {\n  } finally {\n  }\n  do\n  {\n  } while (false);\n  for (;;)\n  { }\n  foreach (var x in xs)\n  { }\n  {\n  }\n }\n}\n";
        let items = completed(source, &[(2, 1)]);
        assert!(unevidenced(&items, "F").is_empty(), "{items:?}");
    }

    #[test]
    fn a_declaration_without_an_initializer_is_not_counted() {
        let items = completed(
            "class C {\n void F() {\n  int a;\n  int b, c = 1;\n }\n}\n",
            &[(2, 1)],
        );
        assert_eq!(unevidenced(&items, "F"), [4]);
    }

    #[test]
    fn arrow_and_lambda_expression_bodies_are_executable() {
        let source = "class C {\n int P =>\n  1;\n int F() =>\n  // why\n  2;\n void G() {\n  System.Func<int> f = () =>\n   3;\n }\n}\n";
        let items = completed(source, &[(2, 1), (4, 1), (7, 1), (8, 1)]);
        assert_eq!(unevidenced(&items, "P"), [3]);
        // The expression's line, not the comment's.
        assert_eq!(unevidenced(&items, "F"), [6]);
        assert_eq!(unevidenced(&items, "lambda_expression"), [9]);
        // The declaration's line holds the lambda, so it belongs to the lambda.
        assert!(unevidenced(&items, "G").is_empty());
    }

    #[test]
    fn nested_callables_own_their_lines() {
        let source =
            "class C {\n int F() {\n  int L() {\n   return 1;\n  }\n  return L();\n }\n}\n";
        let items = completed(source, &[(2, 1), (3, 1)]);
        assert_eq!(unevidenced(&items, "F"), [6]);
        assert_eq!(unevidenced(&items, "L"), [4]);
    }

    #[test]
    fn conditional_regions_and_line_directives_are_left_alone() {
        let source = "class C {\n void F() {\n#if DEBUG\n  A();\n#if X\n  B();\n#endif\n  C();\n#endif\n  D();\n }\n}\n";
        let items = completed(source, &[(2, 1)]);
        assert_eq!(unevidenced(&items, "F"), [10]);
        // `#line` remaps lines, so nothing is derived for the file.
        let remapped = format!("#line 100 \"x.cs\"\n{source}");
        let items = completed(&remapped, &[(3, 1)]);
        assert!(unevidenced(&items, "F").is_empty());
        // A directive word only counts as a whole word.
        assert_eq!(
            conditional_lines("#iffy\n#lineage\nx\n", &[]),
            Some(vec![false, false, false])
        );
    }

    #[test]
    fn directive_text_in_comments_and_strings_changes_nothing() {
        // Whatever the text, the call after it is executable and has no point.
        let around = |open: &str, text: &str, close: &str| {
            format!("class C {{\n void F() {{\n{open}\n{text}\n  {close}\n\n\n  A();\n }}\n}}\n")
        };
        let forms = [
            ("/*", "*/"),
            ("  B(); /* x", "*/"),
            ("  var s = @\"", "\";"),
            ("  var s = $@\"{1}", "{2}\";"),
            ("  var s = \"\"\"", "\"\"\";"),
            ("  var s = $\"\"\"", "\"\"\";"),
            ("  var s = $$\"\"\"", "{{1}} x\n  \"\"\";"),
        ];
        for (open, close) in forms {
            for text in [
                "plain",
                "  #line 100",
                "  #if FOO",
                "  #endif",
                "  # if FOO",
            ] {
                let source = around(open, text, close);
                let last = source.lines().count() - 2;
                let items = completed(&source, &[(3, 1)]);
                assert_eq!(unevidenced(&items, "F"), [last], "{source}");
            }
        }
    }

    #[test]
    fn directives_next_to_comments_still_apply() {
        // A directive right after a comment is real.
        for comment in ["/*\n*/", "/// a\n/// b"] {
            let source = format!(
                "class C {{\n void F() {{\n{comment}\n#if X\n  A();\n#endif\n  B();\n }}\n}}\n"
            );
            assert_eq!(unevidenced(&completed(&source, &[(2, 1)]), "F"), [8]);
            let remapped = format!("{comment}\n#line 100\n{source}");
            assert!(unevidenced(&completed(&remapped, &[(5, 1)]), "F").is_empty());
        }
    }
}
