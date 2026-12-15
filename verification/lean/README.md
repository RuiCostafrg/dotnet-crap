# Strict CRAP gate audit

Main audited at `9e1f394b12f934a8403a9b63425223041c4b7a86`. The important distinction: at complexity 5, coverage 60%, and threshold 6.6, the floating-point score can be slightly greater than the threshold even if the display rounds it to 6.6. Turning a displayed score into a gate decision is not equivalent to comparing the raw score. The fix for that downstream guidance is in RuiCostafrg/crap-agent-tools#8; no scanner policy change is proposed here.

`src/analysis.rs` computes the raw score; `src/lib.rs` compares it strictly to the threshold when no baseline is supplied. `src/baseline.rs` first selects raw threshold failures and separately uses cent-rounded scores to classify the trend. The model describes the raw gate only, not coverage import or the baseline matcher.

Reproduce: `lean verification/lean/ScannerGate.lean` with Lean 4.35.0. Checked five concrete Float properties (including the rounded-vs-raw negative control) and three general exact-integer score properties. The integer monotonicity result does not establish exact arithmetic in the scanner, nor does the Float model verify the compiler, the scanner binary, scanner adapters or other subsystems. Source review here focused on raw gate and baseline trend rounding; no Cargo suite was run for this PR.
