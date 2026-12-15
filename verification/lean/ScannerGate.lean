/-! Strict score gate model; not a verification of Rust or libm. -/
def crap (complexity coverage : Float) : Float :=
  let missed := 1 - coverage
  complexity * complexity * (missed * missed * missed) + complexity

def failed (score threshold : Float) : Bool := decide (score > threshold)

example : failed (crap 5 0.6) 6.6 = true := by native_decide
example : failed (crap 5 0.61) 6.6 = false := by native_decide
example : failed (crap 5 1) 5 = false := by native_decide
example : failed (crap 5 1) 4.999 = true := by native_decide
example : failed (crap 5 0.6) 6.6 ≠ failed 6.6 6.6 := by native_decide

/-- Exact rational CRAP scores at whole percentages, scaled by a million. -/
def scaledScore (cc coverage : Nat) : Nat :=
  cc * cc * (100 - coverage)^3 + 1000000 * cc

theorem scaledScore_floor (cc coverage : Nat) :
    1000000 * cc ≤ scaledScore cc coverage := by
  unfold scaledScore
  omega

theorem scaledScore_full (cc : Nat) : scaledScore cc 100 = 1000000 * cc := by
  simp [scaledScore]

theorem scaledScore_monotonic (cc low high : Nat) (h : low ≤ high) :
    scaledScore cc high ≤ scaledScore cc low := by
  have hm : 100 - high ≤ 100 - low := by omega
  have hcube : (100 - high)^3 ≤ (100 - low)^3 := Nat.pow_le_pow_left hm _
  exact Nat.add_le_add_right (Nat.mul_le_mul_left _ hcube) _
