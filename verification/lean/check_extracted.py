#!/usr/bin/env python3
"""Regenerate and check the bounded raw-score theorem from the scanner source."""
import argparse
from pathlib import Path
import re
import subprocess
import tempfile

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("--lean", default="lean")
p.add_argument("--repo", type=Path, default=Path(__file__).resolve().parents[2])
a = p.parse_args()
ts = a.repo / "src/mutation.rs"
if ts.is_file():
    text = ts.read_text()
    part = re.search(r"pub\(crate\) fn crap\(complexity: u32, coverage: f64\) -> f64 \{([^}]+)\}", text)
    expected = "letcc=f64::from(complexity);cc*cc*(1.0-coverage).powi(3)+cc"
    if not part or re.sub(r"\s+", "", part[1]) != expected:
        raise SystemExit("TS production expression changed: re-audit the translation")
    if len(re.findall(r"let crap = mutation::crap\(method.complexity, cov\);\s*let mut failed = crap > context.threshold;", (a.repo / "src/pipeline.rs").read_text())) != 1:
        raise SystemExit("TS production gate changed")
else:
    text = re.sub(r"\s+", "", (a.repo / "src/analysis.rs").read_text())
    for name in ("item.complexity", "self.complexity", "complexity"):
        expr = f"f64::from({name}).powi(2)*missed.powi(3)+f64::from({name})"
        if text.count(expr) != 1:
            raise SystemExit(f".NET production expression changed: {name}")
    if text.count("letmissed=1.0-coverage;") < 1:
        raise SystemExit(".NET missed coverage expression changed")
    if "report.functions.iter().any(|i|i.crap>args.threshold)" not in re.sub(r"\s+", "", (a.repo / "src/lib.rs").read_text()):
        raise SystemExit(".NET production gate changed")
# Translate the matched subset only: u32 -> Float, subtraction, powi(2)/(3)
# expanded into IEEE Float multiplications, plus a Float addition.
model = """def extractedScore (cc cov : Float) : Float :=
  let missed := 1 - cov
  cc * cc * ((missed * missed) * missed) + cc

def score (cc p : Nat) : Float := extractedScore cc.toFloat (p.toFloat / 100)

def boundedChain (cc : Nat) : Bool :=
  (List.range 100).all (fun p => decide (score cc (p + 1) ≤ score cc p))

theorem increasing_coverage_never_increases_score_in_grid :
    (List.range 513).all boundedChain = true := by native_decide

theorem full_coverage_leaves_only_complexity_in_grid :
    (List.range 513).all (fun cc => decide (score cc 100 = cc.toFloat)) = true := by native_decide

/-- The non-strict comparison substitution is observable at an exact tie. -/
example : (decide (score 5 100 > 5) : Bool) ≠ decide (score 5 100 ≥ 5) := by native_decide

/-- Inverting coverage direction is caught by the bounded chain. -/
example : (List.range 100).all (fun p => decide (score 5 p ≤ score 5 (p + 1))) = false := by native_decide
"""
with tempfile.TemporaryDirectory() as work:
    lean_file = Path(work) / "ExtractedScanner.lean"
    lean_file.write_text(model)
    subprocess.run([a.lean, str(lean_file)], check=True)
print("Lean checked 51,300 adjacent scores, 513 full-coverage points, and two negative controls.")
