//! Every branch of a file's `#if` groups, from a grammar that parses only one.
//!
//! The grammar parses the first branch of an `#if` as code and emits everything
//! from its `#elif` or `#else` to the `#endif` as one opaque token. Callables
//! and decisions in the other branches are scored too, so [`Variants`] parses
//! the text again for them: in each further text the branch just read is
//! blanked and the next directive becomes the `#if`, until no branch is opaque.
//! Every text has the same length and lines, so all positions are the file's.
//!
//! A branch without code (nothing, or only `#error`) can stand where an
//! expression must. Its text then keeps the code of a neighbouring branch, so
//! that the rest of the file still parses.
//!
//! [`Joined`] then shows the trees as one. The code around a group comes from
//! the tree its first branch was read in, and the group holds the nodes of each
//! branch in order, between its directives. That needs each branch to be a
//! whole list of nodes, or one whole expression, at the same place in every
//! tree, where [`crate::placement`] allows a conditional. A group that is
//! anything else is `misplaced`, and the caller treats the file like one that
//! does not parse as written.

use crate::placement;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use tree_sitter::{Node, Point, Tree, TreeCursor};

/// Most texts parsed for one file. Each takes one more branch of every group
/// that has one left, so only a longer `#elif` chain, or an equal total of
/// nested branches, exceeds it.
const MAX_TREES: usize = 64;

/// Most bytes of text parsed for one file when it takes more than one text. The
/// trees are held together and can take over 80 times the memory of their text.
/// Up to 256 KiB, [`MAX_TREES`] is reached first.
const MAX_TEXT_BYTES: usize = 16 * 1024 * 1024;

/// Deepest nesting of `#if` groups that is joined.
const MAX_DEPTH: usize = 128;

/// Whether `node` is a comment or a directive part, which can stand anywhere.
pub(crate) fn is_extra(node: Node<'_>) -> bool {
    let kind = node.kind();
    matches!(
        kind,
        "comment" | "documentation_comment" | "ignored_directive"
    ) || kind.starts_with("preproc_")
        || kind == "#" && !node.is_named()
}

/// Whether `node` is the part of a conditional group after a `#`.
fn is_conditional(node: Node<'_>) -> bool {
    matches!(node.kind(), "preproc_if" | "preproc_else" | "preproc_endif")
}

/// The `#`, spaces and name of the directive at `at`, and the name alone.
pub(crate) fn directive_word(source: &str, at: usize) -> (Range<usize>, &str) {
    let rest = &source[at + 1..];
    let name = rest.trim_start_matches([' ', '\t']);
    let len = name
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    let start = at + 1 + rest.len() - name.len();
    (at..start + len, &name[..len])
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    If,
    /// The opaque token of every branch after the first.
    Rest,
    End,
    /// A directive the compiler rejects.
    Invalid,
}

/// One part of a conditional group in a tree.
struct Directive<'t> {
    part: Part,
    start: usize,
    hash: Option<Node<'t>>,
    node: Node<'t>,
}

/// Whether the expression of an `#if` has all its operands and parentheses.
/// The grammar accepts unfinished ones.
fn complete(condition: Option<Node<'_>>) -> bool {
    let mut pending = vec![condition];
    while let Some(node) = pending.pop() {
        let Some(node) = node.filter(|n| !n.byte_range().is_empty()) else {
            return false;
        };
        match node.kind() {
            "binary_expression" => {
                pending.extend(["left", "right"].map(|f| node.child_by_field_name(f)));
            }
            "unary_expression" => pending.push(node.child_by_field_name("argument")),
            "parenthesized_expression" => {
                let last = node.child(node.child_count().saturating_sub(1));
                if last.is_none_or(|n| n.kind() != ")" || n.byte_range().is_empty()) {
                    return false;
                }
                let mut cursor = node.walk();
                pending.push(node.named_children(&mut cursor).find(|n| !is_extra(*n)));
            }
            _ => {}
        }
    }
    true
}

/// The conditional and invalid directives of a tree, in source order.
fn directives(root: Node<'_>) -> Vec<Directive<'_>> {
    let mut found = Vec::new();
    let mut hash = None;
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        let kind = node.kind();
        let mut descend = true;
        if kind == "#" && !node.is_named() {
            hash = Some(node);
        } else if kind.starts_with("preproc_") {
            descend = false;
            let hash = hash.take();
            let unexpected = node.child_by_field_name("unexpected").is_some();
            let part = match kind {
                "preproc_if" if unexpected || !complete(node.child_by_field_name("condition")) => {
                    Some(Part::Invalid)
                }
                "preproc_if" => Some(Part::If),
                "preproc_else" => Some(Part::Rest),
                "preproc_endif" if unexpected => Some(Part::Invalid),
                "preproc_endif" => Some(Part::End),
                "preproc_invalid" => Some(Part::Invalid),
                _ => None,
            };
            found.extend(part.map(|part| Directive {
                part,
                start: hash.map_or(node.start_byte(), |h| h.start_byte()),
                hash,
                node,
            }));
        }
        if descend && cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return found;
            }
        }
    }
}

/// One branch: the tree that has it as code, its directive, and its text.
struct Branch {
    tree: usize,
    directive: usize,
    text: Range<usize>,
}

/// One `#if` group, in positions of the source.
struct Group {
    branches: Vec<Branch>,
    /// Start of the `#endif`, and its end without the line break.
    endif: Range<usize>,
    /// Whether the branch read last is an `#else`, which must be the last one.
    at_else: bool,
}

impl Group {
    fn start(&self) -> usize {
        self.branches[0].directive
    }
}

/// The trees of one source that together have every branch as code.
pub(crate) struct Variants {
    trees: Vec<Tree>,
    groups: Vec<Group>,
    /// Directives the compiler rejects, or that were not followed.
    invalid: Vec<usize>,
}

impl Variants {
    /// Trees without conditional groups: the text holds none, or they were
    /// resolved.
    pub(crate) fn single(tree: Tree) -> Self {
        Self {
            trees: vec![tree],
            groups: Vec::new(),
            invalid: Vec::new(),
        }
    }

    /// Read every branch of `source`, whose own tree is `tree`; `parse` gives
    /// the tree of another text of the same length. Without `all_errors`, stop
    /// at the first tree with an error: it decides the outcome.
    pub(crate) fn read(
        source: &str,
        tree: Tree,
        all_errors: bool,
        mut parse: impl FnMut(&str) -> Option<Tree>,
    ) -> Self {
        let mut all = Self::single(tree);
        if !source.as_bytes().contains(&b'#') {
            return all;
        }
        // Grammars up to 0.24 rejected a final directive without a line break,
        // except `#endif`, so such a file was scored with its conditionals
        // resolved. It still is, or its scores would change.
        let last = source.rfind('\n').map_or(0, |i| i + 1);
        let hash = last + source[last..].len() - source[last..].trim_start().len();
        if source[hash..].starts_with('#') && directive_word(source, hash).1 != "endif" {
            all.invalid.push(hash);
        }
        let mut text = source.to_owned();
        let mut at: HashMap<usize, At> = HashMap::new();
        loop {
            let tree = all.trees.len() - 1;
            let (moves, empty) = all.scan(tree, &text, &mut at);
            if !empty.is_empty() {
                let filled = fill(&text, &empty);
                if let Some(t) = parse(&filled).filter(|t| !t.root_node().has_error()) {
                    all.trees[tree] = t;
                }
            }
            let failed = all.trees[tree].root_node().has_error() && !all_errors;
            if moves.is_empty() || failed {
                return all;
            }
            let texts = all.trees.len() + 1;
            let fits = texts <= MAX_TREES && texts.saturating_mul(text.len()) <= MAX_TEXT_BYTES;
            let next = fits
                .then(|| {
                    text = advance(&text, &moves);
                    parse(&text)
                })
                .flatten();
            let Some(next) = next else {
                all.invalid.extend(moves.iter().map(|m| m.start));
                return all;
            };
            for m in moves {
                all.groups[m.group].at_else = directive_word(source, m.end).1 == "else";
                at.remove(&m.start);
                at.insert(m.end, At::Moved(m.group));
            }
            all.trees.push(next);
        }
    }

    /// Record the branches that tree number `tree`, of `text`, adds. Return the
    /// groups to move to their next branch, and the starts of the branches
    /// after one without code. A group waits for the ones inside its current
    /// branch, which would otherwise be blanked unread.
    fn scan(
        &mut self,
        tree: usize,
        text: &str,
        at: &mut HashMap<usize, At>,
    ) -> (Vec<Move>, Vec<usize>) {
        struct Open {
            group: Option<usize>,
            start: usize,
            text: usize,
            rest: Option<usize>,
            waits: bool,
            added: bool,
        }
        let Self {
            trees,
            groups,
            invalid,
        } = self;
        let mut open: Vec<Open> = Vec::new();
        let mut moves = Vec::new();
        let mut empty = Vec::new();
        for d in directives(trees[tree].root_node()) {
            match d.part {
                Part::Invalid => invalid.push(d.start),
                // Too deep to be joined: only its `#endif` is paired.
                Part::If if open.len() >= MAX_DEPTH => {
                    invalid.push(d.start);
                    open.push(Open {
                        group: None,
                        start: d.start,
                        text: d.node.end_byte(),
                        rest: None,
                        waits: false,
                        added: false,
                    });
                }
                Part::If => {
                    let (group, added) = match at.get(&d.start) {
                        // One left open by an error in an earlier tree has none yet.
                        Some(&At::Read(group)) => (group, groups[group].branches.is_empty()),
                        Some(&At::Moved(group)) => (group, true),
                        None => {
                            groups.push(Group {
                                branches: Vec::new(),
                                endif: 0..0,
                                at_else: false,
                            });
                            (groups.len() - 1, true)
                        }
                    };
                    at.insert(d.start, At::Read(group));
                    open.push(Open {
                        group: Some(group),
                        start: d.start,
                        text: d.node.end_byte(),
                        rest: None,
                        waits: false,
                        added,
                    });
                }
                Part::Rest => match open.last_mut() {
                    Some(Open { group: None, .. }) => {}
                    // A branch after the `#else`.
                    Some(Open { group: Some(g), .. }) if groups[*g].at_else => {
                        invalid.push(d.start)
                    }
                    Some(o) if o.rest.is_none() => o.rest = Some(d.start),
                    _ => invalid.push(d.start),
                },
                Part::End => {
                    let Some(o) = open.pop() else {
                        invalid.push(d.start);
                        continue;
                    };
                    let Some(index) = o.group else { continue };
                    let group = &mut groups[index];
                    let read = o.text..o.rest.unwrap_or(d.start);
                    if let Some(rest) = o.rest.filter(|_| !has_code(&text[read.clone()])) {
                        empty.push(rest);
                    }
                    if o.added {
                        group.branches.push(Branch {
                            tree,
                            directive: o.start,
                            text: read,
                        });
                    }
                    group.endif = directive_word(text, d.start).0;
                    if let Some(end) = o.rest {
                        if let Some(outer) = open.last_mut() {
                            outer.waits = true;
                        }
                        if !o.waits {
                            moves.push(Move {
                                group: index,
                                first: group.start(),
                                start: o.start,
                                end,
                            });
                        }
                    }
                    // Waiting reaches past a group that has no branch left.
                    if o.waits {
                        if let Some(outer) = open.last_mut() {
                            outer.waits = true;
                        }
                    }
                }
            }
        }
        invalid.extend(open.iter().map(|o| o.start));
        (moves, empty)
    }

    /// Whether a tree has a syntax error or a directive the compiler rejects.
    pub(crate) fn has_error(&self) -> bool {
        !self.invalid.is_empty() || self.trees.iter().any(|t| t.root_node().has_error())
    }

    pub(crate) fn root(&self) -> Node<'_> {
        self.trees[0].root_node()
    }

    /// The trees joined into one.
    pub(crate) fn join(&self) -> Joined<'_> {
        Joined::new(self)
    }
}

/// What stands at the `#if` of a text.
#[derive(Clone, Copy)]
enum At {
    /// A group whose current branch is recorded.
    Read(usize),
    /// A group just moved to a branch that is not recorded yet.
    Moved(usize),
}

/// A group leaving the branch whose directive is at `start` for the one whose
/// directive is at `end`. Its first directive is at `first`.
struct Move {
    group: usize,
    first: usize,
    start: usize,
    end: usize,
}

/// Whether `text` has more than blank lines, directives and `//` comments.
fn has_code(text: &str) -> bool {
    text.lines()
        .map(str::trim_start)
        .any(|line| !line.is_empty() && !line.starts_with('#') && !line.starts_with("//"))
}

/// End of the line that `at` is on, without its line break.
fn line_end(text: &str, at: usize) -> usize {
    text[at..].find(['\r', '\n']).map_or(text.len(), |i| at + i)
}

/// Where the branch whose directive is at `at` ends: the start of the next
/// directive of its group. Skipped branches are read by lines alone, as the
/// compiler reads them.
fn branch_end(text: &str, at: usize) -> usize {
    let mut depth = 0usize;
    let mut start = line_end(text, at);
    for line in text[start..].split_inclusive('\n') {
        let hash = start + line.len() - line.trim_start().len();
        start += line.len();
        if !text[hash..].starts_with('#') || hash >= start {
            continue;
        }
        match directive_word(text, hash).1 {
            "if" => depth += 1,
            "elif" | "else" | "endif" if depth == 0 => return hash,
            "endif" => depth -= 1,
            _ => {}
        }
    }
    text.len()
}

/// Replace the bytes of `range` by spaces, keeping line breaks.
fn blank(out: &mut [u8], range: Range<usize>) {
    for byte in &mut out[range] {
        if !matches!(byte, b'\n' | b'\r') {
            *byte = b' ';
        }
    }
}

/// `text` with every move made: the branches read so far blanked and the next
/// directive turned into an `#if`, in the same number of bytes and lines. A
/// branch without code leaves the code of the one before it in place.
fn advance(text: &str, moves: &[Move]) -> String {
    let mut out = text.as_bytes().to_vec();
    for m in moves {
        let (word, name) = directive_word(text, m.end);
        // An `#else` has no condition, and any symbol does for its place.
        let directive: &[u8] = if name == "else" { b"#if X" } else { b"#if" };
        if has_code(&text[line_end(text, m.end)..branch_end(text, m.end)]) {
            blank(&mut out, m.first..m.end);
        } else {
            blank(&mut out, m.start..line_end(text, m.start));
        }
        blank(&mut out, word);
        out[m.end..m.end + directive.len()].copy_from_slice(directive);
    }
    String::from_utf8(out).expect("whole characters replaced by ASCII")
}

/// `text` with the first branch that has code joined to the branch without code
/// before it, by blanking the directives from each of `starts` to that branch.
fn fill(text: &str, starts: &[usize]) -> String {
    let mut out = text.as_bytes().to_vec();
    for &start in starts {
        let mut at = start;
        loop {
            let end = branch_end(text, at);
            if has_code(&text[line_end(text, at)..end]) {
                let mut directive = start;
                while directive < end {
                    blank(&mut out, directive..line_end(text, directive));
                    directive = branch_end(text, directive);
                }
                break;
            }
            if end == text.len() || directive_word(text, end).1 == "endif" {
                break;
            }
            at = end;
        }
    }
    String::from_utf8(out).expect("whole characters replaced by ASCII")
}

/// Where a branch's nodes are: `nodes` children of `parent` in the branch's text.
#[derive(Clone)]
struct Run<'t> {
    parent: Node<'t>,
    field: &'t str,
    /// The nodes that are not comments or directives.
    solid: Vec<Node<'t>>,
    /// Whether directives such as `#pragma` stand in the branch.
    directives: bool,
}

/// The file-scoped namespaces that start inside a group and go on after it, by
/// node, with the end of the innermost such group. The grammar gives one all
/// that follows it in the file, but what comes after the `#endif` is there
/// whatever the branch, so it belongs to the node that holds the group.
type Clipped = HashMap<usize, usize>;

fn clipped(all: &Variants) -> Clipped {
    let mut out = HashMap::new();
    for tree in &all.trees {
        let root = tree.root_node();
        let mut cursor = root.walk();
        for node in root.children(&mut cursor) {
            if node.kind() != "file_scoped_namespace_declaration" {
                continue;
            }
            let inside = |g: &&Group| {
                !g.branches.is_empty() && (g.start()..g.endif.end).contains(&node.start_byte())
            };
            let innermost = all.groups.iter().filter(inside).max_by_key(|g| g.start());
            if let Some(group) = innermost.filter(|g| g.endif.end < node.end_byte()) {
                out.insert(node.id(), group.endif.end);
            }
        }
    }
    out
}

/// The children of `node`, with those a clipped namespace leaves to it.
fn raw_children<'t>(node: Node<'t>, clipped: &Clipped) -> Vec<Node<'t>> {
    let mut out = Vec::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        out.push(child);
        if let Some(&clip) = clipped.get(&child.id()) {
            let mut inner = child.walk();
            out.extend(
                child
                    .children(&mut inner)
                    .filter(|n| n.start_byte() >= clip),
            );
        }
    }
    out
}

/// Find the branch at `text`, or `None` when it cuts through a node.
fn run<'t>(root: Node<'t>, text: &Range<usize>, clipped: &Clipped) -> Option<Run<'t>> {
    let mut cursor = root.walk();
    loop {
        let parent = cursor.node();
        let mut inside = Run {
            parent,
            field: "",
            solid: Vec::new(),
            directives: false,
        };
        // A solid child that only partly lies in the branch.
        let mut cut = 0;
        let mut into = None;
        let mut more = cursor.goto_first_child_for_byte(text.start).is_some();
        let below = more;
        while more {
            let node = cursor.node();
            let (start, end) = (node.start_byte(), node.end_byte());
            if start >= text.end {
                break;
            }
            if start < end && end > text.start {
                if start >= text.start && end <= text.end {
                    if is_extra(node) {
                        inside.directives |= !is_conditional(node)
                            && !node.kind().ends_with("comment")
                            && node.kind() != "#";
                    } else {
                        inside.field = cursor.field_name().unwrap_or("");
                        inside.solid.push(node);
                    }
                } else if start >= text.start && clipped.contains_key(&node.id()) {
                    inside.solid.push(node);
                    let clip = clipped[&node.id()];
                    let mut inner = node.walk();
                    for n in node.children(&mut inner) {
                        if n.start_byte() >= text.end {
                            break;
                        }
                        if is_extra(n) {
                            continue;
                        }
                        if n.end_byte() > text.end {
                            return None;
                        }
                        if n.start_byte() >= clip {
                            inside.solid.push(n);
                        }
                    }
                } else {
                    cut += 1;
                    into = Some(node);
                }
            }
            more = cursor.goto_next_sibling();
        }
        let Some(into) = into else {
            let after = clipped
                .get(&parent.id())
                .is_some_and(|&clip| clip <= text.start);
            if after {
                inside.parent = parent.parent()?;
            }
            return Some(outermost_allowed(inside));
        };
        if cut > 1 || !inside.solid.is_empty() || inside.directives {
            return None;
        }
        debug_assert!(below);
        cursor.reset(into);
    }
}

/// A branch that is all of a node is also all of its only child, such as the
/// expression in an argument. Take the outermost of them that a conditional
/// can hold, or the branch as it is when none can.
fn outermost_allowed(run: Run<'_>) -> Run<'_> {
    let (mut parent, mut field, mut solid) = (run.parent, run.field, run.solid.clone());
    while !placement::allows(parent.kind(), field, &solid) {
        let &[node] = solid.as_slice() else {
            return run;
        };
        let mut cursor = node.walk();
        let mut children = Vec::new();
        let mut more = cursor.goto_first_child();
        while more {
            let child = cursor.node();
            if !is_extra(child) && !child.byte_range().is_empty() {
                field = cursor.field_name().unwrap_or("");
                children.push(child);
            }
            more = cursor.goto_next_sibling();
        }
        parent = node;
        solid = children;
    }
    Run {
        parent,
        field,
        solid,
        directives: run.directives,
    }
}

/// The node under `root` that stands for `like`, the parent of a branch in
/// another tree of the group at `group`.
/// `span_of` gives where a node starts and ends as far as the trees can agree.
fn counterpart<'t>(
    root: Node<'t>,
    like: Node<'_>,
    group: &Range<usize>,
    span_of: impl Fn(Node<'_>) -> (usize, usize),
) -> Option<Node<'t>> {
    let after = like.end_byte() > group.end;
    // A byte of the node outside the group, where the trees have the same text.
    // A node inside it is the same only in a tree that has the same branch.
    let before = like.start_byte() < group.start;
    let outside = if after && !before {
        group.end
    } else {
        like.start_byte()
    };
    let mut found = None;
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        if node.kind() == like.kind() {
            let (a, b) = (span_of(node), span_of(like));
            let (start, end) = (a.0 == b.0, a.1 == b.1);
            if end && (start || after && !before) {
                return Some(node);
            }
            // A node that the branch makes longer, such as a file-scoped
            // namespace before it.
            if !after && before && start && found.is_none() {
                found = Some(node);
            }
        }
        if cursor.goto_first_child_for_byte(outside).is_none() {
            return found;
        }
    }
}

/// Whether `node` is a pair of parentheses around no argument. A group without
/// code stood for an argument there.
fn is_empty_argument_list(node: Node<'_>) -> bool {
    let mut cursor = node.walk();
    let empty = matches!(node.kind(), "argument_list" | "attribute_argument_list")
        && node
            .children(&mut cursor)
            .all(|n| is_extra(n) || matches!(n.kind(), "(" | ")"));
    empty
}

/// Whether only attribute lists, and the opening of a list, stand before `group` in `parent`.
fn among_attributes(parent: Node<'_>, group: &Range<usize>) -> bool {
    let mut cursor = parent.walk();
    let before = parent
        .children(&mut cursor)
        .take_while(|n| n.start_byte() < group.start)
        .all(|n| is_extra(n) || matches!(n.kind(), "attribute_list" | "(" | "["));
    before
}

/// A group placed under its node in the joined tree.
struct Placed<'t> {
    range: Range<usize>,
    /// The parent of each branch's nodes, with the directive before it.
    branches: Vec<(Vec<Node<'t>>, Node<'t>, Range<usize>)>,
    endif: Vec<Node<'t>>,
}

/// The trees of [`Variants`] as one tree. See the module documentation.
pub(crate) struct Joined<'t> {
    root: Node<'t>,
    groups: Vec<Placed<'t>>,
    /// Groups by the node that holds them, in source order.
    held: HashMap<usize, Vec<usize>>,
    /// Source-ordered children shared by all branches with the same parent.
    branch_children: HashMap<usize, Vec<Node<'t>>>,
    starts: HashMap<usize, Point>,
    ends: HashMap<usize, Point>,
    /// Attribute lists inside a group.
    conditional: HashSet<usize>,
    clipped: Clipped,
    misplaced: Vec<Range<usize>>,
}

/// Bounds within which no other group can adjust a node's span.
/// Later trees can discover earlier groups. Compute their bounds in source
/// order, but always return them in discovery order for placement.
fn placement_gaps(groups: &[Group]) -> impl Iterator<Item = Option<Range<usize>>> + '_ {
    let closed = groups
        .iter()
        .all(|g| !g.branches.is_empty() && g.start() < g.endif.end);
    let ordered = closed
        && groups
            .windows(2)
            .all(|pair| pair[0].start() < pair[1].start());

    let mut left = 0;
    let mut gap = move |group: &Group, next: Option<&Group>| {
        let bounds = left..next.map_or(usize::MAX, Group::start);
        // A nested group's #endif can precede its enclosing #endif.
        left = left.max(group.endif.end);
        bounds
    };

    // Only allocate for out-of-order groups. Open groups or duplicate starts
    // leave the iterator empty so every placement uses the full scan.
    let mut mapped = Vec::new();
    if closed && !ordered {
        let mut order: Vec<_> = (0..groups.len()).collect();
        order.sort_unstable_by_key(|&i| groups[i].start());
        if order
            .windows(2)
            .all(|pair| groups[pair[0]].start() != groups[pair[1]].start())
        {
            mapped.resize(groups.len(), 0..0);
            for (pos, &i) in order.iter().enumerate() {
                let next = order.get(pos + 1).map(|&j| &groups[j]);
                mapped[i] = gap(&groups[i], next);
            }
        }
    }
    let mut mapped = mapped.into_iter();
    groups.iter().enumerate().map(move |(i, group)| {
        if ordered {
            Some(gap(group, groups.get(i + 1)))
        } else {
            mapped.next()
        }
    })
}

impl<'t> Joined<'t> {
    fn new(all: &'t Variants) -> Self {
        let mut joined = Self {
            root: all.root(),
            groups: Vec::new(),
            held: HashMap::new(),
            branch_children: HashMap::new(),
            starts: HashMap::new(),
            ends: HashMap::new(),
            conditional: HashSet::new(),
            clipped: HashMap::new(),
            misplaced: all.invalid.iter().map(|&at| at..at + 1).collect(),
        };
        if all.groups.is_empty() {
            return joined;
        }
        joined.clipped = clipped(all);
        let parts: Vec<HashMap<usize, Vec<Node<'t>>>> = all
            .trees
            .iter()
            .map(|tree| {
                directives(tree.root_node())
                    .into_iter()
                    .map(|d| (d.start, d.hash.into_iter().chain([d.node]).collect()))
                    .collect()
            })
            .collect();
        for (group, gap) in all.groups.iter().zip(placement_gaps(&all.groups)) {
            // Never closed, so already invalid.
            if group.branches.is_empty() {
                continue;
            }
            let range = group.start()..group.endif.end;
            if joined.place(all, &parts, group, gap).is_none() {
                joined.misplaced.push(range);
            }
        }
        for held in joined.held.values_mut() {
            held.sort_by_key(|&g| joined.groups[g].range.start);
        }
        let adjacent: Vec<Range<usize>> = joined
            .held
            .values()
            .flatten()
            .filter(|&&g| !joined.separated(g))
            .map(|&g| joined.groups[g].range.clone())
            .collect();
        joined.misplaced.extend(adjacent);
        joined
    }

    /// Put one group into the tree, or `None` when it is misplaced.
    fn place(
        &mut self,
        all: &'t Variants,
        parts: &[HashMap<usize, Vec<Node<'t>>>],
        group: &Group,
        gap: Option<Range<usize>>,
    ) -> Option<()> {
        let range = group.start()..group.endif.end;
        let runs: Vec<Run<'t>> = group
            .branches
            .iter()
            .map(|b| run(all.trees[b.tree].root_node(), &b.text, &self.clipped))
            .collect::<Option<_>>()?;
        let home = all.trees[group.branches[0].tree].root_node();
        // A node that starts in an earlier group or ends in a later one does so
        // elsewhere in every tree.
        let span_of = |n: Node<'_>| {
            let (mut start, mut end) = (n.start_byte(), n.end_byte());
            // Neither endpoint can move between the furthest prior #endif and
            // the next #if. The current group never adjusts its own span.
            if gap
                .as_ref()
                .is_some_and(|bounds| bounds.start <= start && end <= bounds.end)
            {
                return (start, end);
            }
            for g in all.groups.iter().filter(|g| !g.branches.is_empty()) {
                let (first, last) = (g.start(), g.endif.end);
                if last <= range.start && first <= start && start < last {
                    start = first;
                }
                if first >= range.end && first < end && end <= last {
                    end = last;
                }
            }
            (start, end)
        };
        let after = |n: Node<'_>| Some(span_of(n).1).filter(|&end| end > range.end);
        let parent = match runs.iter().position(|r| !r.solid.is_empty()) {
            None | Some(0) => runs[0].parent,
            Some(first) => {
                let found = counterpart(home, runs[first].parent, &range, span_of)?;
                if runs[0].directives && runs[0].parent.id() != found.id() {
                    return None;
                }
                found
            }
        };
        let mut solid = runs.iter().filter(|r| !r.solid.is_empty()).peekable();
        let field = solid.peek().map_or("", |r| r.field);
        if solid.peek().is_none()
            && !placement::allows(parent.kind(), "", &[])
            && !(placement::allows_attributes(parent.kind()) && among_attributes(parent, &range))
            && !is_empty_argument_list(parent)
        {
            return None;
        }
        // Attribute lists and enum members could not be in nested groups. One
        // inside a list or member, such as in an argument, is not nested.
        let flat = parent.kind() == "enum_member_declaration_list"
            || placement::allows_attributes(parent.kind()) && among_attributes(parent, &range);
        let nested = |g: &Group| {
            let (start, end) = (g.branches.first().map_or(0, |b| b.directive), g.endif.end);
            let within = |n: &Node<'_>| n.start_byte() <= start && end <= n.end_byte();
            start > range.start
                && start < range.end
                && !runs.iter().flat_map(|r| &r.solid).any(within)
                || start < range.start && end >= range.end && parent.end_byte() > end
        };
        if flat && all.groups.iter().any(nested) {
            return None;
        }
        for r in solid {
            let same = r.parent.kind() == parent.kind()
                && after(r.parent) == after(parent)
                && r.field == field;
            if !same
                || !placement::allows(parent.kind(), field, &r.solid)
                || r.solid.iter().any(|n| n.has_error())
            {
                return None;
            }
        }
        for node in runs.iter().flat_map(|r| &r.solid) {
            if node.kind() == "attribute_list" {
                self.conditional.insert(node.id());
            }
        }
        let first = &group.branches[0];
        let opening = parts[first.tree].get(&first.directive)?;
        let endif = parts[first.tree].get(&group.endif.start)?.clone();
        self.extend(parent, &range, opening[0], *endif.last()?);
        let branches = group
            .branches
            .iter()
            .zip(&runs)
            .map(|(b, r)| {
                let directive = parts[b.tree].get(&b.directive)?.clone();
                Some((directive, r.parent, b.text.clone()))
            })
            .collect::<Option<_>>()?;
        for run in &runs {
            self.branch_children
                .entry(run.parent.id())
                .or_insert_with(|| raw_children(run.parent, &self.clipped));
        }
        self.held
            .entry(parent.id())
            .or_default()
            .push(self.groups.len());
        self.groups.push(Placed {
            range,
            branches,
            endif,
        });
        Some(())
    }

    /// Make `parent`, and what it starts or ends, reach over a group that is
    /// its first or last part.
    fn extend(&mut self, parent: Node<'t>, range: &Range<usize>, hash: Node<'t>, endif: Node<'t>) {
        let mut cursor = parent.walk();
        let solid = |n: &Node<'_>| !is_extra(*n) && !n.byte_range().is_empty();
        let first = parent.children(&mut cursor).find(solid);
        if first.is_none_or(|n| n.start_byte() >= range.start) {
            let mut node = parent;
            loop {
                self.starts
                    .entry(node.id())
                    .or_insert_with(|| hash.start_position());
                match node.parent() {
                    Some(p) if p.start_byte() == node.start_byte() => node = p,
                    _ => break,
                }
            }
        }
        cursor.reset(parent);
        let mut more = cursor.goto_last_child();
        while more && !solid(&cursor.node()) {
            more = cursor.goto_previous_sibling();
        }
        if !more || cursor.node().end_byte() <= range.end {
            // The directive's node includes its line break, its name does not.
            let end = endif.child(0).unwrap_or(endif).end_position();
            let mut node = parent;
            loop {
                self.ends.insert(node.id(), end);
                match node.parent() {
                    Some(p) if p.end_byte() == node.end_byte() => node = p,
                    _ => break,
                }
            }
        }
    }

    /// Whether a group in an initializer is its last element: `{` or `,` before
    /// it and `}` after it, comments aside. Grammars up to 0.24 took no other.
    fn separated(&self, group: usize) -> bool {
        let placed = &self.groups[group];
        let parent = self.parent_of(group);
        if parent.kind() != "initializer_expression" {
            return true;
        }
        let nodes = self.children(parent);
        let comment = |n: &&Node<'_>| !n.kind().ends_with("comment");
        let before = nodes
            .iter()
            .rev()
            .filter(comment)
            .find(|n| n.start_byte() < placed.range.start);
        let after = nodes
            .iter()
            .filter(comment)
            .find(|n| n.start_byte() >= placed.range.end);
        before.is_some_and(|n| matches!(n.kind(), "{" | ","))
            && after.is_some_and(|n| n.kind() == "}")
    }

    /// The first branch's parent, whose kind every branch's parent has.
    fn parent_of(&self, group: usize) -> Node<'t> {
        let branches = &self.groups[group].branches;
        branches
            .iter()
            .find(|(_, parent, _)| {
                self.held
                    .get(&parent.id())
                    .is_some_and(|h| h.contains(&group))
            })
            .map_or(branches[0].1, |b| b.1)
    }

    /// The children of `node`, with each group it holds as its directives and
    /// the nodes of every branch.
    fn children(&self, node: Node<'t>) -> Vec<Node<'t>> {
        let mut out = Vec::new();
        let end = self.clipped.get(&node.id()).copied();
        self.gather(node, 0..end.unwrap_or(usize::MAX), &mut out);
        out
    }

    /// Append the children of `node` that start in `range`.
    fn gather(&self, node: Node<'t>, range: Range<usize>, out: &mut Vec<Node<'t>>) {
        let held = self.held.get(&node.id()).map_or(&[][..], Vec::as_slice);
        let first = held.partition_point(|&g| self.groups[g].range.start < range.start);
        let mut held = held[first..]
            .iter()
            .map(|&g| &self.groups[g])
            .take_while(|g| g.range.start < range.end)
            .peekable();
        let mut done = range.start;
        let local;
        let children = match self.branch_children.get(&node.id()) {
            Some(children) => children,
            None => {
                local = raw_children(node, &self.clipped);
                &local
            }
        };
        // Keep the next sibling visible even when it lies beyond the range:
        // a bare hash belongs to the conditional directive that follows it.
        let children = &children[children.partition_point(|n| n.start_byte() < range.start)..];
        for (i, &child) in children.iter().enumerate() {
            let start = child.start_byte();
            if start >= range.end {
                break;
            }
            while let Some(group) = held.next_if(|g| g.range.start <= start) {
                // Groups inside an emitted one come with its branches.
                if group.range.start >= done {
                    self.emit(group, out);
                    done = group.range.end;
                }
            }
            let skip = is_conditional(child)
                || child.kind() == "#" && children.get(i + 1).is_some_and(|n| is_conditional(*n));
            if start >= done && !skip {
                out.push(child);
            }
        }
        for group in held {
            if group.range.start >= done {
                self.emit(group, out);
                done = group.range.end;
            }
        }
    }

    fn emit(&self, group: &Placed<'t>, out: &mut Vec<Node<'t>>) {
        for (directive, parent, text) in &group.branches {
            out.extend(directive);
            self.gather(*parent, text.clone(), out);
        }
        out.extend(&group.endif);
    }

    /// Groups, and directives the compiler rejects, that keep the file from
    /// being scored as written.
    pub(crate) fn misplaced(&self) -> &[Range<usize>] {
        &self.misplaced
    }

    pub(crate) fn view(&'t self) -> View<'t> {
        View {
            root: self.root,
            joined: (!self.groups.is_empty()).then_some(self),
        }
    }
}

/// The tree that scoring walks: one tree, or several joined.
#[derive(Clone, Copy)]
pub(crate) struct View<'t> {
    root: Node<'t>,
    joined: Option<&'t Joined<'t>>,
}

impl<'t> From<Node<'t>> for View<'t> {
    fn from(root: Node<'t>) -> Self {
        Self { root, joined: None }
    }
}

impl<'t> View<'t> {
    pub(crate) fn root(self) -> Node<'t> {
        self.root
    }

    pub(crate) fn start(self, node: Node<'t>) -> Point {
        self.joined
            .and_then(|j| j.starts.get(&node.id()).copied())
            .unwrap_or_else(|| node.start_position())
    }

    pub(crate) fn end(self, node: Node<'t>) -> Point {
        self.joined
            .and_then(|j| j.ends.get(&node.id()).copied())
            .unwrap_or_else(|| node.end_position())
    }

    /// Whether `list` is an attribute list inside an `#if`.
    pub(crate) fn is_conditional(self, list: Node<'t>) -> bool {
        self.joined
            .is_some_and(|j| j.conditional.contains(&list.id()))
    }

    pub(crate) fn named_children(self, node: Node<'t>) -> Vec<Node<'t>> {
        match self.joined {
            Some(joined) => {
                let mut children = joined.children(node);
                children.retain(|n| n.is_named());
                children
            }
            None => {
                let mut cursor = node.walk();
                node.named_children(&mut cursor).collect()
            }
        }
    }

    /// A cursor at `node` that stays inside it.
    pub(crate) fn cursor(self, node: Node<'t>) -> Cursor<'t> {
        match self.joined {
            Some(joined) => Cursor::Joined(joined, vec![(vec![node], 0)]),
            None => Cursor::Plain(node.walk()),
        }
    }
}

/// [`TreeCursor`] over a [`View`].
pub(crate) enum Cursor<'t> {
    Plain(TreeCursor<'t>),
    /// The siblings at each level and the position among them.
    Joined(&'t Joined<'t>, Vec<(Vec<Node<'t>>, usize)>),
}

impl<'t> Cursor<'t> {
    pub(crate) fn node(&self) -> Node<'t> {
        match self {
            Self::Plain(cursor) => cursor.node(),
            Self::Joined(_, levels) => {
                let (nodes, at) = levels.last().expect("the root level stays");
                nodes[*at]
            }
        }
    }

    pub(crate) fn goto_first_child(&mut self) -> bool {
        let node = self.node();
        match self {
            Self::Plain(cursor) => cursor.goto_first_child(),
            Self::Joined(joined, levels) => {
                let children = joined.children(node);
                let any = !children.is_empty();
                if any {
                    levels.push((children, 0));
                }
                any
            }
        }
    }

    pub(crate) fn goto_next_sibling(&mut self) -> bool {
        match self {
            Self::Plain(cursor) => cursor.goto_next_sibling(),
            Self::Joined(_, levels) => {
                let (nodes, at) = levels.last_mut().expect("the root level stays");
                let more = *at + 1 < nodes.len();
                *at += usize::from(more);
                more
            }
        }
    }

    pub(crate) fn goto_parent(&mut self) -> bool {
        match self {
            Self::Plain(cursor) => cursor.goto_parent(),
            Self::Joined(_, levels) => {
                let below = levels.len() > 1;
                if below {
                    levels.pop();
                }
                below
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variants(source: &str) -> Variants {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_c_sharp::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(source, None).unwrap();
        Variants::read(source, tree, true, |text| parser.parse(text, None))
    }

    #[test]
    fn placement_resumes_after_the_outer_endif() {
        let source = "class A {
#if X
#if Y
void F() {}
#endif
#endif
}
class B {
#if Z
void G() {}
#endif
}
";
        let all = variants(source);
        let outer_end = source.find("\n}\n").unwrap();
        assert_eq!(
            placement_gaps(&all.groups).collect::<Vec<_>>(),
            [
                Some(0..source.find("#if Y").unwrap()),
                Some(outer_end..source.find("#if Z").unwrap()),
                Some(outer_end..usize::MAX),
            ]
        );
    }

    #[test]
    fn groups_discovered_out_of_order_map_bounds_back_to_discovery_order() {
        // The second tree discovers Y after the first has already seen Z.
        let source = "class C {
#if X
void F() {}
#else
#if Y
void G() {}
#endif
#endif
#if Z
void H() {}
#endif
}
";
        let all = variants(source);
        assert!(all.groups[1].start() > all.groups[2].start());
        let y_start = source.find("#if Y").unwrap();
        let z_start = source.find("#if Z").unwrap();
        let outer_end = source.find("#endif\n#if Z").unwrap() + "#endif".len();
        assert_eq!(
            placement_gaps(&all.groups).collect::<Vec<_>>(),
            [
                Some(0..y_start),
                Some(outer_end..usize::MAX),
                Some(outer_end..z_start),
            ]
        );
    }

    #[test]
    fn reversed_groups_keep_their_own_neighbors() {
        let mut all = variants("#if A\n#endif\n#if B\n#endif\n#if C\n#endif\n");
        let [a, b, c] = &all.groups[..] else {
            panic!("expected three groups")
        };
        let expected = [
            Some(b.endif.end..usize::MAX),
            Some(a.endif.end..c.start()),
            Some(0..b.start()),
        ];
        all.groups.reverse();
        assert_eq!(placement_gaps(&all.groups).collect::<Vec<_>>(), expected);
    }

    #[test]
    fn open_or_ambiguous_groups_use_the_full_scan() {
        let open = variants("class C {\n#if A\nvoid F() {}\n#endif\n#if B\n");
        assert!(open.groups.iter().any(|g| g.branches.is_empty()));
        assert_eq!(
            placement_gaps(&open.groups).collect::<Vec<_>>(),
            vec![None; open.groups.len()]
        );

        let group = |start: usize, end: usize| Group {
            branches: vec![Branch {
                tree: 0,
                directive: start,
                text: start..end,
            }],
            endif: end - 1..end,
            at_else: false,
        };
        let duplicate = [group(10, 20), group(10, 30)];
        assert!(placement_gaps(&duplicate).eq([None, None]));
        let unclosed = [group(20, 20)];
        assert!(placement_gaps(&unclosed).eq([None]));
    }
}
