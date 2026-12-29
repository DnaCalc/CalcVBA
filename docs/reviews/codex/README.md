# Independent CalcVBA findings

Ordered by impact. The [combined checkpoint and status](https://github.com/DnaCalc/DnaCalc/tree/codex/findings/docs/reviews/codex) cover both repositories.

| State | What goes wrong | Reproduced on |
|---|---|---|
| Open | [A ByRef call can replace a different array element](byref-array-index.md) in both VM3 and JIT, losing an unrelated collection | c95f5e977 |
