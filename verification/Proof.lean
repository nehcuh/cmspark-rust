module
prelude
public import Expected
import Anneal.MirWp.MarkerCrate

namespace Proof
open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp

private theorem check_revision {b : BitVec 128} (h : truncateBits .i64 b = b) :
    checkVal (Spec.revision b) (.int .i64 false) = true :=
  checkVal_int_iff.mpr ⟨b, rfl, h⟩

private theorem compare_revisions (a b : BitVec 128)
    (ha : truncateBits .i64 a = a) (hb : truncateBits .i64 b = b) :
    evalBinOp .eq (Spec.revision a) (Spec.revision b) =
      .ok (.bool (a.toNat == b.toNat)) := by
  unfold Spec.revision
  rw [(evalBinOp_cmp_eq .i64 false a b).1]
  change Except.ok (Val.bool (Int.ofNat (truncateBits .i64 a).toNat ==
    Int.ofNat (truncateBits .i64 b).toNat)) = _
  rw [ha, hb]
  have same : (Int.ofNat a.toNat == Int.ofNat b.toNat) = (a.toNat == b.toNat) := by
    cases h : (a.toNat == b.toNat) with
    | true => rw [eq_of_beq h, beq_self_eq_true]
    | false =>
      cases hi : (Int.ofNat a.toNat == Int.ofNat b.toNat) with
      | false => rfl
      | true => rw [Int.ofNat.inj (eq_of_beq hi), beq_self_eq_true] at h; cases h
  rw [same]

-- rustc at mir-opt-level 0 uses two temporaries to compare the arguments.
private theorem run (a b : BitVec 128)
    (ha : truncateBits .i64 a = a) (hb : truncateBits .i64 b = b) :
    Executes Captured.body_0 (mkState 0 0
      (initLocalsLoop Captured.body_0 [Spec.revision a, Spec.revision b] 0
        Captured.body_0.locals))
      (.bool (a.toNat == b.toNat)) := by
  let x := LocalSlot.immediate (some (Spec.revision a))
  let y := LocalSlot.immediate (some (Spec.revision b))
  let clear := LocalSlot.immediate none
  let frame := fun (pc : Nat) (tmp1 tmp2 : LocalSlot) =>
    mkState 0 pc [clear, x, y, tmp1, tmp2]
  let step := evalStep (bodyProg Captured.body_0) 0
  have copyX : step (frame 1 clear .dead) = .step (frame 2 x .dead) := by
    change (match writePlace _ entryMemory 3 (.int .i64 false) (Spec.revision a) with
      | .error k => StepResult.fault k
      | .ok (ls, m) => StepResult.step
          ({ frames := [{ defId := 0, blockIdx := 0, stmtIdx := 2, locals := ls }], callerMem := ⟨[]⟩, mem := m } : State)) = _
    unfold writePlace
    rw [check_revision ha]
    rfl
  have copyY : step (frame 3 x clear) = .step (frame 4 x y) := by
    change (match writePlace _ entryMemory 4 (.int .i64 false) (Spec.revision b) with
      | .error k => StepResult.fault k
      | .ok (ls, m) => StepResult.step
          ({ frames := [{ defId := 0, blockIdx := 0, stmtIdx := 4, locals := ls }], callerMem := ⟨[]⟩, mem := m } : State)) = _
    unfold writePlace
    rw [check_revision hb]
    rfl
  let out := Val.bool (a.toNat == b.toNat)
  have result :
      evalRvalue Captured.body_0.locals [clear, x, y, x, y] entryMemory .bool
        (.binaryOp .eq (.move ⟨3, []⟩) (.move ⟨4, []⟩)) =
      .ok (out, [clear, x, y, clear, clear], entryMemory) := by
    change (match evalBinOp .eq (Spec.revision a) (Spec.revision b) with
      | .error k => Except.error k
      | .ok res => Except.ok (res, [clear, x, y, clear, clear], entryMemory)) = _
    rw [compare_revisions a b ha hb]
  let finish := fun (pc : Nat) (tmp1 tmp2 : LocalSlot) =>
    mkState 0 pc [.immediate (some out), x, y, tmp1, tmp2]
  have cmp : step (frame 4 x y) = .step (finish 5 clear clear) := by
    unfold step frame evalStep bodyProg evalStatement activeFrameBody attachCallers
    dsimp only [Captured.body_0, Trusted.MirSemantics.getElem?, mkState]
    rw [ite_bool_false (rfl : (!([].isEmpty)) = false)]
    dsimp only [Captured.body_0] at result
    rw [result]
    rfl
  refine .next (next := frame 1 clear .dead) rfl (.next copyX ?_)
  refine .next (next := frame 3 x clear) rfl (.next copyY (.next cmp ?_))
  refine .next (next := finish 6 clear .dead) rfl ?_
  exact .next (next := finish 7 .dead .dead) rfl (.ret rfl)

public theorem verify : Expected.claim := by
  refine ⟨rfl, rfl, rfl, rfl, rfl, rfl, ?_, ?_⟩
  · intro id body found
    cases id with
    | zero =>
      have same : Captured.program.bodies[0] = body := Option.some.inj found
      subst body
      refine bodyVerified_of_safe rfl rfl (fun args valid _ => ?_)
      change checkArgsMatch args [.int .i64 false, .int .i64 false] = true at valid
      let ⟨x, tail, xs, hx, rest⟩ := checkArgsMatch_cons_iff.mp valid
      let ⟨y, last, ys, hy, done⟩ := checkArgsMatch_cons_iff.mp rest
      have empty := checkArgsMatch_nil_iff.mp done
      subst xs; subst ys; subst empty
      let ⟨a, hxEq, ha⟩ := checkVal_int_iff.mp hx
      let ⟨b, hyEq, hb⟩ := checkVal_int_iff.mp hy
      subst hxEq; subst hyEq
      exact executes_safe (run a b ha hb)
    | succ id => cases found
  · intro a b ha hb
    refine MarkerCrate.total_of_executes rfl rfl ?_ (run a b ha hb)
    change checkArgsMatch [Spec.revision a, Spec.revision b]
      [.int .i64 false, .int .i64 false] = true
    unfold checkArgsMatch
    rw [check_revision ha, checkArgsMatch, check_revision hb]
    rfl

end Proof
