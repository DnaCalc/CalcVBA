# Independent CalcVBA findings

Ordered by impact. The [combined checkpoint and status](https://github.com/DnaCalc/DnaCalc/tree/codex/findings/docs/reviews/codex) cover both repositories.

| State | What goes wrong | Reproduced on |
|---|---|---|
| Open | [A ByRef call can replace a different array element](byref-array-index.md) in both VM3 and JIT, losing an unrelated collection | c95f5e977 |
| Open | [JIT reads a later property after a failed argument](member-arguments.md), adding a side effect or returning a different error from VM3 | c95f5e977 |
