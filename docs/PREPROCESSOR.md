# Conditional compilation fallback

`dotnet-crap` reads C# as written, with the Tree-sitter C# grammar
(`tree-sitter-c-sharp` 0.25.1; see [Grammar pin](#grammar-pin)). Every branch of
an `#if` is scored, whatever symbols a build would define. That works when each
branch is made of whole members, statements or expressions, so some valid C#
cannot be scored as written:

1. An `#if` that splits a declaration or statement, such as a method header
   followed by `#if X { ... } #else ; #endif`.
2. A directive other than `#endif` on the last line with no trailing line
   break, such as a final `#pragma warning restore 618`.
3. File-based app directives: `#:sdk`, `#:package`, `#:property`.

The grammar accepts a directive anywhere, as it does a comment, so it reports no
error for the first two. The scanner checks them itself: a file counts as not
parsing as written when its tree has errors, when it has a directive the
compiler rejects, **or** when it holds a conditional directive (`#if` with its
`#elif` and `#else`) in a position grammar 0.23.5 rejected; see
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

## Every branch is scored

The grammar parses only the first branch of an `#if` as code and takes the rest,
up to the `#endif`, as one token. The scanner parses the text again for the other
branches: the branch just read is replaced by spaces and the next `#elif` or
`#else` takes the place of the `#if`, until every branch has been read. All of
these texts have the same length and lines, so positions are those of the file.
The trees are then scored as one, with the nodes of each branch in order.

- A file whose groups have at most one branch is parsed once. Otherwise there is
  one more parse for each further branch of the longest chain, and a branch
  without code can take one more. A file with an `#else` takes about twice the
  time of one without. The trees are held together while the file is scored, so
  such a file uses memory for each of them, up to 64 trees and 16 MiB of text
  (see [Limits](#limits)). That was about 1.5 GiB for one file of dense methods.
  `--jobs` limits how many files are read at once, not this memory.
- A file-scoped namespace inside an `#if` scopes the rest of its own branch, not
  the other branches and not what follows the `#endif`.
- `[ExcludeFromCodeCoverage]` inside an `#if` is ignored
  ([CONFIG.md](CONFIG.md#excluding-callables-by-attribute)).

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

The check runs only when the source contains a `#` byte. Every
`#if` (and its `#elif`/`#else`) is checked against a table of the places
grammar 0.23.5 allowed it, so a file whose `#if` groups surround whole
members, statements or expressions is still scored as written, both branches
included. The table lives in `src/placement.rs`; it was derived mechanically
from 0.23.5's `node-types.json` (supertypes expanded). Every branch must be made
of whole nodes at the same place in its tree. These placements trigger the fallback:

- `#if` directly inside a method, constructor, destructor, operator,
  conversion operator, accessor or local function (a header followed by a body
  that differs per branch), inside a collection expression, or as an `else`
  branch inside an `if` statement's conditional;
- a conditional block that directly holds a `,` or `;` (`{ 1, #if X 2, 3, #endif }`,
  `c ? a : #if X b; #else d; #endif`), or that is not the last element of an
  initializer;
- a branch that is not a whole operand, because an operator outside it binds
  tighter than one inside it: `a || #if X b && c #endif` is scored as written,
  `a || #if X b || c #endif` is not, as it means `(a || b) || c`;
- a group directly inside a branch that holds attribute lists or enum members.

`#region`, `#pragma`, `#nullable`, `#line`, `#define`, `#undef`, `#error` and
`#warning` are accepted anywhere and never trigger it.

A conditional nested in another conditional follows its enclosing one. The
check is deliberately conservative: an unrecognised placement costs a second
parse, never a differently shaped score. A tree of the resolved text needs no
such check, because the fallback blanks every directive line it reads as code.

## Limits

- A file is scored as written up to 64 texts, so up to 64 branches in one chain,
  and up to 128 nested `#if` groups. The texts may add up to 16 MiB, so a file
  over 256 KiB can have fewer branches: 16 at 1 MiB, 2 at 8 MiB. A file that
  needs only one text has no such limit. Beyond any of these it uses the
  fallback, which scores one branch of each group.
- Inside an `#if`, a block comment or a verbatim or raw string that contains an
  `#else`, `#elif` or `#endif` line of no group of its own is a syntax error:
  the line ends the branch when the compiler skips it and is text when it does
  not. The fallback then decides with `--define`.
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
- Three grammar gaps are rewritten in place; see [Grammar gaps](#grammar-gaps).
  Other gaps, such as a call of something named `async` (`async(x)`), and
  non-UTF-8 sources are not addressed; those files still fail.
- While a file is resolved, its decoded and resolved texts are both held, so
  that file briefly uses twice its text.

## Grammar pin

The grammar is the published `tree-sitter-c-sharp` 0.25.1. 2.6.0 to 2.9.0 used
0.25.0. (2.2.0 to 2.5.0 used the unreleased upstream commit `e3971fc`, 12 commits after 0.24.0.)
0.25 keeps only one branch of an `#if` in its tree, which is why the scanner
[reads the others itself](#every-branch-is-scored).

The move from 0.25.0 to 0.25.1 was compared with 2.9.0, scan-only, on
GuardClauses, CsvHelper, Dapper, Humanizer, Newtonsoft.Json, NLog, Polly and
Serilog. Every JSON report was byte-identical.

The upgrade to 0.25.0 was compared with 2.5.0, scan-only, with and without `--define NET`,
on the five evaluated projects (GuardClauses, CsvHelper, eShopOnWeb,
CleanArchitecture and Dapper) and on Humanizer, Newtonsoft.Json, Polly, Serilog
and LiteDB. No callable, location, complexity or baseline (body) fingerprint
changed. On the files with an `#if` of nine more projects (Avalonia,
BenchmarkDotNet, EF Core, MonoGame, NLog, NUnit, ServiceStack, SkiaSharp and
xUnit), these were the only changes:

- 262 callables in NLog and 18 in MonoGame have a lower complexity. 2.5.0 counted
  the `&&` and `||` of an `#if` around an attribute list, against the rule
  [above](#directive-conditions-add-no-decision-points). Their fingerprints did
  not change, so a baseline still matches them.
- One method in MonoGame has another fingerprint. In a raw string with several
  `$`, as in `$$"""{{{x}}}"""`, braces beyond the number of `$` are text before a
  hole. 2.5.0 read the hole as text too; its code is now scored.

One more difference did not occur in these projects. In
`#if X namespace A; ... #else namespace B; ... #endif`, 2.5.0 gave callables of
the second branch the scope `A.B`. It is now `B`, so a baseline that lists such
callables has to be written again.

## Grammar gaps

Three valid C# forms are syntax errors in grammar 0.25.1:

- `and` as a pattern designation, such as `o is Foo and ? and.X : y`, which
  the grammar reads as the start of an `and` pattern;
- `async` as a name in some places, such as `F(async => 1)`, `F(async: true)` or
  `async with { Y = 1 }`, which the grammar reads as the modifier (0.25.0 also
  rejected `await async.CountAsync()` and `return async;`);
- the string `"@"`, alone or after blanks, inside an `#if` when a directive comes
  before the next quote: the grammar reads its `@"` as the start of a verbatim
  string.

In the last one, the `@` is replaced by `_` before the file is parsed. For the
other two, a file that does not parse is rewritten in place before it is
reported. An `and` directly followed by a token that cannot start a pattern
(`)`, `]`, `}`, `;`, `,`, `&&`, `||`, `?`, `??`, `=>`, `:`, `==`, `!=`) becomes
`an_`. An `async` that the modifier cannot be, because an operator, a closing
bracket, `.`, `,`, `;`, `:`, `[`, `is`, `as`, `switch`, `in` or `with {` follows
it, becomes `asyn_`. String and character literals and comments are not rewritten.
The rewrite keeps every byte offset and line, adds and removes no decision point,
and is used only when the rewritten text parses without errors.

The attempts run in this order, and the first error-free tree is scored:

1. the text as written, rewritten (and subject to the same
   [directive placement](#directive-placement) check as any text as written),
   so its `#if` branches are scored as written;
2. the text with conditional compilation resolved;
3. the resolved text, rewritten.

Callable names, signatures and baseline fingerprints are read from the text
before rewriting, so they have the tokens as written.

`async` followed by `(` is left alone, because `async(x)` starts like the lambda
`async (x) => ...`, so a file that has it still fails.

2.3.0 to 2.5.0 also rewrote an assignment to a ref-returning call
(`Unsafe.Add(ref x, i) = v;`) and the C# 13 `allows ref struct` anti-constraint.
The grammar now parses both, including two forms the rewrites left alone: a call
with no arguments (`R() = v;`) and `allows ref struct` with other spacing.
