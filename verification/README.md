# Score and coverage checks

From the repository root on Linux x86-64 or arm64, run
`bash verification/prove.sh` with [pdd-kit 0.0.14](https://github.com/githubnext/pdd-kit/releases/tag/0.0.14),
Python 3 and a C compiler. The kit installs its pinned Lean, Verus and Rust
tools. The CI job runs separately from the build. Cargo has no dependency
on these proofs.

## What the gate checks

* **Exact score model.** For a positive total and a hit count between zero
  and that total, divide `numerator` in [Score.lean](Score.lean) by the cube
  of the total to obtain CRAP. Lean proves the score lies between complexity
  and complexity squared plus complexity, reaches the lower bound at full
  coverage and never rises with more hits. For thresholds expressed in the
  same units, the first passing threshold is the score itself. More hits or
  a higher threshold preserve a pass. The axiom checks allow only Lean's
  standard propositional extensionality and quotient soundness.
* **CLI replay.** [replay.py](replay.py) generates C# and source-bound
  coverage and checks the built CLI's JSON and exit status. Complexities
  1 through 8, zero through eight hits out of eight, and thresholds one
  512th below, at and above each score give 216 exactly representable cases.
  A separate binary64 case checks that complexity 5 at 60% coverage exceeds
  6.6 even though the score displays as 6.60. Floating-point arithmetic,
  parsing, and the connection between the model and Rust are tested here.
  The proof covers exact arithmetic only. Baselines and completeness policies
  are outside this model.
* **Duplicate line hits.** [extract.py](extract.py) takes the assignment in
  the streaming Cobertura importer's entry update and inserts it into
  [Hits.rs.in](Hits.rs.in). Verus proves for every pair of unsigned 64-bit
  counts that the result is an observed count at least as large as either
  input and is positive exactly when either input is positive. It also checks
  order independence and repeated observations. This trusts the narrow text
  extraction, the Rust map's entry semantics, Verus, its standard library and
  solver. File selection, XML parsing and map insertion are outside the proof.

## Checking the gate

In a disposable checkout, change `max(hits)` to `min(hits)` in
`src/cobertura.rs`. Verus should reject the upper-bound guarantee.
Changing the comparison in `fails` to allow a tie to fail breaks the Lean
proof. Rounding `i.crap` to two places before the non-baseline comparison
in `src/lib.rs` should fail the CLI replay. Run each change separately.
