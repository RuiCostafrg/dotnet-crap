# Configuration and file selection

`dotnet-crap` reads an optional versioned `dotnet-crap.json` and honors
`.gitignore` / `.ignore` files. Explicit command-line values always win.

## File format

```json
{
  "$schema": "https://raw.githubusercontent.com/RuiCostafrg/dotnet-crap/main/schemas/config.v1.schema.json",
  "version": 1,
  "threshold": 10,
  "include": ["src/**"],
  "exclude": ["**/Migrations/**"],
  "respect_ignore_files": true,
  "require_coverage": false,
  "fail_on_empty": false,
  "skip_unparsed": false,
  "partial_unparsed": false,
  "skip_coverage_excluded": false,
  "defines": ["NET10_0"],
  "baseline": "dotnet-crap-baseline.json"
}
```

| Field | Type | Meaning |
| --- | --- | --- |
| `$schema` | string | Location of the [JSON Schema](../schemas/config.v1.schema.json), so editors can complete and check the file. `dotnet-crap` never reads or fetches it. 2.5.0 or later; older versions reject it. |
| `version` | integer, required | Must be `1`; anything else is rejected. |
| `threshold` | number | Finite and `>= 0`. Scores strictly above it are violations. |
| `include` | string list | Keep only files matching one of these globs. |
| `exclude` | string list | Drop files matching any of these globs. |
| `respect_ignore_files` | boolean | Honor `.gitignore` / `.ignore` files. |
| `require_coverage` | boolean | As `--require-coverage`. |
| `fail_on_empty` | boolean | As `--fail-on-empty`. |
| `skip_unparsed` | boolean | As `--skip-unparsed`. |
| `partial_unparsed` | boolean | As `--partial-unparsed`. |
| `skip_coverage_excluded` | boolean | As `--skip-coverage-excluded`. 2.5.0 or later. See [below](#excluding-callables-by-attribute). |
| `defines` | string list | As `--define`: an entry may be a comma- or semicolon-separated list. |
| `baseline` | string | Baseline file to compare with, relative to the config file's directory. See [BASELINES.md](BASELINES.md). |

Unknown fields are rejected. An unreadable or invalid file, or a missing
`--config` file, exits with code 2 and names the file in the error. `collect` reads the same file and uses
`include`, `exclude`, `respect_ignore_files`, `skip_unparsed` and `defines`.
`--write-baseline` ignores a configured `baseline`, so the file can be refreshed
with `--overwrite-baseline`.

## Discovery

- `--config PATH` loads that file; a missing file is an error.
- Otherwise `<root>/dotnet-crap.json` is loaded when it exists. A link to a
  missing file counts as unreadable, not as absent.
- `--no-config` loads nothing. It conflicts with `--config`.
- `--output`, `--report` and `--write-baseline` never replace the loaded config,
  nor `<root>/dotnet-crap.json` when `--no-config` or `--config` leaves it
  unread. Such a scan exits with code 2 before it writes anything, also with
  `--overwrite-baseline`. Versions up to 2.6.1 replaced the file.

## Precedence

Explicit command line, then config file, then built-in default.

| Setting | CLI | Config | Default |
| --- | --- | --- | --- |
| threshold | `--threshold N` | `threshold` | `10` |
| require coverage | `--require-coverage` / `--no-require-coverage` | `require_coverage` | off |
| fail on empty | `--fail-on-empty` / `--no-fail-on-empty` | `fail_on_empty` | off |
| skip unparsed | `--skip-unparsed` / `--no-skip-unparsed` | `skip_unparsed` | off |
| partial unparsed | `--partial-unparsed` / `--no-partial-unparsed` | `partial_unparsed` | off |
| skip coverage excluded | `--skip-coverage-excluded` / `--no-skip-coverage-excluded` | `skip_coverage_excluded` | off |
| ignore files | `--no-ignore` | `respect_ignore_files` | on |
| include / exclude / defines | `--include` / `--exclude` / `--define` | lists | empty |
| baseline | `--baseline PATH` / `--no-baseline` | `baseline` | none |

For each boolean pair the last flag on the command line wins. A list given on
the command line **replaces** the config list; it is not merged.

## Ignore files

- `.gitignore` and `.ignore` files are read at the scan root and below. Rules
  from ancestors of the root, global git ignore files and `.git/info/exclude`
  are never applied. A git repository is not required.
- When a subdirectory is selected (for example `src`), the root's ignore files
  still apply.
- A file or directory named explicitly on the command line is selected even if
  an ignore file excludes it or a directory above it. Inside such a directory, the
  rules that exclude it are lifted, even where they also match something inside,
  as `*` does. Every other rule still applies, such as
  `*.tmp.cs` or a nested `.gitignore`. A pattern for the contents only, such as
  `generated/*`, does not exclude `generated` itself, so it still applies when
  `generated` is named. Versions up to 2.6.1 selected nothing from an ignored
  directory.
- When a named directory selects nothing because ignore files exclude every
  eligible C# file in it, the scan says so on standard error. The report and the
  exit code do not change.
- Ignored directories reached only by walking, as from `.`, are still skipped.
- `bin`, `obj` and `.git` directories, non-`.cs` files and
  `.g.cs` / `.generated.cs` / `.designer.cs` files are always skipped. So are
  symlinks found while walking. A symlink named on the command line is followed,
  and its target must be inside the root.
- `--no-ignore` (or `"respect_ignore_files": false`) disables ignore files.

## Include and exclude globs

Patterns use gitignore syntax and match the path relative to the root, with
`/` separators: `*`, `?`, `[a-z]`, `**`, a trailing `/` for directories, and a
leading `/` to anchor at the root. A file is kept when `include` is empty or it
matches an include pattern, and it matches no exclude pattern. They apply to
every selected file, including explicit file arguments. An invalid or blank
pattern is an input error (exit 2) naming the pattern.

## Excluding callables by attribute

Coverage tools leave out code marked `[ExcludeFromCodeCoverage]`, so by default
it is scored as uncovered. From 2.5.0, `--skip-coverage-excluded` (or
`"skip_coverage_excluded": true`) leaves such callables out of the scan. It is
off by default.

- The attribute counts on a class, struct, record, method, constructor,
  operator, conversion, destructor, property, indexer, event, accessor, local
  function or lambda. Everything declared inside, nested types included, is left
  out with it.
- Callables left out are not listed and affect no policy: not the threshold,
  `--require-coverage` or a baseline. If none remain, `--fail-on-empty` fails.
  Every other callable keeps its score and baseline identity.
- Text, JSON (`coverage_excluded`), XML and HTML reports give the number left
  out when it is not zero. SARIF does not.

Only the attribute's name is read, in the file being scored. It may be
qualified, end in `Attribute`, or have arguments such as `Justification`.
These forms are not recognized, and the code is scored as usual:

- `[assembly: ExcludeFromCodeCoverage]`, which covers a whole project. Use
  `--exclude` for its directory.
- The attribute on another part of a `partial` type or member. Only the part
  that carries it is left out; use `--exclude` for the other file.
- A `using` alias with another name.
- An attribute inside `#if`, which a build may not compile.
