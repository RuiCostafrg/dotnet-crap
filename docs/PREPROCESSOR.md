# Conditional compilation fallback

`dotnet-crap` reads C# as written, with the Tree-sitter C# grammar
(`tree-sitter-c-sharp` 0.24.0 plus unreleased upstream fixes; see
[Grammar pin](#grammar-pin)). The grammar accepts preprocessor directives
only around whole members or statements, so some valid C# fails to parse:

1. An `#if` that splits a declaration or statement, such as a method header
   followed by `#if X { ... } #else ; #endif`.
2. A directive on the last line with no trailing line break, such as a final
   `#pragma warning restore 618`.
3. File-based app directives: `#:sdk`, `#:package`, `#:property`.

Grammar 0.24 additionally *accepts* some of the placements in 1, but builds a
tree that is not what the compiler compiles: for the example above it produces
a method with no body, the `#if` block holding the body. The scanner does not
score that shape. A file counts as not parsing as written when its tree has
errors **or** holds a conditional directive (`#if` with its `#elif` and
`#else`) in a position the 0.23.5 grammar rejected; see
[Directive placement](#directive-placement).

## What the scanner does

Every file is parsed as written first. A file that parses, and whose `#if`
groups all sit in positions the 0.23.5 grammar accepted, is scored from its
own text exactly as before: `--define` has no effect on it, both branches of
its `#if` groups are scored, and its report, hash, scores and line numbers do
not depend on this fallback.

Only when that parse has errors, or its tree holds a conditional directive in a
position 0.23.5 rejected, the scanner resolves conditional compilation and
parses again. The rule is that the resolved text must be what the C#
compiler would compile; whenever the fallback cannot be sure of that, it
declines and the original error is reported.

- `#if`, `#elif`, `#else` and `#endif` are evaluated with the symbols from
  `--define` (none by default). `#define` and `#undef` in active text update
  the symbols in order. Expressions use identifiers, `true`, `false`, `!`,
  `==`, `!=`, `&&`, `||` and parentheses with C# precedence; a trailing `//`
  comment is allowed. `true` and `false` are literals in every letter case
  (`TRUE`, `True` and `tRuE` are true), as the compiler reads them with
  `bool.TryParse`; they are never symbols.
- Active text is lexed: `//` and `/* */` comments, character literals, regular,
  verbatim (`@"..."`) and raw (`"""..."""`) strings, and interpolated forms of
  each (`$"..."`, `$@"..."`, `@$"..."`, `$$"""..."""`), including the code in
  their holes. A line starting with `#` inside a multi-line comment or string
  is text, as the compiler reads it, and is kept. Inactive branches are skipped
  without lexing, as the compiler skips them.
- Directive lines and inactive branches are replaced by spaces. Other
  directives (`#region`, `#endregion`, `#pragma`, `#nullable`, `#line`,
  `#warning`, and `#error` in inactive text), `#:` lines and a first-line `#!`
  are blanked too.
- Every line break is kept and every other byte of a blanked line becomes one
  space, so byte offsets, line numbers and columns are unchanged. The source
  hash is still over the original bytes, and coverage lines bind to the
  original file.

Callables inside inactive branches are not reported. The scan reports the
original error, `invalid C# syntax in <path>`, as it would without the
fallback, when:

- the resolved text still has errors;
- a directive is one the compiler rejects: unbalanced or crossed `#if` and
  `#region` groups, an invalid `#if`/`#elif` expression or `#define`/`#undef`
  symbol (also in inactive text, where the compiler still checks them), an
  unknown directive (also in inactive text), an invalid `#nullable` setting
  or `#line` argument (checked only in active text, which is all the compiler
  reads), an active `#error`, or `#define`, `#undef` or `#:` after the first
  token of the file;
- a directive has a symbol the fallback does not follow: one with a non-ASCII
  character, or longer than 128 characters (also in inactive text), or a
  `#define` or `#undef` of `true` or `false` in any letter case;
- active text cannot be lexed with confidence (see Limits);
- no line would change.

A file that does not parse fails the whole scan, as before, unless
`--skip-unparsed` (or `--skip-unparsed` on `collect`, or the library's
`skip_unparsed` field) is set; then that file contributes no callables and is
listed as skipped, while every other error still fails the scan. A file that
parses only through the fallback is then analysed like any other file, so it
can report a resource-limit error instead of the syntax error.

## Directive conditions add no decision points

The compiler resolves `#if` and `#elif` conditions before the program runs, so
their `&&` and `||` never add a decision point on either path. Only code inside
the branches is scored, and the same method scores the same as written or
through the fallback.

## Symbols

```sh
dotnet-crap --root . --define NET8_0_OR_GREATER --define FEATURE_ASYNC
dotnet-crap --root . --define "DEBUG;TRACE"
dotnet-crap collect --root . --define NET8_0 --output coverage.json -- ...
```

`--define` is repeatable on `scan` and `collect`, and each value may be a
comma- or semicolon-separated list, as MSBuild `DefineConstants` are written.
A symbol is an ASCII letter or `_` followed by ASCII letters, digits or `_`,
at most 128 characters, and is not `true` or `false` in any letter case
(`[A-Za-z_][A-Za-z0-9_]*`); anything else, including an empty list entry, is
rejected with exit 2. The library takes the same list as `ScanOptions::defines` and
`CollectOptions::defines`.

Symbols are not read from project files. Choose the set that matches the build
you want to score; a file's `#if` groups that parse as written are not affected.

## Directive placement

The tree is walked once, and only when the source contains a `#` byte. Every
`#if` (and its `#elif`/`#else`) is checked against a table of the places
grammar 0.23.5 allowed it, so a file whose `#if` groups surround whole
members, statements or expressions is still scored as written, both branches
included. The table lives in `src/placement.rs`; it was derived mechanically
from 0.23.5's `node-types.json` (supertypes expanded) and checked against
0.24.0 and the pinned upstream commit, which derive identical tables. Their extra placements are the ones that trigger the fallback:

- `#if` directly inside a method, constructor, destructor, operator,
  conversion operator, accessor or local function (a header followed by a body
  that differs per branch), inside a collection expression, or as an `else`
  branch inside an `if` statement's conditional;
- a conditional block that directly holds a `,` or `;` (`{ 1, #if X 2, 3, #endif }`,
  `c ? a : #if X b; #else d; #endif`), or that sits between initializer
  elements without commas around it;
- `#region`, `#pragma`, `#nullable`, `#line`, `#define`, `#undef`, `#error`
  and `#warning` are accepted anywhere by both grammars and never trigger it.

A conditional nested in another conditional follows its enclosing one. The
check is deliberately conservative: an unrecognised placement costs a second
parse, never a differently shaped score. A tree of the resolved text needs no
such check, because the fallback blanks every directive line it reads as code.

## Limits

- Only `\n`, with an optional preceding `\r`, is a line break. A file with a
  lone `\r` or with U+0085, U+2028 or U+2029, which the compiler also treats as
  line breaks, declines the fallback.
- Expressions nest at most 256 levels of parentheses and `!`; a deeper
  expression declines.
- The lexer declines on forms it does not follow: an unterminated comment or
  string, a `#` line inside an interpolation hole, a hole that continues past
  the line of a regular or single-line raw string, a `//` comment or `::` in a
  hole, a format clause that is not plain text on its line, and malformed
  quote, brace or `$` runs.
- An active `#line` is accepted only as `default`, `hidden`, or a decimal
  number from 1 to 2147483647 optionally followed by whitespace and a
  double-quoted file name (no escapes), then an optional `//` comment. The C# 11
  span form (`#line (1, 1) - (2, 2) "f.cs"`) is valid but not followed, so it
  declines, as do hexadecimal numbers, digit separators, a missing or glued
  file name and trailing text. `#line` in inactive text, and `#pragma`
  arguments anywhere, are not checked, so a few invalid ones the compiler
  rejects (an integer literal over the `int` range, for instance) are
  accepted.
- `#define TRUE`, `#undef False` and other non-lowercase spellings of the two
  literals are valid C# (only lowercase `true` and `false` are rejected), but
  such a symbol can never take effect, because the compiler reads every
  casing in an expression as the literal. The fallback declines on them
  rather than track a symbol that cannot matter.
- Directive identifiers must be ASCII. The fallback has no Unicode table of the
  C# identifier categories, and Rust's `Alphabetic` property accepts some
  combining marks that C# rejects at the start of an identifier, so any
  directive whose symbol has a non-ASCII character declines instead of
  guessing, and `--define` rejects such a symbol. Unicode escapes (`\u0041`)
  in directive identifiers decline too. Symbols are compared as written.
- A symbol longer than 128 characters declines in a directive and is rejected by
  `--define`: the compiler truncates directive identifiers to 128 characters,
  so two different long names could name the same symbol.
- `#:` and `#!` lines are blanked anywhere before the first token, also in a
  program that is not a file-based app, where the compiler rejects them.
  A file that fails to parse for another reason can therefore be scored
  through the fallback although the compiler would not build it.
- Four grammar gaps that no directive causes are rewritten in place; see
  [Grammar gaps](#grammar-gaps). Other gaps, such as an assignment to a
  ref-returning call with no arguments (`R() = v;`), a call of something named
  `async` (`async(x)`) or an `allows ref struct` not written with single
  spaces, and non-UTF-8 sources are not addressed; those files still fail.
- While a file is resolved, its decoded and resolved texts are both held, so
  that file briefly uses twice its text.

## Grammar pin

The grammar is pinned to upstream commit
[`e3971fc`](https://github.com/tree-sitter/tree-sitter-c-sharp/commit/e3971fcb53bf5573a7e0d4ff6db46d2a77a4bf71),
12 commits after the 0.24.0 release, because no later version has been
published. Those commits let `with`, `partial` and `required` be identifiers
and fix some generic-name, conditional-access and `out` declaration parses.
On the five evaluated projects (GuardClauses, CsvHelper, eShopOnWeb,
CleanArchitecture and Dapper), scanned with and without `--define NET`, the
pin changed no existing complexity, callable location, SARIF fingerprint or
baseline (body) fingerprint.
CsvHelper's `RecordParser.cs` now parses. The pin moves to the next published
release that keeps these results.

## Grammar gaps

Four valid C# forms are syntax errors in the pinned grammar:

- an assignment to a ref-returning call, such as `Unsafe.Add(ref x, i) = v;`
  or `|=` (the grammar's assignment target has no invocation;
  [tree-sitter-c-sharp#484](https://github.com/tree-sitter/tree-sitter-c-sharp/issues/484));
- `and` as a pattern designation, such as `o is Foo and ? and.X : y`, which
  the grammar reads as the start of an `and` pattern;
- `async` as a name at the start of an expression, such as
  `await async.CountAsync()` or `return async;`, which the grammar reads as the
  modifier;
- the C# 13 `allows ref struct` anti-constraint, such as
  `where T : IFoo, allows ref struct`.

A file that does not parse is rewritten in place before it is reported: the
argument parentheses of a call directly followed by an assignment operator
become brackets, so the target is an element access, and an `and` directly
followed by a token that cannot start a pattern (`)`, `]`, `}`, `;`, `,`,
`&&`, `||`, `?`, `??`, `=>`, `:`, `==`, `!=`) becomes `an_`. An `async` that the
modifier cannot be, because an operator, a closing bracket, `.`, `,`, `;`, `:`,
`[`, `is`, `as`, `switch`, `in` or `with {` follows it, becomes `asyn_`. An
`allows ref struct` that ends the constraint list of a `where` clause becomes
the type name `allows_ref_struct`. String and character literals and comments
are not rewritten. The rewrite keeps every byte offset
and line, adds and removes no decision point, and is used only when the
rewritten text parses without errors.

The attempts run in this order, and the first error-free tree is scored:

1. the text as written, rewritten (and subject to the same
   [directive placement](#directive-placement) check as any text as written),
   so its `#if` branches are scored as written;
2. the text with conditional compilation resolved;
3. the resolved text, rewritten.

The rewritten tree is scored against the text before rewriting, so callable
names, signatures and baseline fingerprints read the tokens as written, as
they will once the grammar accepts these forms.

Three related forms are left alone, so a file that has one still fails:

- an assignment to a call with no arguments (`R() = v;`), which has no
  same-length element access;
- `async` followed by `(`, because `async(x)` starts like the lambda
  `async (x) => ...`;
- an `allows ref struct` with other spacing, a line break or a comment between
  its words. It is scored as one token, which has the fingerprint of the three
  words only when single spaces separate them.

On CsvHelper's `src` folder, the rewrite parses the last nine files the pinned
grammar rejected (219 more callables, 247 with `--define NET`). On the other
four evaluated projects, no callable, complexity or fingerprint changed. For
the 143 recovered callables that contain no conditional directive and that
upstream's development branch (`c2b15e9`, which accepts ref-return
assignment) can parse, both give the same complexity.

The `async` and `allows ref struct` rewrites parse CsvHelper's last two failing
files, `tests/CsvHelper.Linq.Tests/AsyncTests.cs` and
`bench/CsvHelper.Benchmarks/DataGenerator.cs` (79 more callables, with and
without `--define NET`). Nothing else changed in the five projects. The 79 have
the same lines and complexities when the two files are edited by hand to avoid
both forms and scanned without the rewrites.
