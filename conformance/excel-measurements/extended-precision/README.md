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

## What Excel does

Excel 16.0.20625, 64-bit, AMD Ryzen 7 4800H, 2026-12-22 (`excel.tsv`). In the same session the 9,600
MathShape control rows gave the earlier reading again.

**Kept.** On typed operands (Integer, Long, Single, Double, Date, Currency) `+ - * /`, unary minus,
brackets, Abs, Int, Fix and Sgn carry 64 significant bits and the wider exponent range:
`1E300 * 1E300 / 1E300` is 1E300. Expressions of literals do too; a declared `Const` is a Double.

**Rounded to Double:**

- every store in a Double or Date place: variables, ByVal and ByRef arguments, results, properties,
  array elements, record fields. The store rounds the 64-bit value, so even a single operation is
  rounded twice (`dr.*`), and an overflow is raised by the store.
- anything that becomes a Variant: Variants, IIf, Choose, Switch, CVar, Round, text (CStr, Str$,
  Format$, `&`, a String variable).
- CDbl and CDate.
- both sides of a comparison, in If, While and Select Case, without an overflow error
  (`1E300 * 1E300 > 1E300` is True). Single operands are rounded to Single: `f = sA * sB` is True
  after `f = sA * sB`.
- arguments and results of Sqr, Sin, Cos, Tan, Atn, Exp, Log and `^`. Sqr itself rounds once.
- For's start, limit and step.
- a LongLong operand. A Currency operand is not: it enters as n / 10000 with 64 bits.

**Converted straight from the 64-bit value**, with no Double in between: stores in Byte, Integer,
Long, LongLong, Currency, Single and Boolean, the C* functions for those types, the operands of `\`,
Mod and And, array indexes, Long and Single arguments, a Long counter's limit, and `If x Then`.

**Next** compares the 64-bit sum with the limit, not the stored counter: `For x = 2^-55 To 1` runs once.

**Singles** are not rounded to Single between operations, only by a store, an argument, a result, CSng
or a comparison.

**Variant** arithmetic rounds each operation once to a Double, as CalcVBA does.

**Depth.** Up to seven waiting values are kept; eight or more nested to the right raise error 16
(Expression too complex) at run time.

**Order** (`order-excel.tsv`). While a floating value waits for the rest of its expression, a later
procedure call may not run, so those calls run first, left to right, and only then is the expression
evaluated: `A * B + C` calls B, C, A, and `x + f()` sees the x that f changed. The first call runs in
its place, last. This reaches through `And`, `&`, whole numbers and Variants to every floating
expression in the statement, but not into the arguments of IIf, whose calls run as written. An
argument's own calls run just before the call that takes it.

- The arguments of a project's procedure or class member are evaluated from the last to the first,
  and a member's object after them; the value of a Property Let is its last argument. A late bound
  call evaluates from the first. Expressions given for ByRef parameters go into their variables
  before anything waits. The members of a library class (a Collection) are called in the order written.
- An assignment to an array element runs the value's calls that may not wait, then those of the
  indexes. After that a Double, Single or Date element works out its indexes, the last one first, and
  then the value; other elements work out the value first. A Variant variable is read where it is
  stored, after the indexes.
- An expression on whole numbers, Strings or Variants runs its calls in the order written. A
  variable declared as a number and not kept waiting (beside a whole number, Currency, a Boolean or a
  Variant, or as an index) is read before a call to its right, a Variant variable or element after it.

**Errors** come from the processor's flags, which are looked at when a value is stored or handed to a
call. A Double or Single gets the result first, an infinity or NaN, and the error is raised after
that: in `r(9) = 1 / 0` the index error comes first, `z = (1 / 0) ^ -1` leaves 0 in z and raises 11,
and `z = 1 / CDbl(1E300 * 1E300)` leaves 0 and raises 6. A Date or a whole number refuses an infinity
and keeps its old value. So `1 / 0 + r(9)` raises 9, not 11; a division by zero wins over an overflow; `(1 / 0) ^ 2`
raises 6. An infinity held in a variable raises nothing in `x + 1`, `x * 2`, `1 / x`, minus, Abs, Int
or Fix (atlas `typed-shape`), but `x - x`, `x * 0` and `x / x` raise 6 and leave a NaN.
`Sqr(1 / 0)` and an index or a whole-number conversion of `1 / 0` raise 11 at once.

A function called from a worksheet cell gives the same answers in all 374 cases of the order set, so
calculation has the same precision and order as a macro.

## What was known before the run

The LoopDouble benchmark (Excel 40981B23AA82125B, CalcVBA 40981B23AA821252) does not show that
intermediates are kept. Rounding every operation to 64 bits and then to a Double gives Excel's bits
too, as does rounding only some of them: the difference comes from the double rounding of the one
stored sum `acc = acc + ...`. So `step` is as good an explanation as `kept` until Excel answers.
No row the runtime atlas holds is sensitive to it either.

Two recorded readings do point at `kept`. In the numeric-mode matrix Excel stores a Single
expression in a Double without rounding it to Single: with `sA = 16777216`, `dR = sA + 1` is
16777217, and with `sA = 3E+38`, `dR = sA * 2` is 6.00000001099551E+38, past the range of a Single.
And reading a signalling NaN out of a Double field raises error 6 (atlas maths-edges.7), while quiet
NaNs and infinities copy.

## Running

`run-windows.ps1` submits everything to DnaCalc's Excel session host: `spec.json`, the runtime
atlas's unanswered sets, then `spec-deepest.json` (deep expressions VBA might refuse). Then

    python3 -I gen.py save <run>/precision/results.json <run>/deepest/results.json
    python3 -I ../../vba-runtime-atlas/atlas.py save <run>/atlas

The first writes `excel.tsv` and prints each answer beside the readings it fits. The job also
tries each module from a worksheet cell, which this Excel refused.
On any host, `cargo test -p calcvba-differential --test it extended_precision_excel::` runs the
modules on VM3 and the JIT; `known-differences.txt` names the cases that differ.

## The second question set

`order.py` writes `VOrder*.bas` with the questions the first run left open: the order of longer and
nested calls and what they change, which shapes of expression raise error 16, and a few precision
cases (String, Boolean and Date operands, comparisons, `Const`). `run-order-windows.ps1` submits
them, and `python3 -I order.py save <run>/order/results.json` writes `order-excel.tsv` (Excel
16.0.20625, 64-bit). `VOrderMore.bas` was written after that run and answered in a second one, which
repeated the first 202 answers. `VOrderLast.bas` holds the 56 questions of a third run on the same
day and build, which repeated the other 318. The run's cells call `VOrderCallsAnswers` and the like; the first run's `Run` is a name Excel keeps for itself.
