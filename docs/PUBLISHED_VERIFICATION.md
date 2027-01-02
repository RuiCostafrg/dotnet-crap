# Verifying a published release

Candidate Distribution CI installs local artifacts and mocks the Action's
GitHub downloads. The workflows here exercise actual public services after a
release exists. Live verification results must be recorded separately from candidate CI.

Both workflows run only from `main` in `RuiCostafrg/dotnet-crap`, with read-only
contents, Actions and attestation access. They require a canonical exact
version without `v` and a full lowercase 40-character expected source SHA.
There is no moving `latest` or candidate-artifact fallback.

Once the GitHub release exists, set the version and full tagged commit SHA.
The values below are for v2.9.0. Replace both with the release you are verifying,
then run `verify-release.yml`.

```sh
release_version=2.9.0
release_source_sha=4c630a7f3c3777a9d75e9ac881346aab81a259a4
gh workflow run verify-release.yml --repo RuiCostafrg/dotnet-crap --ref main \
  -f version="$release_version" -f source-sha="$release_source_sha"
```

It requires an immutable published release, resolves its tag to the expected commit, downloads actual release
assets and verifies their SHA-256 checksums and GitHub build attestations. The
expected signing identity is exactly
`https://github.com/RuiCostafrg/dotnet-crap/.github/workflows/release.yml@refs/tags/v<version>`,
with the same source ref and source digest; self-hosted builders are rejected.
The authenticated bytes cross to downstream jobs only through an artifact of
this verification run.

The released `.nupkg` is installed from an isolated feed and cache on
`linux-x64`, `linux-arm64`, `osx-x64`, `osx-arm64` and `win-x64`. Each job compares
the installed native payload with the authenticated platform archive, then
runs the .NET launcher through version, passing scan and failing gate checks.
NuGet does not preserve Unix execute bits; the launcher makes its own private
executable copy.

The `nuget` channel verifies actual publication on nuget.org. It downloads
`https://api.nuget.org/v3-flatcontainer/dotnet-crap/<version>/dotnet-crap.<version>.nupkg`,
retrying for up to about ten minutes while nuget.org indexing catches up, and
compares its ZIP entry names and entry bytes with the authenticated release
`.nupkg`. Declared sizes are checked before decompression, so the registry copy
may exceed the release package by at most 1 MiB. NuGet.org adds a
repository signature, so the files differ in bytes: only `.signature.p7s` may be
added, and it must not exist in the release asset. Any other missing, extra or
changed entry fails. The published package is then installed with a
`NuGet.Config` that clears every source and adds only
`https://api.nuget.org/v3/index.json` (retried while the version propagates).
Because the registry could answer the install differently from the earlier
download, the package the install actually restored, and every file it extracted
under `tools/`, are compared with the release package again before anything from
it runs. It then receives the same payload, version and scan checks as the
isolated-feed jobs.

After the tap formula merge, verify all channels with the same version and
source SHA.

```sh
gh workflow run verify-published.yml --repo RuiCostafrg/dotnet-crap --ref main \
  -f version="$release_version" -f source-sha="$release_source_sha" \
  -F verify-homebrew=true -F verify-nuget=true
```

`v0.1.0` was never published to NuGet.org; verify it with `-F verify-nuget=false`.

The combined workflow includes release-asset authentication and all five tool
RIDs, plus:

- The actual authenticated shell installer, retaining its real GitHub download
  URLs, on Linux/macOS x64 and ARM64. Installation goes to a temporary home.
- The actual public Homebrew tap on Linux x64 and macOS x64/ARM64. The live
  formula must equal the authenticated release formula before Homebrew runs it;
  the installed executable must match the archive. Linux ARM64 Homebrew is
  explicitly outside this matrix.
- The package published on nuget.org for all five tool RIDs, compared entry by
  entry with the authenticated release `.nupkg` and installed from a config that
  clears all other sources.
- The composite Action checked out at the validated release source SHA, using
  real `gh` downloads and provenance verification. NUnit, MSTest and xUnit run
  on Ubuntu/macOS, collecting fresh Coverlet Cobertura and checking both passing
  and failing scans, exit codes and SARIF paths. These jobs remain read-only;
  SARIF files are retained as artifacts rather than uploaded to code scanning.
  Candidate CI separately exercises SARIF upload from an isolated main-only job.

Before the formula is public, `verify-homebrew=false` allows partial verification.
Before publication, `verify-nuget=false` skips the registry check; it is enabled
by default. A skipped channel is not evidence that it works; full verification
requires the tap check enabled and the package published.

## Evidence and recovery limits

Record the run URL, exact version and full source SHA, platform results,
checksum/provenance results and installed-byte comparisons.
The workflows retain `published-release-evidence` JSON with authenticated asset
hashes alongside the per-framework SARIF reports for 90 days. Reuse existing
immutable published assets for retries; never rebuild to replace published bytes.

The live Homebrew check deliberately tests the current public tap. Verifying
an older version after the formula has advanced fails instead of silently
installing the new version or rewriting a local formula. A new release source
SHA requires its own complete evidence.

## Offline validation

```sh
python3 -m unittest discover -s tests -p 'test_verify_published*.py'
actionlint
```

The main Python contract suite runs on PRs and includes these tests. Offline
tests exercise input validation, provenance command restrictions and rejection,
checksum tampering and installed-byte identity. They do not replace
live verification of GitHub or the tap.

## v2.9.0 verification

Version 2.9.0 was built by release run
[53203051789](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/53203051789),
staged by `publish-nuget.yml` run
[53205481461](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/53205481461)
from source `4c630a7f3c3777a9d75e9ac881346aab81a259a4` and promoted by the owner.
The Homebrew sync run
[53205646315](https://github.com/RuiCostafrg/homebrew-tap/actions/runs/53205646315)
was dispatched manually and opened the
[formula update](https://github.com/RuiCostafrg/homebrew-tap/pull/68), which
merged after its archive hashes matched the release assets and installation
checks passed.

Published verification run
[53275766018](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/53275766018)
passed all 24 jobs on the first attempt.

## v2.8.0 verification

Version 2.8.0 was built by release run
[52375272014](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/52375272014)
(attempt 5, after macOS jobs were cancelled with zero steps before a runner was
assigned), staged by `publish-nuget.yml` run
[52397080728](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/52397080728)
from source `c82864614c86ed140a85c660128fe5ccf0e94322` and promoted by the owner.
The Homebrew sync run
[52397612076](https://github.com/RuiCostafrg/homebrew-tap/actions/runs/52397612076)
was dispatched manually and opened the
[formula update](https://github.com/RuiCostafrg/homebrew-tap/pull/61), which
merged after its archive hashes matched the release assets and installation
checks passed.

Published verification run
[52405588786](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/52405588786)
passed all 24 jobs on attempt 4. In the earlier attempts, only macOS arm64 jobs
were missing, cancelled with zero steps before a runner was assigned: the MSTest
Action check each time, and the Homebrew install and the `osx-arm64` NuGet.org
package in attempt 1. No job that started failed.

## v2.7.0 verification

Version 2.7.0 was built by release run
[51650453247](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/51650453247)
(attempt 4, after macOS jobs were cancelled with zero steps before a runner was
assigned), staged by `publish-nuget.yml` run
[51662358031](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/51662358031)
from source `ad42a9502d28e7e1acf2e28537bb0650e5e70fb5` and promoted by the owner.
The Homebrew sync run
[51662798962](https://github.com/RuiCostafrg/homebrew-tap/actions/runs/51662798962)
was dispatched manually and opened the
[formula update](https://github.com/RuiCostafrg/homebrew-tap/pull/58), which
merged after the formula matched the release asset, its archive hashes matched
the release `sha256.sum` and installation checks passed.

Published verification run
[51785380449](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/51785380449)
passed all 24 jobs on attempt 3. In the earlier attempts, only macOS arm64 jobs
were missing, cancelled with zero steps before a runner was assigned: the shell
installer, the `osx-arm64` NuGet.org package and the xUnit Action check in both
attempts, and the Homebrew install and the NUnit and MSTest Action checks in
attempt 1. No job that started failed.

## v2.6.1 verification

Version 2.6.1 was built by release run
[50933842677](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/50933842677),
staged by `publish-nuget.yml` run
[51331094485](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/51331094485)
from source `5e1f731b9faf1bd9c2331a6471bccd19e3cd45b0` and promoted by the owner.
The scheduled Homebrew sync run
[51304880345](https://github.com/RuiCostafrg/homebrew-tap/actions/runs/51304880345)
opened the
[formula update](https://github.com/RuiCostafrg/homebrew-tap/pull/55), which
merged after installation checks passed. The live formula is identical to the
release asset, and its archive hashes match the release `sha256.sum`.

Published verification run
[51356098525](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/51356098525)
passed all 24 jobs on attempt 8. In the earlier attempts, macOS arm64 jobs were
cancelled with zero steps before a runner was assigned, during a GitHub capacity
shortage. Attempts 1 to 3 lost the `osx-arm64` release package install, which
skipped the jobs that depend on it. Attempts 4 to 7 lost the `osx-arm64`
NuGet.org package, along with the `macos-26` Action checks with NUnit (attempt
4) and xUnit (attempts 4 and 5). No job that started failed.

## v2.5.0 verification

Version 2.5.0 was built by release run
[49437297470](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/49437297470),
staged by `publish-nuget.yml` run
[49443189399](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/49443189399)
from source `9e1f394b12f934a8403a9b63425223041c4b7a86` and promoted by the owner.
The Homebrew sync run
[49443319642](https://github.com/RuiCostafrg/homebrew-tap/actions/runs/49443319642)
was dispatched manually and opened the
[formula update](https://github.com/RuiCostafrg/homebrew-tap/pull/50), which
merged after the formula matched the release asset, its archive hashes matched
the downloaded release archives and installation checks passed. Published verification run
[49659700397](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/49659700397)
passed all 24 jobs on attempt 4. The earlier attempts each had one `macos-26`
job cancelled with zero steps before a runner was assigned: the `osx-arm64`
release package install in attempts 1 and 2, and the MSTest Action check in
attempt 3. No job that started failed.

## v2.4.0 verification

Version 2.4.0 was built by release run
[49156762954](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/49156762954),
staged by `publish-nuget.yml` run
[49159490841](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/49159490841)
from source `10af49abc1022a77f3aeebc319b6ecec2ba6a82a` and promoted by the owner.
The Homebrew sync run
[49159613921](https://github.com/RuiCostafrg/homebrew-tap/actions/runs/49159613921)
was dispatched manually and opened the
[formula update](https://github.com/RuiCostafrg/homebrew-tap/pull/46), which
merged after the formula matched the release asset, its archive hashes matched
the release checksums and installation checks passed. Published verification run
[49254218492](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/49254218492)
passed all 24 jobs on attempt 2. In attempt 1, 22 jobs passed and two macOS
jobs (the aarch64-apple-darwin Homebrew install and a `macos-26` Action check)
were cancelled with zero steps before a runner was assigned.

## v2.3.0 verification

Version 2.3.0 was built by release run
[48545088367](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/48545088367)
(rerun after a zero-step cancellation of the aarch64-apple-darwin shell
installer job), staged by `publish-nuget.yml` run
[48551492548](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/48551492548)
from source `669008ae6b655e5c66780b53edd0d7e5bf83969b` and promoted by the owner.
The Homebrew sync run
[48551523647](https://github.com/RuiCostafrg/homebrew-tap/actions/runs/48551523647)
was dispatched manually and opened the
[formula update](https://github.com/RuiCostafrg/homebrew-tap/pull/43), which
merged after its four archive hashes matched the release `sha256.sum` and
installation checks passed. Published verification run
[48645780571](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/48645780571)
passed all 24 jobs on attempt 2. In attempt 1, 22 jobs passed and two macOS
jobs (the osx-arm64 NuGet package and a `macos-26` Action check) were
cancelled with zero steps before a runner was assigned.

## v2.2.0 verification

Version 2.2.0 was staged by `publish-nuget.yml` run
[48283389314](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/48283389314)
from source `d4a104fe32cc6d2c8389c2a6d8becd2ed8cf5b5f` and promoted by the owner.
The Homebrew sync run
[48352831218](https://github.com/RuiCostafrg/homebrew-tap/actions/runs/48352831218)
was dispatched manually after an earlier dispatch stayed queued, and opened the
[formula update](https://github.com/RuiCostafrg/homebrew-tap/pull/40), which
merged after its four archive hashes matched the release `sha256.sum` and
installation checks passed (the `macos-26` install job was rerun after a
zero-step cancellation). Published verification run
[48397989198](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/48397989198)
passed all 24 jobs on attempt 2. In attempt 1, 20 jobs passed and four macOS
jobs (the aarch64-apple-darwin shell installer, the osx-arm64 NuGet package and
two `macos-26` Action checks) were cancelled with zero steps before a runner
was assigned.

## v2.1.0 verification

Version 2.1.0 was staged by `publish-nuget.yml` run
[48061035623](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/48061035623)
from source `7857f03431749ef4825030089df894552359bde9` and promoted by the owner.
The Homebrew sync run
[48111180994](https://github.com/RuiCostafrg/homebrew-tap/actions/runs/48111180994)
was dispatched manually after scheduled syncs stalled, and opened the
[formula update](https://github.com/RuiCostafrg/homebrew-tap/pull/38), which
merged after its four archive hashes matched the release `.sha256` files and
installation checks passed. Published verification run
[48128816954](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/48128816954)
passed all 24 jobs on attempt 5. In attempts 1 to 4, release authentication
and the linux-x64, linux-arm64, osx-x64 and win-x64 release tool checks
passed, but the osx-arm64 tool check had no `macos-26` runner assigned before
its timeout. The shell installer, Homebrew, NuGet and Action checks depend on
it and were skipped.

## v2.0.0 verification

Version 2.0.0 was staged by `publish-nuget.yml` run
[47228526689](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/47228526689)
from source `04655e319e7876c2dab8c3676cdfe0a0d11d26c0` and promoted by the owner.
The Homebrew sync run
[47170888357](https://github.com/RuiCostafrg/homebrew-tap/actions/runs/47170888357)
opened the [formula update](https://github.com/RuiCostafrg/homebrew-tap/pull/35),
which merged after installation checks passed. Published verification run
[47638481425](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/47638481425)
passed all 24 jobs, covering release provenance, the shell installer, Homebrew,
NuGet.org on all five tool RIDs, and the GitHub Action. An earlier run failed
only because the published Action check had not yet opted into
`--fail-on-score`; [#100](https://github.com/RuiCostafrg/dotnet-crap/pull/100)
fixed the verifier, not the release.

## v1.0.0 verification

Version 1.0.0 was staged by `publish-nuget.yml` run
[45800157272](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/45800157272)
from source `6587201921b9c6c048abbd13940cace841ec68a3` and promoted by the owner.
The Homebrew sync run
[45800165258](https://github.com/RuiCostafrg/homebrew-tap/actions/runs/45800165258)
opened the [formula update](https://github.com/RuiCostafrg/homebrew-tap/pull/31),
which merged after installation checks passed. Published verification run
[45888865138](https://github.com/RuiCostafrg/dotnet-crap/actions/runs/45888865138)
passed all 24 jobs, covering release provenance, the shell installer, Homebrew,
NuGet.org on all five tool RIDs, and the GitHub Action.

## Install the authenticated NuGet package locally

To install the exact bytes built by the release workflow instead, download
`dotnet-crap.2.9.0.nupkg` from the
[v2.9.0 GitHub release](https://github.com/RuiCostafrg/dotnet-crap/releases/tag/v2.9.0)
and save it as `./download/dotnet-crap.2.9.0.nupkg`. The commands below
verify its provenance and install it with an empty cache and only that local feed.

```sh
(
  set -e
  gh attestation verify ./download/dotnet-crap.2.9.0.nupkg --repo RuiCostafrg/dotnet-crap \
    --cert-identity https://github.com/RuiCostafrg/dotnet-crap/.github/workflows/release.yml@refs/tags/v2.9.0 \
    --source-ref refs/tags/v2.9.0 \
    --source-digest 4c630a7f3c3777a9d75e9ac881346aab81a259a4
  tmp_dir=$(mktemp -d)
  trap 'rm -rf "$tmp_dir"' EXIT
  cat > "$tmp_dir/NuGet.Config" <<'EOF'
<configuration>
  <packageSources>
    <clear />
  </packageSources>
</configuration>
EOF
  NUGET_PACKAGES="$tmp_dir/packages" dotnet tool install --global dotnet-crap \
    --version 2.9.0 --configfile "$tmp_dir/NuGet.Config" --add-source "$PWD/download"
)
```
