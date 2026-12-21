/- Exact arithmetic for a callable with at least one coverage point.
   The score denominator is total³. Missing evidence is represented by 0/1. -/
def numerator (cc hits total : Nat) : Nat :=
  cc * cc * (total - hits)^3 + cc * total^3

/-- Compare the score to a threshold in the same units, before formatting. -/
def fails (cc hits total threshold : Nat) : Bool :=
  decide (threshold < numerator cc hits total)

theorem score_bounds (cc hits total : Nat) :
    cc * total^3 ≤ numerator cc hits total ∧
    numerator cc hits total ≤ (cc * cc + cc) * total^3 := by
  unfold numerator
  rw [Nat.add_mul]
  exact ⟨Nat.le_add_left _ _, Nat.add_le_add_right
    (Nat.mul_le_mul_left _ (Nat.pow_le_pow_left (Nat.sub_le _ _) _)) _⟩

theorem full_coverage (cc total : Nat) :
    numerator cc total total = cc * total^3 := by
  simp [numerator]

theorem more_hits (cc low high total : Nat) (h : low ≤ high) :
    numerator cc high total ≤ numerator cc low total := by
  have missed : total - high ≤ total - low := Nat.sub_le_sub_left h total
  exact Nat.add_le_add_right (Nat.mul_le_mul_left _ (Nat.pow_le_pow_left missed _)) _

/-- More hits and a more permissive threshold preserve a passing verdict. -/
theorem stays_passing (cc low high total t u : Nat) (h : low ≤ high) (hu : t ≤ u)
    (passed : fails cc low total t = false) : fails cc high total u = false := by
  simp [fails] at passed ⊢
  exact Nat.le_trans (more_hits cc low high total h) (Nat.le_trans passed hu)

theorem first_passing_threshold (cc hits total t : Nat) :
    fails cc hits total t = false ∧ (∀ s < t, fails cc hits total s = true) ↔
    t = numerator cc hits total := by
  simp only [fails, decide_eq_false_iff_not, Nat.not_lt, decide_eq_true_eq]
  constructor
  · rintro ⟨le, below⟩
    exact Nat.le_antisymm (Nat.le_of_not_gt (fun h => Nat.lt_irrefl _ (below _ h))) le
  · rintro rfl
    exact ⟨Nat.le_refl _, fun _ h => h⟩

-- Use eighths so every intermediate result on this grid is exact in binary64.
def main : IO Unit := do
  for cc in [1:9] do
    for hits in [0:9] do
      let n := numerator cc hits 8
      for t in [n - 1, n, n + 1] do
        IO.println s!"{cc} {hits} {n} {t} {fails cc hits 8 t}"

-- Keep all five results within Lean's standard axioms.
/-- info: 'score_bounds' depends on axioms: [propext] -/
#guard_msgs in
#print axioms score_bounds
/-- info: 'full_coverage' depends on axioms: [propext] -/
#guard_msgs in
#print axioms full_coverage
/-- info: 'more_hits' depends on axioms: [propext] -/
#guard_msgs in
#print axioms more_hits
/-- info: 'stays_passing' depends on axioms: [propext] -/
#guard_msgs in
#print axioms stays_passing
/-- info: 'first_passing_threshold' depends on axioms: [propext, Quot.sound] -/
#guard_msgs in
#print axioms first_passing_threshold
