# Changelog

## [2.9.0](https://github.com/RuiCostafrg/dotnet-crap/releases/tag/v2.9.0)

### Behavior changes to check before you upgrade

- **Some files can now show lower coverage, and a gate that wrongly passed before
  can fail.** This affects files where a line inside a block comment or multi-line
  string starts with text such as `#line 100` or `#if FOO`. That text was read as a
  real directive, which hid lines without coverage: a method could show 100%
  instead of 50% and pass `--require-coverage`. It is now ignored, so these files
  can list more `unevidenced_lines`, get a higher CRAP score, and fail
  `--require-coverage` or `--fail-on-score`. Files with only real directives score
  as before.

### Fixes

- Action, with `sarif: true`: a path after `--` that looks like an option, such as
  `--output` or `--root=x`, is now treated as a path. Before, the scan was rejected
  or the paths in the report got the wrong prefix.
- Action, with `sarif: true`: when the scan root is a subdirectory, warnings about
  skipped or partly scored files now point at the right file, as findings already
  did.
- The baseline schema no longer requires `coverage` in each entry. The reader
  already accepted entries without it.

### Performance

Reports and scores are the same as before. The gains show on large or unusual
inputs, so ordinary projects gain less.

- Naming many sibling folders on the command line is faster, also when an ignore
  file excludes the folder above them.
- A scan against a baseline with thousands of file moves is faster.
- Coverage for a callable with thousands of local functions or lambdas is computed
  faster.
- A file with thousands of separate `#if` groups is scanned faster when none of
  them is nested.
- Large files that use `and` or `async` as ordinary names need less memory.

### Tests and release checks

- Tests that could not fail were repaired, and unused code was removed.
- The check of the published NuGet package now retries a failed install, as
  intended.

## [2.8.0](https://github.com/RuiCostafrg/dotnet-crap/releases/tag/v2.8.0)

### Behavior changes to check before you upgrade

- **A large file with many `#if` branches now uses less memory and can be scored
  differently.** When its size times the number of branches in its longest chain
  is over 16 MiB, it is scored through the `--define` fallback, which reads one
  branch of each group, as a file with over 64 branches already was. A dense
  1 MB file with 16 branches took 1.3 GiB, and each further branch added more.
  Files up to 256 KiB are not affected. See
  [limits](docs/PREPROCESSOR.md#limits).

### Fixes

- A baseline entry for a callable in an `#if` branch that the scan did not score
  no longer counts as `resolved`, nor appears as `absent` in SARIF. This happened
  in a file that parses only with its `#if` groups resolved, when the baseline was
  written with other `--define` symbols. Exit codes do not change. See
  [baselines](docs/BASELINES.md).

### Performance

Reports and scores are the same as before. The figures are from generated inputs
built to show each case, so ordinary projects gain less.

- A file with many `#if` groups side by side is scanned faster: 1.6 s became 0.1 s
  with 1,000 groups.
- A SARIF report with 20,000 findings needs about 90% less memory.
- JSON reports limited to failing callables are rendered about 6 to 10 times faster
  for 20,000 callables. Scanning still takes most of the total time.
- A scan of part of a tree against a large baseline checks each file outside the
  scan once, not once per baseline entry.
- A Cobertura report that repeats the same source folders thousands of times is
  read faster, and one refused for having too many XML nodes needs less memory.

## [2.7.0](https://github.com/RuiCostafrg/dotnet-crap/releases/tag/v2.7.0)

### Behavior changes to check before you upgrade

- **An ignored folder named on the command line is now scanned**, even when an
  ignore file excludes it or a folder above it, as a named file already was. It
  selected nothing before, so such commands now score **more files** and can
  report new violations. A rule that excludes the folder or one above it is
  lifted there, even where it also matches files inside. Other rules still apply,
  and a note on standard error says when they leave a named folder empty. To keep
  leaving the folder out, do not name it, or use `--exclude`. See
  [ignore files](docs/CONFIG.md#ignore-files).
- **Output names that differ only in letter case are now refused**, such as
  `crap.json` and `CRAP.json` in one folder. The scan exits with code 2. On macOS
  and Windows one report replaced the other. The check is the same on every
  system, so a command that wrote both files on Linux needs two distinct names.

### Fixes

- A callable written on one line with a lambda or local function, such as
  `int F(string k) => Score(k, s => s.Length > 3);`, now gets coverage from that
  line. It had none, so `--require-coverage` failed although every line was hit.
  Only callables without coverage can change, and only to an equal or **lower**
  score. See [ownership](docs/CSHARP_CALLABLES.md#ownership-and-nested-callables).
- An output can no longer replace the config file. This covers the file given
  with `--config` and the `dotnet-crap.json` in the root, even when `--no-config`
  or `--config` leaves it unread. `--output dotnet-crap.json` used to overwrite it.
- A `dotnet-crap.json` in the root that cannot be read, such as a link to a
  missing file, exits with code 2 instead of being ignored.
- `defines` in the config accepts comma- and semicolon-separated lists, as
  `--define` does.
- An output that would replace a coverage file, the baseline or a C# source,
  or that is not a regular file, is refused before the scan. A bad `--report`
  used to fail after `--output` was written.
- `--coverage` can be a named pipe when the output file already exists. The
  check for overwritten inputs used to block on it.
- `collect` refuses a `..` after `{results}`, which let the test command
  write outside the private results folder.
- Naming a FIFO or socket called `x.cs` no longer hangs the scan. It is
  skipped, like other paths that are not regular files.
- With `--write-baseline`, the GitHub Action sets `violations` to 0 and no
  longer warns, since that scan accepts every score.

## [2.6.1](https://github.com/RuiCostafrg/dotnet-crap/releases/tag/v2.6.1)

- Cobertura reports are read with the rules of roxmltree 0.21.3. Reports it
  rejects are now rejected too: a processing instruction named `xml` in any
  case (such as `<?XML ...?>`), a character reference to a number that is not a
  character, two `xmlns` attributes on one element, and more than 65,535
  attributes on one element.
- `--no-ignore`, `collect` and `--output` list files with walkdir 3. They keep at
  most ten folders open at once, as before, so deep trees still work under a
  low open-file limit. CI benchmarks measured scans up to 3% slower on small
  synthetic inputs and within 1% on real repositories.
- CI now proves the CRAP formula and the threshold gate in Lean and Verus and
  replays them against the binary (`verification/`). Scores do not change.

## [2.6.0](https://github.com/RuiCostafrg/dotnet-crap/releases/tag/v2.6.0)

- Move the Tree-sitter C# grammar from a pinned commit to the published 0.25.0.
  It keeps only one branch of an `#if`, so the scanner now reads the others
  itself: every branch is still scored, with the same locations, complexities and
  baseline fingerprints. Nothing changed in the five evaluated projects and five
  more. See [Grammar pin](docs/PREPROCESSOR.md#grammar-pin).
- Parse assignments to a ref-returning call without arguments (`R() = v;`) and
  `allows ref struct` with any spacing. Files with them failed before.
- Fix: `&&` and `||` in an `#if` condition around attribute lists no longer count
  as decisions, as documented. Such callables get a **lower** complexity, and
  baselines still match them.
- Fix: when an `#else` branch has its own file-scoped namespace, its callables no
  longer get the namespace of the `#if` branch in their scope (`A.B` is now `B`).
  **Baselines** that list such callables have to be written again.
- Fix: the code in the hole of a raw string such as `$$"""{{{x}}}"""` is scored.
  The **baseline fingerprint** of a method with such a string changes.
- A file with an `#else` or `#elif` takes about twice as long to scan, since it
  is parsed once for each branch. Other files take the same time or less.

## [2.5.0](https://github.com/RuiCostafrg/dotnet-crap/releases/tag/v2.5.0)

- Add `--skip-coverage-excluded` and the config key `skip_coverage_excluded`,
  off by default, to leave out callables marked `[ExcludeFromCodeCoverage]` or
  declared inside a marked member or type. They no longer count against the
  threshold or `--require-coverage`, and reports give the number left out.
  Other callables keep their scores and baseline identities. See
  [excluding callables by attribute](docs/CONFIG.md#excluding-callables-by-attribute).
- Accept `$schema` in `dotnet-crap.json`, so editors can complete and check the
  file. It is never read or fetched. Older versions reject it.

## [2.4.0](https://github.com/RuiCostafrg/dotnet-crap/releases/tag/v2.4.0)

- Score files that use two more valid C# forms the grammar rejects: `async` as
  a name (`await async.CountAsync()`) and the C# 13 `allows ref struct`
  anti-constraint. As in 2.3.0, they are rewritten in place only in a file that
  does not parse, and names, signatures and baseline fingerprints read the text
  as written. All of CsvHelper, tests and benchmarks included, now parses;
  nothing else changed in the evaluated projects. A call of something named
  `async` (`async(x)`) and an `allows ref struct` not written with single
  spaces still fail. See [Grammar gaps](docs/PREPROCESSOR.md#grammar-gaps).

## [2.3.0](https://github.com/RuiCostafrg/dotnet-crap/releases/tag/v2.3.0)

- Score files that use two valid C# forms the grammar rejects: an assignment
  to a ref-returning call (`Unsafe.Add(ref x, i) = v;`) and `and` used as a
  pattern designation (`o is Foo and ? and.X : y`). A file that does not parse
  is rewritten in place for them, keeping every line, column and decision
  point, and scored when the rewrite parses. Names, signatures and baseline
  fingerprints read the text as written. All of CsvHelper's `src` files now
  parse; nothing changed in the other evaluated projects. See
  [Grammar gaps](docs/PREPROCESSOR.md#grammar-gaps).

## [2.2.0](https://github.com/RuiCostafrg/dotnet-crap/releases/tag/v2.2.0)

- Pin the Tree-sitter C# grammar to upstream commit `e3971fc`, 12 commits
  after the 0.24.0 release, because no newer version is published. `with`,
  `partial` and `required` now parse as identifiers, for example
  `var partial = ...;`, so they no longer make a file fail to parse.
  On the evaluated projects no existing complexity, callable location or SARIF
  fingerprint changed. CsvHelper's `RecordParser.cs` now parses; its other
  unparsed files hit remaining grammar gaps, so a full CsvHelper scan still
  needs `--skip-unparsed` or `--partial-unparsed`. See
  [Grammar pin](docs/PREPROCESSOR.md#grammar-pin).

## [2.1.0](https://github.com/RuiCostafrg/dotnet-crap/releases/tag/v2.1.0)

- Add `collect --reports-dir DIR` to keep the validated Cobertura reports for
  other pipeline steps, such as coverage uploads, without running tests twice.
- Add `--report FORMAT=PATH`, repeatable, to write further report formats from
  the same scan, for example SARIF for code scanning plus HTML and JSON
  artifacts.
- The GitHub Action writes a Markdown job summary with counts, baseline results
  and the highest scores above the threshold. It adds a `violations` output and
  warns when callables exceed the threshold but the scan ran without
  `--fail-on-score`. Set the `summary` input to `false` to turn off the summary.
  These need dotnet-crap 2.1.0 or later. Earlier releases run unchanged.

## [2.0.0](https://github.com/RuiCostafrg/dotnet-crap/releases/tag/v2.0.0)

- Add XML and standalone HTML reports. `--failing-only` now applies across
  report formats and lists callables strictly above the score threshold.
- **Breaking CLI change:** score violations require `--fail-on-score` to exit
  1. Scripts and Actions that use the CLI as a score gate must add that flag
  when upgrading. Required coverage, empty scans when disallowed, and input
  errors keep their existing exit codes.
- Includes the path and publication fixes listed under 1.0.1.

## 1.0.1

Not published separately; these fixes shipped in 2.0.0.

- Keep report and baseline publication tied to the coverage and baseline paths
  used by the scan, even if a Rust library caller changes its working directory.
- Resolve baseline findings for the correct Unix source file when a filename
  contains a literal backslash.
- Prevent Cobertura from crediting coverage to a different source file when a
  symlink points to a Unix filename containing a literal backslash.

## [1.0.0](https://github.com/RuiCostafrg/dotnet-crap/releases/tag/v1.0.0)

- Declares the [1.x compatibility policy](docs/COMPATIBILITY.md) for the CLI,
  exit codes, scoring, SARIF identities, and versioned inputs and reports.
  Upgrading from 0.4.0 requires no changes.

## [0.4.0](https://github.com/RuiCostafrg/dotnet-crap/releases/tag/v0.4.0)

- Derived executable lines missing from a coverage report count as uncovered
  and appear as `unevidenced_lines`. Producers should include zero-hit points.
  See the [native coverage contract](examples/COVERAGE.md) for exceptions.
- Partial scans resolve unmatched baseline entries only for files that were
  scanned or no longer exist. [Baseline matching](docs/BASELINES.md).
- Added `--changed-since`, `--partial-unparsed`, and text report views
  `--sort`, `--top`, and `--failing-only`. Partially scored files are
  reported in text, JSON, and SARIF.

## [0.3.0](https://github.com/RuiCostafrg/dotnet-crap/releases/tag/v0.3.0)

- Scans and collection honor `.gitignore` and `.ignore`. Use `--no-ignore`
  for the old selection behavior. Added [configuration and globs](docs/CONFIG.md).
- Added [regression baselines](docs/BASELINES.md) with conservative move matching
  and a way to declare moves explicitly.
- Added live Cobertura collection for [Microsoft Testing Platform and Microsoft
  coverage tools](docs/COVERLET.md#microsoft-testing-platform).
- Published [JSON Schemas](schemas/) for reports and inputs. JSON gained
  `version`, `scope`, and `signature`. Baseline runs include state information
  in JSON and SARIF.

## [0.2.2](https://github.com/RuiCostafrg/dotnet-crap/releases/tag/v0.2.2)

- Updated the Tree-sitter C# grammar to 0.24 so C# 14 extension blocks parse.
  The placement check preserves the [conditional compilation fallback](docs/PREPROCESSOR.md)
  even when the new grammar accepts split declarations.
- Declared the MIT license in the NuGet package. Supported runtimes are
  .NET 10 and .NET 11. npm distribution was retired.

## [0.2.1](https://github.com/RuiCostafrg/dotnet-crap/releases/tag/v0.2.1)

- Cobertura import ignores existing files outside the scan root. Missing files
  and ambiguous in-root mappings still fail.
- Decode UTF-8 source in place to avoid an extra copy.
- Stage NuGet releases for owner promotion and verify the install from
  NuGet.org against the authenticated release package.

## [0.2.0](https://github.com/RuiCostafrg/dotnet-crap/releases/tag/v0.2.0)

- Added fresh Cobertura collection and expanded C# callable and logical-pattern
  scoring. New pattern decisions can change scores from 0.1.0.
- The Rust option structs gained fields for parallelism, symbols, and skipping
  unparseable files. See the [Rust API guide](docs/RUST_API.md) for current usage.
- Added conditional compilation fallback, opt-in skipping of unparseable files,
  and parallel file scanning. Improved traversal and Cobertura import.
- First release on NuGet.org.

## [0.1.0](https://github.com/RuiCostafrg/dotnet-crap/releases/tag/v0.1.0)

- First release of the C# scanner.
