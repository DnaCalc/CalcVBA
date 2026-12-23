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
| `status.tsv` | One line per inventory name and backend: rows, matched, differing, refused, worst ulp distance, worst class (exact, last_bit up to 4 ulps, numeric, gross, structural), the CalcVBA commit and the date of the last run. `atlas.py judge --status` writes it. |
| `AtlasProbe.bas` | The VBA probe module we wrote. Excel VBA and CalcVBA run this same file. |
| `AtlasText.bas` | Its `Option Compare Text` companion: Like, `=`, `<` and InStr in text compare. |
| `atlas.py` | The file side: `rows` (generated sets), `spec` and `save` (the Excel run), `judge` (status lines, digests, bank rows). |
| `test_atlas.py` | Tests of the file side: `python -I conformance/vba-runtime-atlas/test_atlas.py`. |
| `rows/<set>.rows` | Input rows. |
| `excel/<set>.tsv` | Excel's answers to a set, with the reading and digests in `#` lines. `excel/runs.tsv` has one line per Excel run and set. |
| `notes/` | Notes for the Handbook: `financial-vba-vs-worksheet` sets VBA's captured financial answers against the worksheet functions. |
| `known-differences.txt` | Rows CalcVBA still answers differently, as `<backend> <set> <id>`. |

The replay is `crates/calcvba-differential/tests/it/vba_runtime_atlas.rs`.

## Row format

A row is `id<TAB>function<TAB>args`. `function` is the VBA name (`Sin`, `CInt`, `Round`),
an operator symbol (`^ + - * / \ Mod`) or `Neg` for unary minus. `args` are cells separated by
spaces, each `subtype:hex` with lower-case hex, high word first:

| Subtype | Hex digits | Built in VBA from |
| --- | --- | --- |
| `empty`, `null` | none | `Empty`, `Null` |
| `i2`, `i4`, `ui1` | 4, 8, 2 | the integer |
| `bool` | 4: `0000` or `ffff` | `False`, `True` |
| `error` | 8 | `CVErr` of the number |
| `r4`, `r8`, `date`, `cy` | 8, 16, 16, 16 | the words, `LSet` onto a Single, Double, Date or Currency |
| `i8` | 16 | the words, `LSet` onto a LongLong (64-bit VBA only) |
| `bstr` | 4 per UTF-16 unit | `ChrW$` of each unit |
| `bytes` | 2 per byte | results only: a String of an odd byte count (`ChrB`, `LeftB`, `MidB`), each byte by `AscB` |
| `longbstr` | 8 | results only: a String longer than 65,536 units, by its byte count (`LenB`); the probe does not spell it out |

Each argument reaches the function as a Variant of that subtype; nothing is converted first.
An answer is `id<TAB>result<TAB>err`: the result cell, read back through `LSet` the same way,
and `Err.Number` (0). A call that raised answers `-` and its error number. A row the probe
cannot run answers `refused` with 1001 (a malformed cell) or 1002 (no such call in the probe).
A result that raises when the probe copies it into a typed field answers `unreadable` and that
error number (CalcVBA raises 6 there for infinite and NaN Doubles today; Excel's answers to
`maths-edges` and `probe-cells` show whether VBA does).
Results of other subtypes (Decimal) print as `vt<VarType>`; they are not encoded yet
(dc-759hh.3 owns Currency and Decimal).

Digests are SHA-256 over the tag line `dnacalc-vba-atlas-rows/1` or `dnacalc-vba-atlas-answers/1`
and then every row or answer line, each followed by a line feed, in set order. A run whose
answers equal a reading already held keeps only the digest (`stored` = `digest` in
`excel/runs.tsv`); answers that differ are written out.

## The probe

`AtlasProbe.EvalRow` reads one row and answers it; `RunText` answers a block of rows;
`RunList` takes a file listing batch files (`<name>.rows`, full paths), answers each batch that
has no `<name>.out` yet into `<name>.out.tmp` and renames it when complete, so a run that stops
resumes at the first unfinished batch. CalcVBA's replay runs the same `RunList` on VM3 and the
JIT with real files (the host's own runtime profile), 2,000 rows per batch as on the Excel side.

## Running

On any host, both backends:

    cargo test -p calcvba-differential --test it vba_runtime_atlas::

Sets with Excel answers must match bit for bit (less `known-differences.txt`); sets without
answers must give the same answers on VM3 and the JIT. Every run uses the regional settings of
the PC that answers the atlas (South African: period decimal, yyyy/MM/dd dates, as for the
library probes); `VBA_ATLAS_USE_HOST_LOCALE=1` uses the host's instead. The ordinary run covers the canary and
captured sets; `VBA_ATLAS_ALL=1` adds the bulk sets (`mathshape`, `*-shape`), and
`VBA_ATLAS_ONLY=<set>,<set>` picks sets by name. For status lines, digests and bank rows:

    VBA_ATLAS_ALL=1 VBA_ATLAS_REPORT=<dir> cargo test -p calcvba-differential --test it vba_runtime_atlas::
    python -I conformance/vba-runtime-atlas/atlas.py judge <dir> --status [--bank <dir> --lane <lane>]

Bank rows are `dnacalc-witness-set/1` files, one per set and function, with Excel's answer as
`expected_bits` and CalcVBA's as `calc_func` (each backend's when VM3 and the JIT disagree).
Only differing rows are written.

CalcVBA must answer the same on every host. `atlas.py digests <dir>` prints one line per set and
backend of such a report directory: set, backend, rows, answers digest, answered rows and rows
digest. `--against <file>` compares it with another host's digests and prints the sets that
differ; a pair counts as equal only when both sides answered every row of the same row set
(`incomplete` and `rows differ` lines name the others).

In Excel (Windows, with the DnaCalc clone beside this one):

    py -3 -I conformance\vba-runtime-atlas\atlas.py spec temp\vba-atlas\<run>
    pwsh -NoProfile -File ..\DnaCalc\tools\excel-session\on-private-desktop.ps1 `
      -Command "pwsh -NoProfile -File scripts\run-excel-probe-session.ps1 -Directory temp\vba-atlas\<run>\session-1 -SpecPath temp\vba-atlas\<run>\spec.json" `
      -Log temp\vba-atlas\<run>\desk.log -GuardOut temp\vba-atlas\<run>\guard.json -SessionRoot temp\vba-atlas\<run>\desk-1
    py -3 -I conformance\vba-runtime-atlas\atlas.py save temp\vba-atlas\<run>

`spec` writes the batch files, `AtlasRun.bas` (a one-line runner naming the batch list) and the
session spec; the session compiles both modules through the visible VBE and runs
`AtlasRun.Run`. If it stops part-way, run the session again with a new `session-<n>` directory:
finished batches are kept. `save` checks every row was answered and writes `excel/<set>.tsv`.

## Sets

| Set | Rows | Excel answers |
| --- | ---: | --- |
| `mathshape` | 9,600 | `docs/research/math-shape/MathShape.excel.txt` (2026-11-20); the rows are derived from it |
| `sqr-captured` | 22 | `P_Sqr.excel.txt` (2026-11-18), transcribed: Sqr over literals, a numeric string, Null, Empty, True and text |
| `maths-edges` | 1,656 | vra1-r1 (Excel 16.0.20625, 64-bit, 2026-12-09): special words (signed zero, subnormals, infinities, NaNs), k*pi/2 neighbours, 2^k, the trig error-5 words, Exp and Log range edges, rounding ties for Round, Int, Fix and the conversions, `^` and the arithmetic operators over subtype pairs, Rnd seeds |
| `probe-cells` | 28 | vra1-r1 (Excel 16.0.20625, 64-bit, 2026-12-09): `CVar` of every cell kind, which must come back unchanged (the probe's own check in Excel) |
| `pow-shape` | 2,000 | vra1-r1 (Excel 16.0.20625, 64-bit, 2026-12-09): `^` over Double pairs (fractional and integer exponents, wide magnitudes, negative bases) |
| `pow-tie-shape` | 1,616 | wfx1-r2 (Excel 16.0.20625, 64-bit, 2026-12-09; dc-q6brh.112): `^` where the exact power is within 0.012 ulp of a tie, so the answer tells one C runtime `pow` from another: integer powers of decimals, compound growth, fractional exponents, wide magnitudes |
| `round-shape` | 1,315 | vra1-r1 (Excel 16.0.20625, 64-bit, 2026-12-09): Round over decimal ties as stored Doubles, exact and near .5 ties, digit counts 0..22, Currency |
| `conv-shape` | 1,068 | vra1-r1 (Excel 16.0.20625, 64-bit, 2026-12-09): CInt CLng CByte CLngLng CCur CSng over ties and near ties, LongLong edges, Hex and Oct, and `CStr(CDec(x))` (the digits CDec keeps from Doubles and Singles, and whether text keeps the Decimal scale) |
| `cy-shape` | 1,307 | vra1-r1 (Excel 16.0.20625, 64-bit, 2026-12-09): Currency `* / +` rounding, Int Fix Abs Round of Currency, `\` and Mod operand rounding, Integer and Long overflow |
| `rnd-shape` | 451 | vra1-r1 (Excel 16.0.20625, 64-bit, 2026-12-09): the value `Rnd(-x)` gives for Double and Single seeds |
| `conv-edges` | 6,723 | vra1-r1 (Excel 16.0.20625, 64-bit, 2026-12-09; dc-759hh.4): CStr, Str and Format of every subtype, 15-digit ties (exact binary ties, 16-digit decimal ties stored above and below, 17-digit double-rounding victims), Single, Currency and Date text; CDbl Val CCur CSng CLng CInt CByte CBool CDate IsNumeric IsDate of 118 number texts and 47 date texts; every named format; FormatNumber, FormatCurrency, FormatPercent (digit counts, tri-state options) and FormatDateTime; `= <> < > <= >=` and `&` over mixed subtypes; IsNumeric IsDate VarType TypeName CVErr CVDate Str$ QBColor of every cell kind; RGB, Partition, IIf, Choose; Error and Error$ over every number 0..1100 and the edges of their argument; Switch over Null, text and Error conditions; String operands of `+ - * / \ Mod ^` (numeric, separator, `&H`, exponent, currency-sign and bracketed texts); Let to Byte, Integer, Long, LongLong, Single, Double, Currency, Date, Boolean and String variables over the number texts, ties and every other subtype |
| `text-edges` | 2,805 | vra1-r1 (Excel 16.0.20625, 64-bit, 2026-12-09; dc-759hh.5): Len and LenB of every cell kind; Left Right Mid and the B and $ forms over counts and starts (0, negative, halves, past the end, past Long, Null, text); InStr InStrB InStrRev Replace StrComp in binary and text compare (ligatures, sharp s, hyphens, apostrophes, full-width, surrogates); LCase UCase StrConv (every conversion flag, LCIDs) and the trim family over 45 texts; Asc AscB AscW Chr ChrB ChrW codes; Space and String; Split Filter Join; the Mid, LSet and RSet statements; the `$` forms beside their Variant forms over Null, Empty, numbers, Boolean, Date, Error and text |
| `like-shape` | 3,293 | vra1-r1 (Excel 16.0.20625, 64-bit, 2026-12-09; dc-759hh.5): Like over 53 patterns (wildcards, classes, ranges, `!`, unbalanced and empty brackets, surrogates) and 31 texts, in binary and text compare |
| `date-edges` | 3,345 | vra1-r1 (Excel 16.0.20625, 64-bit, 2026-12-09; dc-759hh.6): DateSerial over years -1..32768 and month/day carries (0, 13, -11, halves, past Integer), TimeSerial carries; DateAdd over every interval with fractional, negative and huge counts at month ends and the range edges; DateDiff and DatePart over every interval, FirstDayOfWeek 0-7 and FirstWeekOfYear 0-3; Year Month Day Hour Minute Second Weekday of fractional and negative serials and half-second ties; DateValue and TimeValue of 47 texts; MonthName and WeekdayName (0, 13, past Long); Date arithmetic (`+ - * / \ Mod ^`, Neg) and CDate's range edges |
| `date-shape` | 7,828 | vra1-r1 (Excel 16.0.20625, 64-bit, 2026-12-09; dc-759hh.6): Hour Minute Second Day Weekday over 400 dense serials (every second tie, negative serials), DateAdd "m" at every month end of 2018-2022, ww over ten years for four week options |
| `fin-ace` | 325 | finace1-r1 (Excel 16.0.20625, 64-bit, 2026-12-23, decimal point and a no-break space between thousands; dc-759hh.7): CalcDb's inputs to the financial functions of Access's engine (ACE), with Due as text "1", "0.4" and "x" |
| `fin-edges` | 1,580 | vra1-r1 (Excel 16.0.20625, 64-bit, 2026-12-09; dc-759hh.7): Pmt PV FV over 16 edge rates (0, 1e-300, tiny, -1, below -1), period counts 12, 0.5, -10, 0 and Due 0/1/2/-1/0.5; IPmt and PPmt over periods 0, 0.5, past the end; NPer and Rate without solutions and with every guess; NPV, IRR (with and without a guess) and MIRR over 15 flow lists; SLN SYD DDB edges and factors; strings, Null, Empty, Boolean, Currency, Date, Integer and Single as arguments |
| `fin-shape` | 4,407 | vra1-r1 (Excel 16.0.20625, 64-bit, 2026-12-09; dc-759hh.7): Pmt PV FV NPer over 93 rates down to 1e-15 (the x87 intermediates and their cancellation) and five period counts; IPmt and PPmt over every period of a 60-period loan; NPV IRR MIRR over flow lists of 2 to 40 values; Rate over 180 solvable cases; DDB and SYD over every period of lives 3-12 |
| `typelib-edges` | 300 | vra1-r1 (Excel 16.0.20625, 64-bit, 2026-12-09; dc-759hh.4/.5): every integer parameter VBE7's type library declares I2, I4, INT or UI1 (Left Right Mid and B forms, InStrRev, Replace, Split, StrConv, Round, Space, String, Chr, ChrW, ChrB, QBColor, RGB, DateSerial, TimeSerial, MonthName, WeekdayName, the Format* digit counts) at its type's extremes, one past them and the halves beside them; past the range the coercion should overflow (6). No row asks for a 2^31-unit string |
| `arith-shape` | 1,212 | vprec1-r1 (Excel 16.0.20625, 64-bit, 2026-12-22; dc-759hh.3, dc-tey4.12): `+ - * /` and Sqr of Doubles whose result changes when the operation runs with 64 significant bits and is rounded again on the store, on Variants and typed variables, 40 of them below 2^-1022; Single operands beside every subtype, both ways; Currency and LongLong into Double and Single |
| `maths-wide-shape` | 4,645 | vprec1-r1 (Excel 16.0.20625, 64-bit, 2026-12-22; dc-759hh.3): Sin Cos Tan at random significands of every exponent from -30 to 61, Atn to 2^1000, Exp from -745.2 to 709.8 (150 with a subnormal result), Log from 2^-1070 to 2^1023 and beside 1 |
| `round-large-shape` | 510 | vprec1-r1 (Excel 16.0.20625, 64-bit, 2026-12-22; dc-759hh.3): Round with 0 to 22 digits of values from 2^44 to 1.8E308, 12 to 22 digits of smaller ones, and Singles |
| `randomize-shape` | 213 | vprec1-r1 (Excel 16.0.20625, 64-bit, 2026-12-22; dc-759hh.3): `Rnd -1: Randomize x` and the next Rnd (`Randomize` in the probe), for Double, Single, integer, Currency and other subtypes |
| `format-shape` | 4,802 | vra1-r1 (Excel 16.0.20625, 64-bit, 2026-12-09; dc-759hh.4): Format over 40 custom number masks (ties at k*0.005, sections, exponents, grouping, literals, string masks), 0 to 22 decimals, 33 date masks, and `w`/`ww` over every FirstDayOfWeek and FirstWeekOfYear |
| `typed-shape` | 15,901 | vra1-r1 (Excel 16.0.20625, 64-bit, 2026-12-09; dc-759hh.4): `+ - * / \ Mod ^ & = <` on typed variables (both operands Let into typed variables first, `AtlasProbe.ApplyTyped`): String with Double, Long, Integer, Currency, Byte, Single, Date and Boolean both ways (ten texts: -0, halves, blanks, `&H`, `D` exponent, empty, non-numeric, past Long, True), and each type with itself. The function is `<op>:<types>`, e.g. `-:SD`. Then one-argument functions and unary operators of a typed variable (`AtlasProbe.ApplyTypedFn`, `<fn>:<type>`, e.g. `CStr:D`, `Len:C`, `Not:Y`): CStr Str Format Len LenB Hex Oct Abs Int Fix Sgn Round, the conversions, Sqr Exp Log Atn Sin, `-` and `Not`; and Like InStr InStrRev StrComp of two String variables, Left Right Mid LeftB of a String with a Long count, String of a Long count (`Like:SS`, `Left:SL`, `String:LS`); then `And Or Xor Eqv Imp` over the same type pairs (`And:SD`), and `+ - * \ Mod` Let back into the first typed variable (`+=:LL` is `l1 = l1 + l2`, answering `l1`: the stored result's overflow and rounding); and each typed variable as a condition (`If:S` is `If s1 Then`, finite values only) beside `CBool:S` |
| `logic-edges` | 2,244 | vra1-r1 (Excel 16.0.20625, 64-bit, 2026-12-09; dc-759hh.1): Not And Or Xor Eqv Imp over 20 x 20 subtype pairs (Null, Empty, Boolean, Byte, Integer, Long, LongLong, halves and 2^31-0.5 as Double, Single, Currency, Date, numeric and other text, Error) and Not over 38 cells; CLngPtr ties, LongLong edges and other subtypes; IsArray IsEmpty IsError IsNull IsObject IsMissing of every cell kind and of the Error values 0, 448 and 80020004 |
| `conv-text-edges` | 6,586 | wfx1-r1 (Excel 16.0.20625, 64-bit, 2026-12-09; dc-759hh.4): `&H`/`&O` text of 1 to 23 digits into every numeric target, Let and `+`; decimal text on and beside the ties between neighbouring Doubles at 16 to 40 significant digits into CDbl, Val, Let, CSng, CCur and CDate; the one-letter time designators (`1:30 p`); NaN, infinities and the Date range edges from a Variant into a Date |
| `week-shape` | 14,112 | wfx1-r1 (Excel 16.0.20625, 64-bit, 2026-12-09; dc-759hh.4): Format "ww" and DatePart "ww" for 24 December to 8 January of 2009/10 to 2029/30, every first day of the week and first week of the year |
| `numtext-shape` | 5,901 | wfx1-r2 (Excel 16.0.20625, 64-bit, 2026-12-09; dc-759hh.4): number text at the ties of tiny Doubles, and 2^-54 to 2^-104 either side of ties over the exponent range, into CDbl and Val; Val at 26 to 45 digits; dotted date text with 26 to 45 zeros, and a time before a date, into CDate, IsDate, TimeValue and DateValue |
| `numtie-shape` | 4,697 | vprec1-r1 (Excel 16.0.20625, 64-bit, 2026-12-22; dc-759hh.4): number text at 20 digits, in steps of 2^-1131 around the ties of the tiniest Doubles, into CDbl and Val; Val of 34 digits 2^-72 to 2^-88 either side of ties, at decimal exponents from -45 to 136; one `^` that tells a fused from an unfused logarithm (dc-q6brh.112) |

`atlas.py rows` regenerates every set without a `captured` in its name. `maths-edges`, `logic-edges` and `probe-cells` are the maths
canaries; `conv-edges`, `typelib-edges`, `text-edges`, `date-edges` and `fin-edges` the conversion, text, date and financial ones: the test runs them on every host and after every change to CalcVBA's runtime functions.
`pow-shape` is the `^` counterpart of MathShape: on Windows, `atlas.py score-crt` counts how
many of Excel's answers each C runtime (msvcr100/110/120, ucrtbase) reproduces, per function. Excel's `^` is
ucrtbase's `pow`, and `crates/calcvba-runtime/src/pow.rs` gives the same answers on every host. Recipe-driven rows
(DnaCalc's `dnacalc-gen/1` with index addressing) are the smart-fuzzer programmes of dc-759hh.8.

## Families, in order

| Family | Bead | Contents |
| --- | --- | --- |
| maths | dc-759hh.3 | Sin Cos Tan Atn Exp Log Sqr, Abs Sgn Int Fix Round, Rnd and Randomize, Hex and Oct, the integer, Single and Currency/Decimal conversions, `^ + - * / \ Mod` and Currency/Decimal arithmetic |
| conversion | dc-759hh.4 | CDbl CStr Str Val CBool CDate CVar CVErr Error, Format and the Format* functions, implicit coercion, comparison operators, IsNumeric IsDate VarType TypeName, Partition IIf Choose Switch RGB QBColor |
| text | dc-759hh.5 | the Strings module, `&`, `Like`, the Mid/LSet/RSet statements |
| datetime | dc-759hh.6 | the DateTime module, MonthName and WeekdayName, Date arithmetic, Calendar; the clock reads are listed but only their types are comparable |
| financial | dc-759hh.7 | FV PV Pmt IPmt PPmt NPer Rate NPV IRR MIRR SLN SYD DDB |

Interaction, file-system and object functions without a computed value (MsgBox, Shell, Dir,
Collection, ...) are outside the atlas; the library probes cover them. Against VBE7's type library
(`../excel-measurements/vba-library/vbe7-library.tsv`), every member of Math, Conversion, Strings,
DateTime, Financial and Information is in `inventory.tsv` (the `$` forms on their function's line)
except these, which answer from the host, the process or the user rather than from their arguments:
`Erl`, `Err` and `IMEStatus` (Information); `MacID` (Conversion, Macintosh only); `Command` and
`Environ` (process state); `AppActivate`, `Beep`, `CallByName`, `CreateObject`, `GetObject`,
`DoEvents`, `InputBox`, `MsgBox`, `MacScript`, `SendKeys`, `Shell` and the registry functions
`GetSetting`, `GetAllSettings`, `SaveSetting`, `DeleteSetting` (Interaction); the FileSystem module.
Of the operators, `Is` (object identity) is outside: `../excel-measurements/object-operators`
holds Excel's answers for it.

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
- `excel/`: run vra1-r1, Excel VBA 16.0.20625 (64-bit, AMD64 Family 23 Model 96, South African
  regional settings, 2026-12-09), answered every generated set; its `mathshape` answers equal
  the 2026-11-20 reading, so `excel/runs.tsv` keeps only their digest.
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
