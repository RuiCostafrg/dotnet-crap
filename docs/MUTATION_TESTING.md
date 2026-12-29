# Mutation testing

Install cargo-mutants 27.1.0 (`cargo install cargo-mutants --version 27.1.0 --locked`), then run `python3 scripts/mutation-gate.py`. The script runs the complete production inventory with two workers (`--jobs N` changes that), a 120 second test timeout and a 600 second build timeout. It requires strictly more than 90% caught among caught + missed + timed out mutants. Unviable mutants are excluded; timeouts are not kills. Missing or incomplete output fails the gate. Each invocation writes to a unique `target/mutation-runs/run-*` directory, so concurrent runs cannot mix evidence. The complete invocation output is retained and uploaded by CI. Generated output is ignored by Git.

The mutants are built with the `mutants` profile in `Cargo.toml`: the dev profile
with optimized dependencies and without debug information. The gate also sets
`DOTNET_CRAP_MUTATION=1`, which makes a test that repeats a race ten times run it
once per mutant. Ordinary test runs still repeat it ten times.

## CI sharding

The mutation workflow (.github/workflows/mutation.yml) splits the inventory across a
matrix of shard jobs instead of one 90 minute job. The shard count is the single
matrix constant in that workflow (currently 6); each `mutation-shard` job runs
`python3 scripts/mutation-gate.py --shard k/N --jobs 4` (cargo-mutants' `--shard k/n`, so
with the default slice sharding each shard owns one consecutive range of the
inventory) with four workers and the same timeouts, and validates that
its own shard's inventory is complete and disjoint. A shard never enforces the
score: missed mutants are expected to cluster, and only the union score is the
verdict. Each shard also records the complete unsharded inventory with `cargo
mutants --list --json` as `full-mutants.json` beside its `mutants.out`, and
uploads the whole tree as the `mutation-evidence-shard-<k>` artifact on success
or failure.

The final job, named `mutation` (the check name required by the branch ruleset),
downloads every shard artifact and runs `python3 scripts/mutation-gate.py
aggregate <shard run dirs>`. It fails unless every shard produced validated
evidence, verifies that the union of shard inventories equals the recorded full
inventory exactly once (no gaps, no duplicates, no shard disagreement), and only
then computes the score over the union and enforces the same strictly-greater-
than-90% rule. A missing, cancelled or incomplete shard therefore fails the
`mutation` check instead of silently reducing coverage.

On pull requests, a `changes` job first lists the changed files. When all of them
are ones that no Rust build or test reads (documentation, packaging, the Action,
other workflows), the shards and `mutation` are skipped, which GitHub counts as a
passed check. Any other file, a failed listing or a manual run starts every shard.

## Running shards locally

Run each shard with the same shard count CI uses, for example
`python3 scripts/mutation-gate.py --shard 0/8 --keep-runs 8`. Pass
`--keep-runs 8` for every shard and aggregate before running additional shards.
The default retains only five completed runs. Each invocation reserves
its own `target/mutation-runs/run-*` directory and records `full-mutants.json`.
Aggregate locally over the evidence directories you want combined, e.g.

```sh
python3 scripts/mutation-gate.py aggregate target/mutation-runs/run-<a> target/mutation-runs/run-<b> ...
```

Aggregate requires sharded evidence (each directory must contain the recorded
`full-mutants.json`); a plain unsharded run keeps writing its evidence without
that file and still enforces the score by itself.

## Evidence paths and retention

Each invocation reserves `target/mutation-runs/run-<random>/`; cargo-mutants writes
its inventory, outcomes and logs in the `mutants.out/` child, and a sharded run
records the full inventory as `full-mutants.json` beside it. CI uploads each
shard's `target/mutation-runs/run-*/` artifact tree. Local runs retain the latest five
completed invocation directories by default; `--keep-runs N` adjusts this positive
limit. Current and active runs are never pruned. Interrupted runs without the
completion marker are retained for investigation and can be removed manually
once their processes are stopped. CI artifacts follow GitHub retention settings;
copy important evidence to a durable report before that retention period ends.

Only a complete, identity-validated inventory receives the `.complete` marker.
A complete score below the threshold is still valid evidence and is retained as
such. Baseline, launch and malformed/incomplete-output failures receive `.failed`
and `failure.txt` diagnostics instead. These failure directories have their own
retention pool, so a failed attempt cannot evict the latest validated run even
with `--keep-runs 1`. Concurrent pruning tolerates an already-removed directory
but surfaces other filesystem failures. Newer completed runs may retire older
completed evidence according to the configured retention limit; active runs are
never candidates for cleanup.
