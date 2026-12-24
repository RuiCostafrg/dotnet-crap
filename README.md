<img alt="Workshop dog illustration for dotnet-crap" src="docs/workshop-mascot.webp" width="640">

# dotnet-crap

**Which C# method needs another test?** Rank methods, accessors and other callables
by how much branching logic their tests leave uncovered. Use the report to pick
a refactor, add a missing test or block a new regression in CI.

[Install](#install) · [First scan](#quick-start) · [Add coverage](#scan-with-coverage) · [GitHub Actions](#github-actions) · [Performance](#performance) · [Guides](#documentation)

## Install

Choose one route. The examples below pin **2.6.1** for reproducibility.

```sh
dotnet tool install --global dotnet-crap --version 2.6.1
dotnet-crap --version
```

The [NuGet tool](https://www.nuget.org/packages/dotnet-crap/2.6.1) runs on .NET
10 or 11, on macOS and Linux (x64 or ARM64) and Windows (x64).

<details>
<summary>Prefer a native executable without Rust or .NET?</summary>

On macOS or Linux, install the version currently in the Homebrew tap:

```sh
brew install RuiCostafrg/tap/dotnet-crap
dotnet-crap --version
```

[GitHub Releases](https://github.com/RuiCostafrg/dotnet-crap/releases) also offers
a shell installer and native archives, including static musl builds for Linux.
The scanner doesn't need the SDK; running a `dotnet test` command still does.
See [asset verification and authenticated NuGet installation](docs/PUBLISHED_VERIFICATION.md#install-the-authenticated-nuget-package-locally)
and [build prerequisites](CONTRIBUTING.md).

</details>

## Quick start

From your repository root, replace `src` with a source directory or leave it
off to scan the entire root:

```sh
dotnet-crap --root . --top 10 src
```

**Without coverage, every callable scores as 0% covered.** This first pass
highlights complexity, not a measured lack of tests. [Collect coverage](#scan-with-coverage)
before deciding which methods are under-tested.

### Read a score

A method with complexity 4 changes priority as coverage increases:

| Measured line coverage | CRAP score | Above the default threshold of 10? |
| --- | ---: | --- |
| 0% | 20 | Yes |
| 50% | 6 | No |
| 100% | 4 | No |

`CRAP = complexity² × (1 − coverage)³ + complexity`, with coverage from 0 to 1.
A score equal to the threshold passes. Inspect the uncovered branches or simplify
the method; coverage alone doesn't tell you what your tests assert.

### Which tool answers your question?

| Question | Tool |
| --- | --- |
| Which code did the tests reach? | [Coverlet](https://github.com/coverlet-coverage/coverlet) collects coverage. Its Cobertura output can feed this scanner. |
| How complex is the control flow? | [Visual Studio code metrics](https://learn.microsoft.com/en-us/visualstudio/code-quality/code-metrics-values) reports cyclomatic complexity. |
| Which complex methods have little coverage, and did a change make them worse? | **dotnet-crap** combines the signals per callable and compares them with a reviewed baseline. |

### Scan with coverage

Use `collect` to turn fresh Cobertura reports into
[source-bound coverage JSON](examples/COVERAGE.md), then pass that file to
the scan. This example uses VSTest with `coverlet.collector` installed in the
test project. Replace the project path and set `--expected-reports` to the
number of reports your command produces. Choose a new file for the output.

```sh
dotnet-crap collect --root . --path src --output coverage.json --expected-reports 1 \
  -- dotnet test tests/Tests.csproj --collect 'XPlat Code Coverage' \
     --results-directory '{results}' -- \
     DataCollectionRunSettings.DataCollectors.DataCollector.Configuration.Format=cobertura

dotnet-crap --root . --coverage coverage.json --require-coverage src
```

Add `--reports-dir DIR` to keep the Cobertura reports for other tools, such as
a coverage upload, so the pipeline runs the tests only once.
Only run `collect` with test commands and code you trust. See
[coverage collection](docs/COVERLET.md) for Microsoft Testing Platform,
`dotnet-coverage`, report discovery, and path mapping.

### Adopt it on an existing codebase

Save today's violations in a [baseline](docs/BASELINES.md) and commit the file.
With `--fail-on-score`, later scans fail on new or worse violations.
Required coverage still applies independently of the baseline.

```sh
dotnet-crap --root . --coverage coverage.json --write-baseline crap-baseline.json src
dotnet-crap --root . --coverage coverage.json --baseline crap-baseline.json --fail-on-score src
```

### Leave code out

Use `--exclude GLOB`, or `exclude` in `dotnet-crap.json`, to leave out files such
as tests and migrations. From 2.5.0, `--skip-coverage-excluded` also leaves out
callables marked `[ExcludeFromCodeCoverage]`. See
[configuration](docs/CONFIG.md#excluding-callables-by-attribute).

Use `dotnet-crap --help` for all flags and
[`dotnet-crap.json`](docs/CONFIG.md) for shared policy. Exit codes are **0** for
pass, **1** for a gate failure, and **2** for an input or runtime error. The
default report is text. Use `--format json` or `--format sarif` for automation.

### Report formats and score gates

Starting in 2.0.0, choose `--format text`, `json`, `xml`, `html`, or
`sarif`. Use `--output PATH` to save a report and `--failing-only` to list
only callables that exceed the threshold. HTML reports are self-contained. From 2.1.0, add
`--report FORMAT=PATH`, repeatably, to write more formats from the same scan.
Every output needs its own file. Names in one folder that differ only in letter
case, such as `crap.json` and `CRAP.json`, are refused on every system.

```sh
dotnet-crap --root . --threshold 10 --failing-only --format html --output crap-report.html src
dotnet-crap --root . --threshold 10 --fail-on-score --format json src
# 2.1.0 or later:
dotnet-crap --root . --format sarif --output crap.sarif --report html=crap.html --report json=crap.json src
```

Score violations affect the exit code only with `--fail-on-score`. Reports
still show violations and the full scan's policy result. `--require-coverage`
and `--fail-on-empty` can each cause exit 1 independently. The 1.x releases
enable the score gate by default.

## GitHub Actions

Add this step after checkout and coverage generation. It verifies and installs
the pinned release on Ubuntu or macOS, runs the scan, and uploads
[SARIF](docs/SARIF.md) to GitHub code scanning. Set `contents: read` and
`security-events: write` on the workflow job for this example.

```yaml
- uses: RuiCostafrg/dotnet-crap@5e1f731b9faf1bd9c2331a6471bccd19e3cd45b0 # v2.6.1
  with:
    version: '2.6.1'
    scan: true
    sarif: true
    upload-sarif: true
    args: |
      --root
      .
      --coverage
      coverage.json
      --require-coverage
      --fail-on-score
```

Without `--fail-on-score`, violations are reported but do not fail the step.
With dotnet-crap 2.1.0 or later, the Action warns about such violations, writes
a job summary with the highest scores and sets a `violations` output. To also
write an HTML report from the same scan (2.1.0 or later), add `--report` and `html=crap.html` as
two argument lines. The file is written to the workspace; upload it with
`actions/upload-artifact` to keep it.

For a pull-request scan limited to changed files, pass
`--changed-since origin/main` as two argument lines and fetch the merge-base
history with `fetch-depth: 0` on checkout. See [Action inputs](action.yml).

## Performance

**Scanning and running tests are separate costs.** For example, on eShopOnWeb,
scoring 556 callables with existing coverage took 0.1 s. Building and running
the test suite and collecting coverage took another 38.2 s.

| Pinned project | Scan | Build, test and collect | Files / callables scored |
| --- | ---: | ---: | ---: |
| GuardClauses | 0.03 s | 27.6 s | 15 / 121 |
| CsvHelper | 0.3 s | 213.7 s | 95 / 1,204 |
| eShopOnWeb | 0.1 s | 38.2 s | 205 / 556 |
| CleanArchitecture | 0.03 s | 16.0 s | 72 / 151 |

These are single wall-time measurements on a shared Ubuntu 26.04 GitHub runner
on November 19, 2026, **before v1.0.0**, not a 2.6.1 speed claim or a race
against a coverage collector. The run used `--skip-unparsed`; CsvHelper skipped
11 files. CleanArchitecture ran only its selected unit-test project.

[Evaluation, revisions and memory](docs/EVALUATION.md) · [Original CI run](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/44578188397) · [Compare two builds](docs/BENCHMARKS.md)

<details>
<summary>Meet the Workshop mascot 🐾</summary>

![Illustrated brindle Workshop dog, dotnet-crap mascot](docs/workshop-mascot.gif)

[View the still illustration](docs/workshop-mascot.webp).

[More project mascots at Rui’s Workshop](https://rui-dog-portfolio.joseruiacosta.chatgpt.site).

</details>

## Documentation

- [Configuration and selection](docs/CONFIG.md) and [regression baselines](docs/BASELINES.md)
- [C# scoring and callable support](docs/CSHARP_CALLABLES.md) and [conditional compilation](docs/PREPROCESSOR.md)
- [Coverage collection](docs/COVERLET.md), [native coverage](examples/COVERAGE.md), and [SARIF](docs/SARIF.md)
- [Rust library](docs/RUST_API.md) and [1.x compatibility and schemas](docs/COMPATIBILITY.md)
- [Changelog](CHANGELOG.md) and [GitHub Releases](https://github.com/RuiCostafrg/dotnet-crap/releases)

See [Contributing](CONTRIBUTING.md) to build and test the project and
[Security](SECURITY.md) to report a vulnerability. Licensed under [MIT](LICENSE).
