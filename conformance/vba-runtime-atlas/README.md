# VBA runtime atlas

CalcVBA must give the same stored bits as VBA (VBE7 as hosted by 64-bit Excel) for every
runtime function, operator and coercion (owner direction 2026-12-06, epic dc-759hh). The atlas
holds the inventory of that surface, the rows Excel VBA has answered, CalcVBA's answers to the
same rows on VM3 and the JIT, and one status line per function and backend. It follows DnaCalc's
Excel function bank (bank rows in `dnacalc-witness-set/1`, `witness-status.tsv`-style lines) and
its x87 atlas (framed SHA-256 digests of argument and answer rows).

The per-case library probes in `../excel-measurements/vba-library` stay the behaviour net for
every library function (Null and Empty arguments, named arguments, `$` forms, error numbers).
The atlas adds dense rows with stored bits, many per function, for the functions whose answers
are numbers.

## Files

| File | Contents |
| --- | --- |
| `inventory.tsv` | Every value-computing part of the runtime, one line each: family, name, kind, VBE7 or MS-VBAL signature, CalcVBA's implementation, the evidence held today, what pins the answer, the first canary inputs and the owning bead. |
| `status.tsv` | One line per inventory name and backend: rows, matched, differing, refused, worst ulp distance, worst class, the CalcVBA commit and the date of the last run. |

## Families, in order

| Family | Bead | Contents |
| --- | --- | --- |
| maths | dc-759hh.3 | Sin Cos Tan Atn Exp Log Sqr, Abs Sgn Int Fix Round, Rnd and Randomize, Hex and Oct, the integer, Single and Currency/Decimal conversions, `^ + - * / \ Mod` and Currency/Decimal arithmetic |
| conversion | dc-759hh.4 | CDbl CStr Str Val CBool CDate CVar CVErr Error, Format and the Format* functions, implicit coercion, comparison operators, IsNumeric IsDate VarType TypeName, Partition IIf Choose Switch RGB QBColor |
| text | dc-759hh.5 | the Strings module, `&`, `Like`, the Mid/LSet/RSet statements |
| datetime | dc-759hh.6 | the DateTime module, MonthName and WeekdayName, Date arithmetic, Calendar; the clock reads are listed but only their types are comparable |
| financial | dc-759hh.7 | FV PV Pmt IPmt PPmt NPer Rate NPV IRR MIRR SLN SYD DDB |

Interaction, file-system and object functions without a computed value (MsgBox, Shell, Dir,
Collection, ...) are outside the atlas; the library probes cover them.

## What pins an answer

`pinned_by` in the inventory says what decides the bits:

- **IEEE**: IEEE 754 fixes the result (exact operations, correctly rounded `Sqr`, Double
  arithmetic). Rows still check VBA's own decisions around it: subtypes, signed zero, NaN and
  infinity words, error numbers.
- **MS-OAUT**: the documented Automation conversion rules (round half to even into integers and
  Currency, overflow).
- **MS-VBAL**: the language specification states the rule but not the rounding.
- **VBA**: only VBA's measured behaviour pins the answer. Sin, Cos, Tan, Atn, Exp and Log are
  the MSVCR100/110 C runtime functions (9,567 arguments, `docs/research/math-shape`); Round,
  Format, text parsing and the financial functions are VBA's own code.

## Evidence held today

- `docs/research/math-shape`: 9,600 Sin/Cos/Tan/Atn/Exp/Log stored words from Excel VBA
  16.0.20527 (64-bit, AMD Ryzen 7 4800H, 2026-11-20). `score_crts.py` matched 9,567 of them
  (all but the 33 error rows) to msvcr100/msvcr110; CalcVBA's portable maths matches all 9,600
  (dc-0d8pu).
- `../excel-measurements/vba-library`: about 5,400 cases in 191 probe modules, printed with
  their IEEE bits for Double, Single and Date (`ProbeFmt.bas`); `known-differences.txt` lists
  what still differs.
- The error-5 threshold of Sin, Cos and Tan: accepted `43DFFFFFFDDAD22F`, refused
  `43DFFFFFFDDAD230` (`P_TrigRangeEdges`).

## Clean room

Black-box only (DnaCalc `docs/plan/CLEAN_ROOM.md`): VBA source we write, run in Excel's VBE;
documented Windows, CRT and OLE Automation functions. No debugger, tracing, hooks, memory reads,
disassembly or undocumented exports of VBE7 or Excel, and no recollection of VBA internals as a
source. Our probe modules never go through the approved VBA templates (`vba-approved`,
`vba_case`); those approvals stay frozen.
