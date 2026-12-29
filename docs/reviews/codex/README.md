# Independent CalcVBA findings

Ordered by impact. The [combined checkpoint and status](https://github.com/DnaCalc/DnaCalc/tree/codex/findings/docs/reviews/codex) cover both repositories.

| State | What goes wrong | Reproduced on |
|---|---|---|
| Repaired ([d6eaf8dfa](https://github.com/DnaCalc/CalcVBA/commit/d6eaf8dfa3cead2180efa7ac405d2827fdaa56ab)) | [A ByRef call can replace a different array element](byref-array-index.md) in both VM3 and JIT, losing an unrelated collection | c95f5e977 |
| Repaired ([7b168006e](https://github.com/DnaCalc/CalcVBA/commit/7b168006edfd7f666313d02928dfe567da9fc30f)) | [JIT reads a later property after a failed argument](member-arguments.md), adding a side effect or returning a different error from VM3 | c95f5e977 |
| Open | [A build error points to the wrong file](build-comment.md) when a comment or a string mentions `Sub Main` | 3a3215f11 |
