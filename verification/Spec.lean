module
prelude
public import Trusted.MirSemantics

@[expose] public section
namespace Spec
open Trusted.MirAst Trusted.MirSemantics

-- Anneal encodes scalar MIR values in 128 bits. The hypotheses below
-- restrict that representation to the complete unsigned 64-bit domain.
def revision (bits : BitVec 128) : Val := .scalar ⟨.i64, false, bits⟩

noncomputable def matchesRevision (p : Program) : Prop :=
  ∀ current requested : BitVec 128,
    truncateBits .i64 current = current →
    truncateBits .i64 requested = requested →
    let entry := entryProgForBody p 0
    let query : Query := { args := [revision current, revision requested] }
    let expected := TerminalOut.returned
      ⟨.bool (current.toNat == requested.toNat), ⟨[]⟩⟩
    SatisfiesPost entry query (fun out => out = expected) ∧
      (¬ Diverges entry query) ∧ Behavior entry query expected

noncomputable def specs : Specs := ⟨fun _ _ => True, matchesRevision⟩
end Spec
end
