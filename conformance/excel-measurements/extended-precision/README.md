# Where VBA rounds a Double expression (dc-77u9b, dc-tey4.12)

The question is, for each place a Double value can pass through, whether VBA rounds it to 53 bits
there or keeps more. 231 small VBA cases ask it. `gen.py` writes the modules and works every case
out in exact arithmetic under four readings:

| Column | Operations | The place asked about |
| --- | --- | --- |
| `kept` | 64 significant bits (x87 extended) | keeps them |
| `rounded` | 64 significant bits | rounds to its declared type |
| `step` | 64 bits, each result stored as a Double (double rounding) | |
| `double` | rounded once to a Double, as CalcVBA does today | |

The generator refuses a case whose readings give the same answer where the question needs them
apart. `predictions.tsv` holds the four values and the prediction, frozen before Excel was asked.

`base.*` tells `kept` and `rounded` from `step` and `double`; `dr.*` tells `double` from the rest.
In `deep.*` the answer is a mask: bit 2^-(52+i) belongs to the i-th waiting sum, so it shows which
of them was stored as a Double.

## What was known before the run

The LoopDouble benchmark (Excel 40981B23AA82125B, CalcVBA 40981B23AA821252) does not show that
intermediates are kept. Rounding every operation to 64 bits and then to a Double gives Excel's bits
too, as does rounding only some of them: the difference comes from the double rounding of the one
stored sum `acc = acc + ...`. So `step` is as good an explanation as `kept` until Excel answers.
No row the runtime atlas holds is sensitive to it either.

## Running

`run-windows.ps1` submits everything to DnaCalc's Excel session host: `spec.json`, the runtime
atlas's unanswered sets, then `spec-deepest.json` (deep expressions VBA might refuse). Then

    python3 -I gen.py save <run>/precision/results.json <run>/deepest/results.json
    python3 -I ../../vba-runtime-atlas/atlas.py save <run>/atlas

The first writes `excel.tsv` and prints each answer beside the readings it fits. Every case is also
answered from a worksheet cell (`=Run()`), in case a formula runs with another precision setting.
On any host, `cargo test -p calcvba-differential --test it extended_precision_excel::` runs the
modules on VM3 and the JIT; `known-differences.txt` names the cases that differ.
