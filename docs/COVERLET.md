# Fresh Coverlet/Cobertura collection

`dotnet-crap collect` runs an explicitly supplied trusted test command, imports
fresh Cobertura line evidence, and creates native coverage v1. Scanning and
scoring never start a process. It imports Cobertura from Coverlet under VSTest,
from Microsoft Testing Platform runs and from Microsoft's coverage tools (see
[Microsoft Testing Platform](#microsoft-testing-platform) and
[Microsoft coverage tools](#microsoft-coverage-tools)). The importer expects
Cobertura XML during collection. Pass the resulting JSON to the scan
with `--coverage`.

## Invocation and trust boundary

Pin `coverlet.collector` in the test project when using VSTest. See the
[live fixtures](../tests/fixtures/coverlet/README.md) for test frameworks, runner
versions, and coverage signatures.

```sh
dotnet-crap collect --root /absolute/path/to/repo \
  --path src --output /absolute/path/to/new-coverage.json --expected-reports 1 \
  -- dotnet test tests/Tests.csproj --collect 'XPlat Code Coverage' \
     --results-directory '{results}' -- \
     DataCollectionRunSettings.DataCollectors.DataCollector.Configuration.Format=cobertura

dotnet-crap --root /absolute/path/to/repo --coverage /absolute/path/to/new-coverage.json \
  --require-coverage src
```

`--path` is repeatable and uses the same selection rules as scanning. The output
path resolves against the invoking process's working directory; the child runs
in the canonical source root. Exactly one command argument may contain
`{results}`, and it must either equal `{results}` or start with `{results}/`
(`{results}/coverage.cobertura.xml`); that prefix is replaced with a new private
temporary directory. `--x={results}`, `a{results}`, a second `{results}` in the
same argument, a second argument containing it and a `..` path component after
it are rejected. Arguments
are passed directly; there is no shell splitting or expansion. Supply the exact
expected report count (projects times target frameworks) to detect missing/extra
report files. Cobertura does not identify test projects
or frameworks: matching counts cannot prove that every intended project ran,
especially when several projects cover the same library. The trusted command
must execute the intended project/target set; duplicate reports are not project
identity attestations. An existing destination, including a symlink or
hardlink, is an error. Its parent directory must exist; `.cs` destinations fail.
`collect` is reserved as the first CLI argument; use `./collect` to scan a
directory with that name. `--jobs <N>` sets the worker threads used to snapshot
and verify sources, as for scanning; evidence bytes do not depend on it.
`--define <SYMBOL>` resolves `#if` groups in sources that do not parse as
written, as for scanning ([conditional compilation](PREPROCESSOR.md)); the
evidence keeps hashes of the original bytes. `--skip-unparsed` skips such
sources instead of failing the snapshot, as for scanning; their Cobertura
entries are imported like those of a selected file with no callables, and the
command still runs.

The child deadline defaults to 900 seconds (`--timeout-seconds`); a timeout
kills and reaps the immediate process and publishes nothing. Statuses first
observed at or after the deadline are rejected even if the child has exited;
this deliberately fails closed when observation is delayed. Descendant processes
remain the trusted command's responsibility; this is not a process-tree sandbox.
Collection success exits 0; collection errors exit 2. Scan policy exits stay 0/1/2.

The entire child command, its dependencies, and test code are trusted executable
code. The caller must pin the collector, choose the runner and format explicitly,
and ensure the command actually runs the intended tests without reusing old build
or coverage artifacts. The adapter cannot authenticate arbitrary command output
or sandbox trusted code. It discovers only Cobertura report files within its
invocation-private directory (see [report discovery](#report-discovery)), rejects
symbolic links in that directory, and requires the exact expected report count. Old files in the project tree are never
searched or imported. A command that ignores `{results}` fails with missing reports.

### Report discovery

Reports are the regular files, at any depth under the results directory, whose
name ends with `.xml` and contains `.cobertura.`. That covers
`coverage.cobertura.xml` (Coverlet under VSTest, `dotnet-coverage -o`),
`<guid>.cobertura.xml` (Microsoft.Testing.Extensions.CodeCoverage) and
`coverage.cobertura.<timestamp>.xml` (`coverlet.MTP`). `coverage.xml` and
`x.cobertura.xml.bak` are not reports. The count must equal `--expected-reports`
(`expected N fresh *.cobertura.xml reports, found M`).

### Reuse the reports

Add `--reports-dir DIR` to also keep the validated Cobertura reports after a
successful collection. Other pipeline steps, such as a coverage service upload
or ReportGenerator, can then read the same files without running the tests
again. `DIR` must not exist and its parent must be an existing directory; both
are checked before the command runs. Each report keeps its path relative to the
results directory, for example `DIR/<guid>/coverage.cobertura.xml`. Only the
counted reports are copied; other files the command wrote are not. Native
evidence is parsed from these copies, so the kept files are exactly the
imported bytes. The copies are staged beside `DIR`, then `DIR` is created
(failing if anything exists there) and filled just before the native coverage
is published. A failed collection removes `DIR` and leaves neither artifact,
unless removing `DIR` itself fails; the error then says the directory was kept.
`DIR` is created with the process's default permissions (umask) so later
pipeline steps can read it, and the copies keep the reports' permissions.

```sh
dotnet-crap collect --root . --path src --output coverage.json \
  --reports-dir coverage-reports --expected-reports 1 \
  -- dotnet test tests/Tests.csproj --collect 'XPlat Code Coverage' \
     --results-directory '{results}' -- \
     DataCollectionRunSettings.DataCollectors.DataCollector.Configuration.Format=cobertura
```

### Microsoft Testing Platform

`dotnet test` launches MTP test applications only when the repository opts in. On
the .NET 10 SDK that is a `global.json` found from the command's working
directory (the source root):

```json
{ "test": { "runner": "Microsoft.Testing.Platform" } }
```

Microsoft.Testing.Extensions.CodeCoverage (MSTest on MTP):

```sh
dotnet-crap collect --root /absolute/path/to/repo --path src \
  --output /absolute/path/to/new-coverage.json --expected-reports 1 \
  -- dotnet test --project tests/Tests.csproj \
     --coverage --coverage-output-format cobertura --results-directory '{results}'
```

`coverlet.MTP` (xUnit v3):

```sh
dotnet-crap collect --root /absolute/path/to/repo --path src \
  --output /absolute/path/to/new-coverage.json --expected-reports 1 \
  -- dotnet test --project tests/Tests.csproj \
     --coverlet --coverlet-output-format cobertura --results-directory '{results}'
```

The Microsoft extension writes absolute `filename`s and no `<sources>`; those
resolve under the same rules as any absolute path (inside the root, exactly).
Its reports also repeat each line under `<methods>`, which stays ignored.
`coverlet.MTP` writes the VSTest collector's dialect. Both are exercised live by
the `Mtp.CodeCoverage.Tests` and `Mtp.Coverlet.Tests` fixtures, and the importer
is tested against sanitized copies of their real reports.

### Microsoft coverage tools

The `dotnet-coverage` global or local tool can wrap any test command, including
a VSTest run. Pin it in a tool manifest and give it a fixed output name inside
the results directory with the `{results}/` prefix form:

```sh
dotnet tool restore   # .config/dotnet-tools.json pins dotnet-coverage
dotnet-crap collect --root /absolute/path/to/repo --path src \
  --output /absolute/path/to/new-coverage.json --expected-reports 1 \
  -- dotnet tool run dotnet-coverage collect -f cobertura \
     -o '{results}/coverage.cobertura.xml' dotnet test tests/Tests.csproj
```

`dotnet-coverage` instruments through a native profiler that Microsoft ships for
Windows and for x64 Linux and macOS only; on other hosts (for example Linux
arm64 or macOS arm64) it writes an empty report and `collect` fails with no
class records. A report with no packages is never accepted as evidence.

## Snapshot and publication

Source paths containing a colon or a literal backslash on Unix cannot be
represented by native coverage and are rejected before the command runs. Windows
path separators are normalized to `/`.

Before executing the command, the adapter scans selected sources once, retains
their SHA-256 byte hashes and line counts in memory, and verifies those hashes.
After the command succeeds it re-verifies original source bytes, parses all fresh
reports, and stages native evidence beside the destination. It then checks the
staged file with the native scanner's reader, validator and source binding (hash
and line bounds) against the snapshot, and verifies original hashes again
immediately before atomic publication without replacing an existing file.

The staged evidence is not checked by a second full scan. The snapshot's hashes
and line counts come from the same bytes that were parsed, and the final hash
verification proves those bytes are unchanged, so a second parse could only
repeat the first. As a consequence, a source edited after the post-command
verification, while still readable, is reported as a changed source
(`SourceChanged`) rather than a syntax or stale-coverage error. Deleted or
unreadable sources retain their I/O errors. Temporary evidence and the private
results directory are removed on success or error; only an explicit
`--reports-dir` keeps copies of the reports. Failed tests, missing reports,
invalid XML, invalid paths, changed or deleted sources, and publication errors
leave no new native artifact from the adapter.

This is byte verification at explicit boundaries, not a filesystem lock. It does
not detect a transient edit restored before verification, inspect unselected
source changes, or freeze files added after selection. Those limits match the
existing scanner snapshot model. Reports and sources are never overwritten by
the adapter. Trusted commands retain their normal filesystem authority.

## Mapping contract

Cobertura class-level `<lines>` supplies one evidence point per file and line.
Method-level copies and summary percentages are not alternative scoring inputs.
Zero-hit executable lines count in the denominator; missing lines are absent,
not invented zeros. Duplicate lines across classes, partial classes, projects or
assemblies merge by maximum hit count. This is union-of-runs line coverage:
a hit in any report marks the line covered. It does not prove coverage separately
for every target framework or assembly. Select a single target/run if that is the
policy you need. Counts are not summed, so duplicate instrumentation cannot change
scores or overflow during merging.

Collection options select sources only (`root`, `paths`); scoring gates belong
to a subsequent `scan`, not evidence production. Native evidence is staged with
owner-only permissions on Unix (normally 0600); callers can explicitly grant
read access after successful collection if needed.

Existing syntax ownership is retained: nested callables own their line ranges,
and outer callables exclude nested ranges, unless that leaves them without any
point ([details](CSHARP_CALLABLES.md#ownership-and-nested-callables)). Same-line
nested callables remain ambiguous because Cobertura has no usable column ownership. This adapter does
not infer sequence points, branches, statement completeness, signatures, or
compiler-generated callable identities. `--require-coverage` still means some
supplied evidence for every callable. A callable without any supplied points
retains absent coverage; a callable with only zero-hit points has coverage 0.
Coverlet supplies no points for code marked `[ExcludeFromCodeCoverage]`, so
`--require-coverage` fails on it unless
[`--skip-coverage-excluded`](CONFIG.md#excluding-callables-by-attribute) is set.
Partial class files are distinct source identities and follow the same rules.

Paths must resolve exactly within the scan root. A path that resolves, directly
or through a `<source>` prefix, only to an existing file outside the root is
ignored, like any unselected file: it can never be a selected source. Real
reports contain such entries, for example the program file that
Microsoft.NET.Test.Sdk compiles from the NuGet package cache, which Coverlet
names through a `<source>` prefix in that cache (found evaluating eShopOnWeb).
A resolution inside the root takes precedence. Directories and missing files
outside the root still fail. Source-prefix text is literal,
including edge whitespace; XML comments do not truncate it. No basename or suffix guessing,
network lookup, or implicit checkout mapping is allowed. UNC roots (including host-native Windows UNC paths) are unsupported in this
first adapter. Windows drive-absolute paths are accepted on Windows; foreign
Windows roots,
SourceLink URLs and deterministic `/_/` paths without a resolvable exact local
identity fail. Native evidence retains slash-separated root-relative identities.
Tests cover host-native absolute paths and foreign Windows roots separately;
rejecting a foreign drive on Unix is not evidence of a live Windows collector run.

XML parsing rejects malformed XML, DTD/entity declarations, external references,
invalid/zero/out-of-range line numbers and invalid hit counts. Reports are
limited to 16 MiB and 500,000 XML nodes before further
processing. Empty class line lists leave evidence absent. The parser does
not retrieve network or filesystem entities.

The importer reads a report in two streaming passes and builds no document tree,
so memory stays near the report's own size. The first pass accepts exactly the
XML that roxmltree 0.21 accepts with DTD processing disabled. That covers the node
count, namespace rules, references and character classes. The first pass also
records how many `<sources>`, `<packages>`, `<classes>` and `<lines>` children each
relevant element has, so structural errors come out in the same order a tree walk
would give them. The second pass streams class and line records. When the first
pass rejects a report, roxmltree parses it once more only to render its
diagnostic, so malformed-XML messages keep their wording and positions. Element
and attribute names match by local name, as before. `filename`, `number` and
`hits` are the first attribute with that local name, whatever its namespace.
Differential tests in `src/cobertura/differential_tests.rs` compare the
streaming reader with the previous DOM importer on generated, mutated and
hostile reports. Source hashes are generated from the
pre-command snapshot, never from bytes first observed after tests.

## Runner evidence and limits

The executable fixtures and independent score derivations are in
[tests/fixtures/coverlet](../tests/fixtures/coverlet/README.md). Live collection is
explicitly enabled with `DOTNET_CRAP_COVERLET_E2E=1`. Set
`DOTNET_CRAP_TEST_TFM=net10.0` or `net11.0` to select the runtime target (default:
`net10.0`); every test project asserts its actual runtime major against this
variable. CI installs one SDK/runtime major per leg and runs the live fixtures.

Coverlet's official documentation distinguishes `coverlet.collector` (VSTest)
from `coverlet.MTP`, and the runners are evidenced separately: the VSTest
collector by the four-project solution, Microsoft Testing Platform by its own
fixtures below. Arbitrary argv is not runner detection: unsupported runner
invocations may fail in the runner or produce no accepted report, rather than a
preflight mode diagnostic.

Primary references used for the design:

- [Coverlet VSTest integration](https://github.com/coverlet-coverage/coverlet/blob/master/Documentation/VSTestIntegration.md): collector invocation, configuration and runner distinction. Format is explicit here because documentation defaults are not a versioned contract.
- [Coverlet deterministic builds](https://github.com/coverlet-coverage/coverlet/blob/master/Documentation/DeterministicBuild.md): deterministic path behavior; this adapter does not guess remappings.
- [Microsoft unit-test coverage](https://learn.microsoft.com/en-us/dotnet/core/testing/unit-testing-code-coverage): XPlat collector workflow.
- [Microsoft Testing Platform coverage](https://learn.microsoft.com/en-us/dotnet/core/testing/microsoft-testing-platform-code-coverage): separate runner extensions.
- [roxmltree parsing options](https://docs.rs/roxmltree/0.21.2/roxmltree/struct.ParsingOptions.html): the streaming reader's acceptance rules follow roxmltree with DTD parsing disabled, and roxmltree renders the diagnostics for rejected reports; the importer additionally rejects declarations explicitly.
