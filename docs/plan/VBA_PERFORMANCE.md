# VBA performance against Excel

## Linux, December 23, night: buffers in records

RecordBuffer, one of the three workloads that Excel ran faster than the JIT, takes 0.09 to 0.14 ms in the cloud container, against 0.57 to 1.03 for
6654654 (two runs each in turn). A run of 5,000 values on it took these instructions of compiled code and its helpers:

| for each value | 6654654 | now |
| --- | ---: | ---: |
| `PushValue`, which appends it, with its call | about 1,650 | 94 |
| the loop of `BufferSum`, four statements | 228 | 150 |

`PushValue` runs without a frame now, except for the 9 calls out of 5,000 that resize the buffer. The loop finds the record and its array
once. A good part of what is left there is the addition with the precision of Excel's Doubles. On the PC the workload took 1.13 ms against
Excel's 0.87 before this; a new run there has to show the rest. No other workload changed clearly, and all checksums are the same.

**Calls with texts**, ns for each call in a loop of 2,000,000, against f7984ae (three processes each in turn, median):

| | f7984ae | now |
| --- | ---: | ---: |
| `Pick(s, i)`: a String ByRef, copied to a variable, `Len` | 186 | 105 |
| `Tag(s, i)`: a String ByVal that the function returns, one time in four with `& "x"` | 281 | 176 |

These calls copied more texts than VBA asks for: an empty one for each String variable and parameter, and a second copy of an argument
and of a result.

## Linux, December 23, evening: Currency, arrays as arguments and results, dates as text

Cloud container, ns for each call, against 9334e2a12 (three runs each in turn, median; the clock's step is 13 ns). These are the
widest gaps the section below lists; its times against Excel are in the last column, and only a run on Windows can say what is left.

| `CallTimes.bas` | 9334e2a12 | now | was, × Excel |
| --- | ---: | ---: | ---: |
| `Currency`: one addition and one multiplication | 39 | 13 | 3.5 |
| `RetArr`: a function that returns an array | 586 | 300 | 2.4 |
| `OneV(a, 1)`: a Double array as Variant | 143 | 78 | 2.3 |
| `Join` of three texts | 182 | 91 | 2.2 |
| a call with a ParamArray | 391 | 273 | 1.9 |
| `Format(d, "yyyy-mm-dd")` | 977 | 130 | 1.7 |
| `For Each` over a Collection, each element | 91 | 26 | 1.7 |
| copying 10,000 Doubles (µs) | 5.9 | 2.0 | 1.5 |
| `CStr(i)` | 91 | 65 | 1.4 |

Currency alone, in a loop of its own:

| | 9334e2a12 | now |
| --- | ---: | ---: |
| an addition and a multiplication | 52 | 6.5 |
| a price times a Long | 48 | 6.5 |
| times a Double | 102 | 10 |
| Double to Currency and back | 43 | 17 |
| `i / 7` into a Currency | 99 | 10 |
| a comparison | 82 | 6.5 |

The benchmark's checksums are the same, and its times are within the noise of this container. Amort seemed 20% slower in one of
the two programs built, but runs the same number of instructions and is as fast in the other.

RecordBuffer stays behind Excel: of about 1,900 instructions for each value, half go into entering and leaving `PushValue`, which has
an ordinary frame because it resizes an array in a record. The section above has what came of that.

## Windows, December 23: 9334e2a12, calls that pass variables

GOVERT-OMEN with 17 to 28% other load, against b9f6845d4 in the same ten minutes, three rounds each in turn, Excel once before and once
after. All checksums agree. The changes measured are the ones of the next section.

**Single calls** (CallTimes.bas, median of four processes, ns; Excel three times, right after them). Excel was about 1.5 to 2 times slower
than in the morning on a quieter PC, so both of its figures are here:

| | Excel, morning | Excel, now | b9f6845d4 | 9334e2a12 |
| --- | ---: | ---: | ---: | ---: |
| `Sw l(1), l(2)`: two array elements ByRef | 39 | 78 | 195 | under 13 |
| an element of an array of records, passed to a procedure | 52 | 78 | 300 | 20 |
| `One(a, 1)`: reads an element of an array | 65 | 91 | 124 | 13 |
| `SumA(a)` | 91 | 169 | 176 | 26 |
| `SetA l, 2` | 65 | 91 | 130 | 13 |
| `PtX(p)`: a field of a record | 39 | 78 | 130 | 13 |
| `Sw u, w`: two numbers ByRef | 52 | 78 | 137 | 13 |
| `Rnd` | 39 | 65 | 143 | 26 |
| `For Each` over a Double array, each element | 26 | 39 | 215 | 52 |
| copying 10,000 Variants (µs) | 266 | 436 | 127 | 67 |
| copying 1,000 Strings (µs) | 74 | 154 | 118 | 125 |

Of 49 kinds with a measurable Excel time, 38 are ahead or level (within 10%) of Excel now, and 31 of its morning figures; b9f6845d4
had 30 and 20.

**The widest gaps left**, as times Excel's time (now, morning): Currency arithmetic (3.5, 3.5), a function that returns an array
(2.4, 4.0), `OneV(a, 1)` with a Double array as Variant (2.3, 3.2), `Join` (2.2, 3.3), a ParamArray call (1.9, 3.2),
`Format(d, "yyyy-mm-dd")` (1.7, 3.1), `For Each` over a Collection (1.7, 3.0), copying 10,000 Doubles (1.5, 3.0; 6 µs against 4 and 2),
`CStr(i)` (1.4, 2.3).

**Workloads**: the JIT is ahead of Excel in 22 of 25. Behind are FileLines (17.2 ms, Excel 4.1), Dict (10.9, Excel 9.3) and RecordBuffer
(1.13, Excel 0.87). None of the 25 changed clearly from b9f6845d4: single rounds of one version differ by up to two times.

**The copy of 1,000 Strings did not get slower**, which the section on b9f6845d4 left open: 125 µs against 118, with runs from 100 to 297. The copy of
10,000 Variants is now about twice as fast as before.

[CalcVBA TSV](../../conformance/perf/vba-bench/windows-20261223-9334e2a12.tsv), [Excel TSV](../../conformance/perf/vba-bench/excel-20261223d.tsv),
[call times](../../conformance/perf/vba-bench/windows-calltimes-20261223c.txt). The TSV and the call times hold both versions.

## Linux, December 23: calls that pass variables, and `For Each` over arrays

Cloud container, `CallTimes.bas`, ns for each call, against b9f6845d4 (two runs each in turn; the clock's step is 13 ns).
Excel's figures are from the PC and only show the order of size.

| | b9f6845d4 | now | Excel (PC) |
| --- | ---: | ---: | ---: |
| `One(a, 1)`: reads an element of a Double array ByRef | 65 | under 13 | |
| `SumA(a)`: adds its four elements | 78 | 13 | |
| `SetA l, 2`: writes an element | 52 to 65 | under 13 | |
| `PtX(p)`: reads a field of a record | 52 to 65 | under 13 | |
| `Bump p`: writes two fields | 52 to 65 | under 13 | |
| `Sw u, w`: two numbers ByRef | 52 to 78 | under 13 | |
| `Sw l(1), l(2)`: two array elements ByRef | 130 | under 13 | 39 |
| `Bump r(1)`: an element of an array of records | 117 to 130 | 13 | 52 |
| `For Each` over a Double array, each element | 65 to 78 | 26 | |
| copying 10,000 Variants (µs) | 59 to 68 | 27 | |
| `Rnd` | 78 to 91 | 13 | |

These procedures now run without a frame ([JIT_SPEED.md](JIT_SPEED.md), step 3). Procedures with Strings, objects or Variants, and those
that write to an array in a loop, still get one.

## Linux, December 23: records as arguments, and single calls

After the Windows run below, the largest gaps were worked on. The cloud container, JIT, 4312513567c1 against the new code, taken in turns.
Not yet timed on Windows, where memory allocations cost about twice as much and the gains should be larger.

- **RecordBuffer**: 5.6 to 0.70 ms. The other 24 workloads are level (within 20%, the noise of that machine), with the same checksums.
- **Single calls**, ns (CallTimes.bas, median of three processes; one step of `Timer` is 13 ns):

| | Before | Now |
| --- | ---: | ---: |
| an element of an array of records, passed to a procedure | 1,107 | 130 |
| `Sw l(1), l(2)`: two array elements ByRef | 495 | 130 |
| `Format(x, "0.00")` | 1,458 | 130 |
| `Format(d, "yyyy-mm-dd")` | 2,695 | 885 |
| `"abc" Like "a*c"` | 430 | 39 |
| `CDbl("12.5")` | 234 | 26 |
| `Val("12.5")` | 208 | 26 |
| `OneV(a, 1)`: a Double array as Variant | 287 | 143 |
| a ParamArray call with three numbers | 729 | 365 |
| `q = RetArr(i)`: a function that returns an array | 664 | 534 |
| `IIf` | 104 | 52 |
| `DatePart` | 221 | 117 |

The JIT's own share of FileLines is under 1 ms on Linux; the rest on Windows is the first open of the new file (see below). Dict on
Windows uses Microsoft's Dictionary, so both engines spend their time in the COM call, which this work leaves alone.

## Windows, December 23: b9f6845d4, record buffers and single calls again

GOVERT-OMEN with 22 to 30% other load, against 4312513567c1 in the same quarter of an hour, three rounds each in turn. The PC was slower
than in the morning: the old version's single calls took about 1.3 times as long. So compare within a table, not with the section below.
Excel ran once, before the rounds; its second run was stopped by a dialog at its start. All checksums agree.

**RecordBuffer (5,000 elements) takes 1.45 ms on the JIT instead of 12.7**, nearly nine times faster. Excel took 1.24 ms, so it is now
close, still slightly behind. VM3 is unchanged (17.5 and 20.1).

**No other workload changed clearly**: single rounds of one version differ by up to two times. The JIT is ahead of Excel in 22 of 25
workloads. Behind, besides RecordBuffer, are FileLines (15.2 ms, Excel 5.1) and Dict (13.6, Excel 12.5).

**Single calls** (CallTimes.bas, median of four processes, ns; Excel's figures are the morning's, on a quieter PC, which favors Excel):

| | Excel | 4312513 | b9f6845d4 |
| --- | ---: | ---: | ---: |
| `Format(d, "yyyy-mm-dd")` | 768 | 10,200 | 2,270 |
| `Format(x, "0.00")` | 638 | 5,180 | 352 |
| an element of an array of records, passed to a procedure | 52 | 2,970 | 319 |
| `Sw l(1), l(2)`: two array elements ByRef | 39 | 1,740 | 228 |
| `"abc" Like "a*c"` | 39 | 1,100 | 78 |
| `CDbl("12.5")` | 65 | 658 | 39 |
| `Val("12.5")` | 104 | 599 | 33 |
| a ParamArray call with three numbers | 300 | 1,920 | 1,010 |
| `OneV(a, 1)`: a Double array as Variant | 91 | 801 | 430 |
| `OneV(v)` | 78 | 514 | 163 |
| `CStr(i)` | 78 | 482 | 202 |
| `DatePart` | 1,580 | 749 | 339 |
| `IIf` | 130 | 241 | 85 |

Of 49 kinds with a measurable Excel time, 20 are ahead or level (within 10%), in spite of the slower PC.
The widest gaps left: `For Each` over a Double array (9 times Excel's time), an array element of records or `Long` passed ByRef (6 each),
`OneV(a, 1)` (5), a function that returns an array (4) and `Rnd` (4).

**Possibly slower**: copying an array of 1,000 Strings (101 to 158 µs) and of 10,000 Variants (122 to 180). An earlier set on the same day,
with 34 to 74% other load, shows the same direction (132 to 152 and 155 to 199). Variants still copy faster than in Excel (266).

[CalcVBA TSV](../../conformance/perf/vba-bench/windows-20261223-b9f6845d4.tsv), [Excel TSV](../../conformance/perf/vba-bench/excel-20261223c.tsv),
[call times](../../conformance/perf/vba-bench/windows-calltimes-20261223b.txt). The TSV and the call times hold both versions.

## Windows, December 23: 4312513567c1, and what single calls cost

Median of three rounds, Excel 16.0.20625 before and after them, on GOVERT-OMEN with 17 to 22% other load. The test program was built on
Linux for the MSVC target. All checksums agree. **The JIT is faster than Excel in 22 of 25 workloads**, by 1.4 to 26 times, and 123 times in
LateClassCalls. Against e6597205e, timed in the same quarter of an hour, no workload changed clearly; Recursion varied between 0.12 and
0.24 ms from round to round.

**Setup is nearly halved**: 21.5 ms instead of 39, over all workloads, now that the sources are read before the clock starts.

Slower than Excel, ms:

| | Excel | VM3 | JIT |
| --- | ---: | ---: | ---: |
| RecordBuffer, 5,000 elements (new) | 0.62 | 16.9 | 10.4 |
| FileLines, 1,000 lines | 3.98 | 13.3 | 13.8 |
| Dict | 7.67 | 9.98 | 10.6 |

**Single calls** (CallTimes.bas: Excel three times in one session, CalcVBA in five processes, medians in ns; one step of `Timer` is 13 ns
in these figures). Of 49 kinds with a measurable Excel time, the JIT is ahead or level (within 10%) in 19. The largest gaps:

| | Excel | JIT |
| --- | ---: | ---: |
| an element of an array of records, passed to a procedure | 52 | 2,450 |
| `Sw l(1), l(2)`: two array elements ByRef | 39 | 1,160 |
| `"abc" Like "a*c"` | 39 | 850 |
| `Format(d, "yyyy-mm-dd")` | 768 | 7,850 |
| `Format(x, "0.00")` | 638 | 3,910 |
| `CDbl("12.5")` | 65 | 495 |
| `For Each` over a Double array, each element | 26 | 169 |
| `OneV(a, 1)`: a Double array as Variant | 91 | 573 |
| a ParamArray call with three numbers | 300 | 1,740 |
| `CStr(i)` | 78 | 338 |
| `q = RetArr(i)`: a function that returns an array | 326 | 1,370 |
| `Val("12.5")` | 104 | 430 |

Ahead of Excel: `DateAdd`, `Hour`, `DateDiff` and `DatePart` (2.4 to 3.7 times), `Weekday`, copying 10,000 Variants (88 µs against 266), Optional
arguments. Excel's time for `s = i \ 0` under On Error Resume Next read as 0 in all three runs, which cannot be the cost of an error;
that row is not compared (JIT: 1,040).

[CalcVBA TSV](../../conformance/perf/vba-bench/windows-20261223-431251356.tsv), [Excel TSV](../../conformance/perf/vba-bench/excel-20261223b.tsv),
call times of [Excel](../../conformance/perf/vba-bench/excel-calltimes-20261223.txt) and [CalcVBA](../../conformance/perf/vba-bench/windows-calltimes-20261223.txt).

## December 23: large procedures, and arrays inside records

**Large procedures.** Over the macros of 406 real projects the wait for the JIT's compiler has a median of 2.6 ms for each run of a
macro; 95% wait under 8 ms and 99% under 20. The largest procedures take 100 to 600 ms, 87% of it to assign registers. A procedure with
30,000 instructions and values or more now starts on code from Cranelift's quick register allocator, while another thread makes the
optimized code (`code/large.rs`). The quick code compiles in about a fifth of the time and runs 1.6 times slower on average. First
calls on Linux: VBA-JSON's `ConvertToJson` 62 to 27 ms, an array library's collection 81 to 32, RIFF's `RiffOpen` 74 to 40.

**Copies.** An element of an array in a record in an array (`a(i).V(j)`), the bounds of such an array, a class's own array passed ByRef
and `With` on a record copied the whole array or record for each access. They now reach the storage through a reference. With 20,000
elements, in µs for each access:

| Access | Before, VM3 | Before, JIT | Now, both |
| --- | ---: | ---: | ---: |
| `UBound(r.V)` | 365 | 365 | 0.3 |
| `a(1).V(i And 7)` read | 336 | 319 | 0.3 to 0.7 |
| `a(1).V(i And 7) = i` | 1,121 | 1,160 | 0.3 to 0.7 |
| `a(1).N = "ab"`, then `Len` | 0.3 | 1,617 | 0.3 |
| `Take mV`, a class's own array | 3,000 | 3,000 | 0.7 |

The survey runs every macro of VBA-Regex in 5.8 s on VM3 (8.5 before) and 8.2 on the JIT (40.6 before, when some patterns were five to
seven times slower than on VM3). An element of an array that has no bounds yet now raises error 9 there, as elsewhere; it was 13.

**Hosts.** `calcvba-host`, which DNA Calc and this benchmark use, has this too. The workload RecordBuffer, a growing buffer in a
record, takes 34 ms there for 20,000 elements on VM3 and 31 on the JIT; it took about 9 s when the host still copied. The host's typed
entries for worksheet functions and events cannot run references, so a project that uses them runs everything through the Variant entry
(`REFERENCE_TYPED`), as a project with `End` does.

## Windows, December 23: from a fresh project through its first call

e6597205e on GOVERT-OMEN. A fresh project through its first call is about 27% quicker on the JIT (ArrayScan 51.8 to 37.8 ms, Dict 79.0
to 57.4). Preparation takes 2 ms instead of 9 and loading 31 to 34 instead of 39 to 44. Loading is now 60 to 90% of the time, but the
benchmark wrote its sources just before, so it probably contains the wait for a first open described below; the benchmark now reads them
once before its clock starts. The JIT is ahead of VM3 on the first call in four workloads, level in ArrayScan and behind in Coll and
Dict; over six calls it is behind only in Dict (108 ms against 103).

`Print #` of 1,000 lines takes 2.06 ms (VM3) and 1.55 (JIT) instead of 3.39, Excel 1.30; of 10,000 lines 15.2 and 14.6 instead of 22.9,
Excel 9.5. The first open after writing still takes 9 to 11 ms, Excel 0.7 to 0.8.

## Linux, December 23: errors, arrays and records

Nanoseconds in the JIT for one of each, in a cloud container whose timings vary by 15%. The
version before is 128c841.

| | before | after |
| --- | ---: | ---: |
| `Year(d)` in a large procedure with `On Error Resume Next` | 625 | 98 |
| the same in a small procedure | 85 | 85 |
| `v = Array(1, 2, 3)` | 1,350 | 220 |
| `v = Split("a,b,c", ",")` | 2,010 | 400 |
| `s = Join(v, ",")` | 1,090 | 170 |
| two fields of a record: `p.x = p.x + 1` and one more | 164 | 6 |
| passing a record to a procedure that changes four fields | 720 | 65 |
| passing an element of an array of records | 2,540 | 1,450 |
| copying an array of 10,000 Doubles | 138,000 | 6,800 |
| copying an array of 1,000 Strings | 64,000 | 44,000 |
| copying an array of 10,000 Variants | 195,000 | 72,000 |

The slowest kinds that remain are `Format` (1,500 to 3,000), an element of an array of records
passed ByRef, `ParamArray` (750), a function that returns an array (680) and array elements passed
ByRef (250 each). Excel has not timed these.

## Linux, December 23: from a fresh project through its first call

Milliseconds to load the benchmark project, prepare it and run one call with size 2, the best of five fresh processes, in a cloud
container with 4 cores. "Before" is 34be4bbac, "after" is 359e80316. Times here vary by about 15%.

| Workload | VM3 before | VM3 after | JIT before | JIT after |
| --- | ---: | ---: | ---: | ---: |
| LoopLong | 16.1 | 9.8 | 22.9 | 11.0 |
| StrFuncs | 18.7 | 10.2 | 24.0 | 17.1 |
| ArraySort | 15.9 | 9.5 | 27.7 | 15.9 |
| Coll | 14.0 | 12.1 | 28.5 | 16.3 |
| Dict | 17.6 | 11.6 | 42.5 | 28.1 |
| UdtArray | 19.8 | 13.4 | 32.2 | 18.2 |
| ClassCalls | 15.5 | 10.3 | 25.4 | 15.4 |
| FileLines | 17.6 | 11.5 | 23.7 | 19.7 |
| Recursion | 19.1 | 9.9 | 25.9 | 15.6 |
| VariantMix | 15.8 | 10.8 | 22.5 | 15.8 |
| Amort | 15.0 | 8.9 | 29.1 | 17.4 |
| SampleInvoices | 14.9 | 10.9 | 28.3 | 16.0 |
| MatrixMultiply | 14.5 | 10.4 | 28.6 | 19.4 |
| CharScan | 21.1 | 11.0 | 23.4 | 17.0 |

- Loading takes about 10 ms instead of 14, on both engines: walks through the syntax tree skip the branches that cannot hold what
  they look for.
- The JIT prepares in about 2 ms instead of 7 to 8. It compiles nothing before the first call, not even the numbers-only form of a
  procedure. The first call compiles that procedure and those it reaches, on up to eight threads.
- VM3 is still the quicker engine for a macro that runs once and does little: by 1 to 9 ms, and 17 for Dict. Nearly all of that is
  Cranelift's compile time, about 60 to 75 µs for each IR instruction. Starting in VM3 (step 6 of the [plan](JIT_SPEED.md)) would
  remove it. Windows has not timed this version yet.
- Repeated calls are as quick as before, and all 24 checksums are the same.
- FileLines with 20,000 lines runs 11% fewer instructions, because `Print #` writes plain text without the general conversion.

## Windows, December 23: the first open of a file just written

[FileSteps.bas](../../conformance/perf/vba-bench/FileSteps.bas) times each step of FileLines. Most of the gap to Excel is one step:
the first `Open For Input` after writing the file takes 16 to 18 ms at 1,000 lines, and 0.9 in Excel. `Print #` takes 4.1 (VM3) and
3.4 ms (JIT) against 1.5 at 1,000 lines, and 39 and 23 against 11 at 10,000. The other steps are level.

[FileOpen.ps1](../../conformance/perf/vba-bench/FileOpen.ps1) opens a file it has just written from PowerShell, and the same wait
appears there: about 2 ms up to 5,000 bytes, 13 to 16 at 13,900 and 25 to 31 at 139,000. The share mode and the size of the writes
make no difference, and opening the file again takes about 0.4 ms. A virus scan of the changed file is the likely cause, but that is
not proven, and we don't know why Excel does not have the wait. CalcVBA's open stays as it is.

## Windows, December 23: FileLines after files stay open

CalcVBA 34be4bbac keeps a file open until Close. On GOVERT-OMEN that did not make FileLines quicker: the JIT's three rounds have
medians of 15.5, 14.9 and 15.5 ms, against 12.1, 14.1 and 21.1 at ae84e7435 earlier that night; Excel's two rounds have 5.3 and 6.1. The
checksums are equal. The PC was 41 to 47% busy with other programs, so small differences mean nothing.

The same program with other numbers of lines, in milliseconds (Excel one round, CalcVBA two):

| Lines | Excel | VM3 | JIT |
| ---: | ---: | ---: | ---: |
| 10 | 2.6 | 4.2, 4.2 | 3.8, 4.1 |
| 1,000 | 3.4 | 17.7, 16.3 | 18.1, 16.0 |
| 10,000 | 15.8 | 44.1, 35.3 | 39.2, 34.6 |

From 10 to 1,000 lines CalcVBA takes 12 to 14 ms more and Excel 1; from 1,000 to 10,000 lines 19 to 26 ms more and Excel 12. So most of
the gap comes with the first thousand lines, about 12,000 bytes, and neither the opening nor a fixed price per line explains it. What
happens there is in the section above this one. Every round is in the
[TSV](../../conformance/perf/vba-bench/windows-20261223-34be4bbac-filelines.tsv).

## Windows, December 23: the JIT is faster than Excel in 22 of 24 workloads

64-bit Excel 16.0.20625 and release CalcVBA ae84e7435 ran on GOVERT-OMEN (AMD Ryzen 7 4800H) between 03:13 and 03:16: Excel,
CalcVBA three times, Excel again. Every round is five calls after a warm-up and gives their median. The table has Excel's quicker
round and the middle one of CalcVBA's three. All 24 checksums are Excel's to the last bit, on both engines, LoopDouble included.
Before each round the PC was 14 to 39% busy: a history archive ran at idle priority, and no build or other DNA Calc did. The
slowest round of a workload took up to about twice as long as its quickest, so read a ratio near 1 as level.

| Workload | Size | Excel ms | VM3 ms | JIT ms | Excel / JIT | JIT ms, December 18 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| LoopLong | 500,000 | 7.657 | 34.072 | 1.898 | 4.03 | 211.6 |
| LoopDouble | 300,000 | 8.624 | 65.910 | 3.209 | 2.69 | 475.7 |
| StrBuild | 20,000 | 11.313 | 11.989 | 5.294 | 2.14 | 69.3 |
| StrFuncs | 20,000 | 31.788 | 30.950 | 15.210 | 2.09 | 151.3 |
| ArrayScan | 20,000 | 0.659 | 2.928 | 0.180 | 3.67 | 25.9 |
| ArraySort | 4,096 | 2.793 | 16.446 | 1.006 | 2.78 | 142.0 |
| Coll | 5,000 | 34.085 | 5.342 | 2.968 | 11.48 | 24.0 |
| Dict | 2,000 | 10.231 | 10.437 | 10.326 | 0.99 | 18.0 |
| UdtArray | 50,000 | 3.803 | 14.492 | 1.701 | 2.24 | 239.8 |
| ClassCalls | 50,000 | 6.409 | 24.291 | 0.646 | 9.92 | 179.3 |
| LateClassCalls | 50,000 | 102.556 | 25.603 | 0.550 | 186.33 | 212.1 |
| WorksheetSum | 5,000 | 19.188 | 7.995 | 5.682 | 3.38 | 11.2 |
| FileLines | 1,000 | 4.514 | 14.625 | 14.149 | 0.32 | 24.3 |
| Recursion | 21 | 1.811 | 10.980 | 0.116 | 15.63 | 51.9 |
| VariantMix | 100,000 | 28.675 | 32.514 | 10.646 | 2.69 | 363.4 |
| Amort | 2,000 | 48.352 | 36.003 | 15.525 | 3.11 | 104.2 |
| SampleInvoices | 20,000 | 3.333 | 31.300 | 0.540 | 6.17 | 140.9 |
| SampleLoads | 20,000 | 3.460 | 25.940 | 0.475 | 7.28 | 133.9 |
| ModuleState | 100,000 | 9.302 | 38.217 | 1.073 | 8.67 | — |
| MatrixMultiply | 60 | 6.863 | 136.075 | 2.918 | 2.35 | — |
| VariantGrid | 10,000 | 26.618 | 72.641 | 9.084 | 2.93 | — |
| SelectCases | 200,000 | 9.455 | 42.044 | 1.188 | 7.96 | — |
| ErrorResume | 20,000 | 5.202 | 8.049 | 3.376 | 1.54 | — |
| CharScan | 5,000 | 46.070 | 114.422 | 1.594 | 28.91 | — |
| RangeBlock | 2,000 | 4.578 | — | — | — | — |
| RangeCells | 2,000 | 132.569 | — | — | — | — |
| UdfRecalculate | 10,000 | 72.585 | — | — | — | — |

- FileLines is the one workload still slower than in Excel, by three to five times.
- Dict is level: two of the JIT's three rounds were as quick as Excel, one slower.
- These figures leave out CalcVBA's preparation before the first call (`setup_ms` in the TSV) and Excel's own compile.
- RangeBlock, RangeCells and UdfRecalculate need a sheet, so only Excel ran them.

The [Excel TSV](../../conformance/perf/vba-bench/excel-20261223.tsv) and
[CalcVBA TSV](../../conformance/perf/vba-bench/windows-20261223-ae84e7435.tsv) keep every run. BenchExcel.bas now knows the six newest
workloads too.

## Linux, December 22, evening: cheaper calls, text elements, `ReDim Preserve`, dates, files, Variants

0ac89402d against the same code with the third batch, JIT, ms: the best of four rounds taken in
turns in the same cloud container (differences under 10% mean nothing). Windows and Excel have not
been timed again.

| Workload | Before | After | Before / after |
| --- | ---: | ---: | ---: |
| Dict | 21.3 | 10.6 | 2.0× |
| VariantMix | 10.6 | 5.3 | 2.0× |
| FileLines | 1.78 | 1.21 | 1.5× |
| Amort | 16.1 | 12.0 | 1.3× |
| ArraySort | 1.17 | 0.91 | 1.3× |
| Coll | 1.87 | 1.54 | 1.2× |

The other programs are within about 10%. Dict is CalcVBA's own Dictionary class, which Windows does
not use; its gain is that of any class that keeps texts and Variants in its own arrays and grows
them.

## Linux, December 22: after the first parts of steps 1, 3, 4, 5 and 7

[JIT_SPEED.md](JIT_SPEED.md) says what each step does. One cloud container (4 virtual CPUs), JIT
before at the start of the campaign and now at b51f375, median of five calls. The figures for now are
the median of three rounds, those for before are one round. The last six programs are new.

| Workload | Size | VM3 now ms | JIT before ms | JIT now ms | JIT now / before |
| --- | ---: | ---: | ---: | ---: | ---: |
| LoopLong | 500,000 | 19.72 | 1.74 | 1.71 | 0.98× |
| LoopDouble | 300,000 | 27.49 | 29.16 | 1.41 | 0.05× |
| StrBuild | 20,000 | 8.36 | 9.89 | 1.50 | 0.15× |
| StrFuncs | 20,000 | 14.80 | 15.47 | 7.74 | 0.50× |
| ArrayScan | 20,000 | 1.29 | 0.38 | 0.12 | 0.31× |
| ArraySort | 4,096 | 8.04 | 1.58 | 0.95 | 0.60× |
| Coll | 5,000 | 2.46 | 1.88 | 1.54 | 0.82× |
| Dict | 2,000 | 52.55 | 60.72 | 16.44 | 0.27× |
| UdtArray | 50,000 | 6.34 | 2.50 | 0.79 | 0.32× |
| ClassCalls | 50,000 | 13.14 | 12.04 | 0.32 | 0.03× |
| LateClassCalls | 50,000 | 13.13 | 12.29 | 0.41 | 0.03× |
| WorksheetSum | 5,000 | 2.61 | 2.29 | 1.63 | 0.71× |
| FileLines | 1,000 | 1.49 | 3.18 | 1.27 | 0.40× |
| Recursion | 21 | 7.11 | 3.70 | 0.10 | 0.03× |
| VariantMix | 100,000 | 22.20 | 12.42 | 8.35 | 0.67× |
| Amort | 2,000 | 23.68 | 18.25 | 12.86 | 0.70× |
| SampleInvoices | 20,000 | 15.11 | 9.70 | 0.27 | 0.03× |
| SampleLoads | 20,000 | 17.38 | 10.27 | 0.26 | 0.03× |
| ModuleState | 100,000 | 20.81 | 8.60 | 0.64 | 0.07× |
| MatrixMultiply | 60 | 50.10 | 42.20 | 0.92 | 0.02× |
| VariantGrid | 10,000 | 34.57 | 8,774 | 4.63 | 0.001× |
| SelectCases | 200,000 | 23.51 | 7.90 | 0.85 | 0.11× |
| ErrorResume | 20,000 | 3.00 | 1.09 | 1.06 | 0.98× |
| CharScan | 5,000 | 46.68 | 14.50 | 1.04 | 0.07× |

Both engines return the same checksum bits on every workload, and the first 18 still return the
ones they did. VariantGrid was slow in both engines because `UBound` copied the array. Dict is
CalcVBA's own Dictionary class, written in VBA and used where Windows has none to offer. Windows
and Excel have not been timed again. The arithmetic here is ordinary binary64; the next section has
it with Excel's precision.

Link-time optimisation (`lto = "thin"`) made no difference to these figures.

## Linux, December 22: Double expressions with Excel's precision

2e7821d03 against the same code with dc-tey4.12, dc-ocdkd and dc-3xpyp: ms, the best of 15 to 25 warm
runs taken in turns on a busy AMD EPYC machine. LoopDouble now returns Excel's `40981B23AA82125B` on
both engines. The other checksums are unchanged.

| Workload | VM3 before | VM3 after | JIT before | JIT after |
| --- | ---: | ---: | ---: | ---: |
| LoopDouble | 76.9 | 80.9 | 4.3 | 18.5 |
| Amort | 62.2 | 60.0 | 31.8 | 30.6 |
| SampleInvoices | 39.9 | 30.8 | 0.7 | 3.3 |
| SampleLoads | 43.6 | 36.6 | 0.7 | 2.6 |
| VariantMix | 54.4 | 69.6 | 23.8 | 22.2 |
| UdtArray | 16.2 | 19.9 | 1.7 | 3.2 |
| ClassCalls | 30.6 | 36.3 | 0.6 | 1.1 |
| LateClassCalls | 33.8 | 38.7 | 0.8 | 1.1 |

Taken again in turns on the same day, VM3 against 2e7821d03: LoopDouble 73.9 (71.7 before), Amort 57.2
(59.2), SampleInvoices 32.7 (38.2), SampleLoads 33.4 (41.9), VariantMix 61.2 (59.3), UdtArray 18.4 (16.2),
ClassCalls 37.3 (32.5), LateClassCalls 38.1 (33.6). The machine's own noise is about 10%, so of the
slower ones only the two class workloads stand out.

That JIT calls one helper for each expression. At f684ce8 it emits them inline (step 2 of
[JIT_SPEED.md](JIT_SPEED.md)). One cloud container, runs of both taken in turns, the best of three
rounds; the first column is the table above this section, before Excel's precision, on the same kind
of container:

| Workload | Rounded to 53 bits | Helper | Inline |
| --- | ---: | ---: | ---: |
| LoopDouble | 1.41 | 6.80 | 2.42 |
| MatrixMultiply | 0.92 | 3.01 | 1.70 |
| ModuleState | 0.64 | 1.70 | 0.89 |
| SelectCases | 0.85 | 1.29 | 0.96 |
| UdtArray | 0.79 | 1.23 | 0.80 |
| SampleInvoices | 0.27 | 1.07 | 0.41 |
| SampleLoads | 0.26 | 0.91 | 0.30 |
| ClassCalls | 0.32 | 0.46 | 0.38 |
| LateClassCalls | 0.41 | 0.50 | 0.43 |

The other workloads are unchanged, and so is every checksum.

## Linux, December 22: the JIT before and after inline code

The JIT now emits integer code, array and record access and direct calls itself (`dc-m2csy`,
`dc-467vw`; [how](../ARCHITECTURE.md#jit-code)). Its median is at or below VM3's on all 18
standalone workloads. StrBuild and FileLines are ties: copying strings and file access take
their time on both engines.

| Workload | Size | VM3 ms | JIT before ms | JIT now ms | JIT now / VM3 |
| --- | ---: | ---: | ---: | ---: | ---: |
| LoopLong | 500,000 | 84.059 | 237.625 | 2.741 | 0.03× |
| LoopDouble | 300,000 | 67.740 | 374.289 | 43.486 | 0.64× |
| StrBuild | 20,000 | 19.881 | 103.813 | 19.711 | 0.99× |
| StrFuncs | 20,000 | 31.325 | 97.947 | 26.910 | 0.86× |
| ArrayScan | 20,000 | 4.932 | 23.140 | 0.644 | 0.13× |
| ArraySort | 4,096 | 18.388 | 99.167 | 2.552 | 0.14× |
| Coll | 5,000 | 5.739 | 15.914 | 4.984 | 0.87× |
| Dict | 2,000 | 108.110 | 395.580 | 101.528 | 0.94× |
| UdtArray | 50,000 | 14.750 | 165.357 | 3.872 | 0.26× |
| ClassCalls | 50,000 | 25.979 | 123.100 | 21.325 | 0.82× |
| LateClassCalls | 50,000 | 25.929 | 137.065 | 22.446 | 0.87× |
| WorksheetSum | 5,000 | 4.883 | 7.735 | 3.618 | 0.74× |
| FileLines | 1,000 | 5.257 | 6.693 | 5.186 | 0.99× |
| Recursion | 21 | 11.963 | 41.725 | 6.084 | 0.51× |
| VariantMix | 100,000 | 48.257 | 273.163 | 19.144 | 0.40× |
| Amort | 2,000 | 48.298 | 84.977 | 36.337 | 0.75× |
| SampleInvoices | 20,000 | 30.514 | 93.946 | 14.585 | 0.48× |
| SampleLoads | 20,000 | 37.349 | 104.475 | 16.325 | 0.44× |

Every configuration returned the same checksum bits on every workload. Preparing the benchmark
project takes 16-28 ms for VM3, 23-37 ms for the JIT now and 465-683 ms before. A procedure's
machine code is generated by its first call, which the warm-up call includes and these figures do
not. A workload of a few milliseconds that runs once is therefore still quicker on VM3.

Before is `8d7cbc16d`, after is `84d33b613`; both ran on dna-koderbot (Intel Core Processor,
Haswell, no TSX, 16 virtual CPUs). The configurations took turns for five rounds of five runs
each, because other work shared the machine (load 12 to 30): each figure is the median of 25
runs. The [TSV](../../conformance/perf/vba-bench/linux-koderbot-20261222.tsv) keeps all of
them.

Windows has been timed only at `daf74a3f4`, an earlier step without the in-place record elements,
the direct entry into class members and Collections, or the threaded preparation
([TSV](../../conformance/perf/vba-bench/windows-20261222-daf74a3f4.tsv), GOVERT-OMEN). There the
JIT was ahead of VM3 on LoopLong (2.2 ms against 61.1), ArrayScan, ArraySort and Recursion, and
behind on the other 14. The run at the top of this page has the finished work.

## Windows, December 18

64-bit Excel 16.0.20625 and release CalcVBA 068a791e7 ran on GOVERT-OMEN (AMD Ryzen 7
4800H) one after the other, with nothing else building. The method is the one described under
[Reproduce](#reproduce): Excel timed each workload inside VBA on a private desktop; CalcVBA timed
bound procedure calls; each figure is the median of five calls after a warm-up.

| Workload | Size | Excel ms | VM3 ms (ratio) | JIT ms (ratio) | JIT / VM3 | Checksum vs. Excel |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| LoopLong | 500,000 | 10.976 | 74.055 (6.75×) | 211.615 (19.28×) | 2.86× | exact |
| LoopDouble | 300,000 | 11.296 | 75.210 (6.66×) | 475.692 (42.11×) | 6.32× | 9 ULP |
| StrBuild | 20,000 | 11.232 | 15.372 (1.37×) | 69.312 (6.17×) | 4.51× | exact |
| StrFuncs | 20,000 | 26.288 | 47.422 (1.80×) | 151.339 (5.76×) | 3.19× | exact |
| ArrayScan | 20,000 | 0.713 | 4.181 (5.87×) | 25.890 (36.32×) | 6.19× | exact |
| ArraySort | 4,096 | 2.856 | 19.437 (6.81×) | 142.005 (49.72×) | 7.31× | exact |
| Coll | 5,000 | 32.386 | 7.038 (0.22×) | 23.958 (0.74×) | 3.40× | exact |
| Dict | 2,000 | 9.919 | 11.679 (1.18×) | 17.997 (1.81×) | 1.54× | exact |
| UdtArray | 50,000 | 4.098 | 16.919 (4.13×) | 239.811 (58.52×) | 14.17× | exact |
| ClassCalls | 50,000 | 5.419 | 26.085 (4.81×) | 179.272 (33.08×) | 6.87× | exact |
| LateClassCalls | 50,000 | 97.197 | 28.590 (0.29×) | 212.119 (2.18×) | 7.42× | exact |
| WorksheetSum | 5,000 | 15.168 | 6.513 (0.43×) | 11.241 (0.74×) | 1.73× | exact |
| FileLines | 1,000 | 4.377 | 20.517 (4.69×) | 24.350 (5.56×) | 1.19× | exact |
| Recursion | 21 | 2.076 | 11.435 (5.51×) | 51.936 (25.02×) | 4.54× | exact |
| VariantMix | 100,000 | 27.518 | 55.698 (2.02×) | 363.435 (13.21×) | 6.53× | exact |
| Amort | 2,000 | 41.549 | 50.107 (1.21×) | 104.179 (2.51×) | 2.08× | exact |
| SampleInvoices | 20,000 | 4.317 | 32.506 (7.53×) | 140.881 (32.63×) | 4.33× | exact |
| SampleLoads | 20,000 | 5.125 | 36.465 (7.11×) | 133.922 (26.13×) | 3.67× | exact |
| RangeBlock | 2,000 | 5.114 | — | — | — | — |
| RangeCells | 2,000 | 129.021 | — | — | — | — |
| UdfRecalculate | 10,000 | 54.585 | — | — | — | — |

All 18 standalone workloads finished on both engines, and 17 return Excel's exact checksum.
The [Excel TSV](../../conformance/perf/vba-bench/excel-20261218.tsv) and
[CalcVBA TSV](../../conformance/perf/vba-bench/windows-20261218.tsv) keep every run.

- **VM3 is now within 7.6× of Excel on every workload**, and faster than Excel on Coll,
  LateClassCalls and WorksheetSum. On November 22, on this machine, it was up to 183× slower
  (LoopLong 2,707 ms, now 74 ms; ArrayScan 181 ms, now 4.2 ms).
- **The JIT is slower than VM3 on all 18 workloads**: 1.2× on FileLines, 14× on UdtArray. Its
  five runs are steady (LoopLong 205-227 ms), and its preparation takes longer too (LoopLong 291
  ms against 70 ms). The firehorse Linux run on November 23 found the same order. DNA Calc
  tries the JIT first when a load names no engine (`calc-vba` `load_module_in`), so a
  workbook gets the slower engine by default.
- **Spreadsheet-host workloads.** RangeBlock, RangeCells and UdfRecalculate have Excel timings
  only. They still need a CalcVBA run through DNA Calc's spreadsheet host.

### LoopDouble: Excel's x87 intermediates

`acc = acc + Sqr(x) / (1# + x)` gave `40981B23AA82125B` in Excel and `40981B23AA821252` in
CalcVBA. Excel evaluates the right-hand side in x87 extended precision (64-bit significand) and
rounds to Double only when it stores `acc`. A reference sum done that way gives `…125B`
exactly. The same sum in Double arithmetic gives `…1252`, which CalcVBA gave until December 22
(dc-tey4.12).

### `Scale` is refused as a variable name

On November 23, `SampleLoads` was added with `Dim i As Long, scale As Long`. Excel refuses
the module with "Compile error: Syntax error" on that line, and CalcVBA accepts it. The
variable is now `factor`. Excel timed the renamed module. The CalcVBA binary above was built
before the rename, with `scale`, and the computation is the same.

## Windows and Linux, November 22

The 2026-11-22 run compares 64-bit Excel 16.0.20527.20196 and release
CalcVBA on GOVERT-OMEN (AMD Ryzen 7 4800H). The 19 workloads and their sizes
are in [cases.tsv](../../conformance/perf/vba-bench/cases.tsv). Excel compiled
the authored modules via VBE Debug → Compile in a private desktop session.
It timed each workload inside VBA using `QueryPerformanceCounter`. CalcVBA
prepared one project session per workload and timed bound procedure calls on
the owning thread. Each result is the median of five calls after a warm-up.
The timers exclude project preparation and the checksum comparison.

Every workload returns a `Double` checksum. The runners retain its IEEE 754
bits, verify that the warm-up and all five samples agree, and record the five
individual timings. The last three workloads need a spreadsheet host and cover
block and cell-by-cell range writes and reads and Excel recalculation of a VBA
UDF over 10,000 cells. `WorksheetSum` calls the real `WorksheetFunction.Sum`
in Excel and dispatches to a minimal two-argument `Sum` host in standalone
CalcVBA. Its ratios include different host services.

The current set also includes `SampleInvoices` and `SampleLoads`. Both runners
import the checked-in sample modules directly and supply the same deterministic
inputs. The November 22 tables predate these two workloads.
[BusinessCalc](../../examples/reflection_wrapper/business_calc/BusinessCalc.bas) ·
[EngineeringMath](../../examples/reflection_wrapper/engineering_math/EngineeringMath.bas)

## Reproduce

Run these commands from the repository root. Pass a new scratch directory to
each runner.

```powershell
./conformance/perf/vba-bench/run-excel.ps1 -RunDirectory temp/bench-excel `
    -PrivateDesktopScript ../DnaCalc-win/tools/excel-session/on-private-desktop.ps1
cargo test --release -p calcvba-differential --test it --no-run
python conformance/perf/vba-bench/run-calc.py <release-test-executable> temp/bench-calcvba
```

The CalcVBA runner works on Windows and Linux. Use `--only ArraySort --size
200000` or `--only Dict --size 100000` to replay the original sizes from the
[November 20 run](../../conformance/perf/vba-bench/calcvba-20261120.txt).
`--backend vm3` or `--backend jit` selects one engine. The Excel equivalents are
`-Only ArraySort -Size 200000` and `-Only Dict -Size 100000`. Run the timing jobs
in sequence and keep other work off the measurement machine where possible.

## Windows

| Workload | Size | Excel ms | VM3 ms (ratio) | JIT ms (ratio) | Checksum vs. Excel |
| --- | ---: | ---: | ---: | ---: | --- |
| LoopLong | 500,000 | 14.806 | 2,707.310 (182.86×) | 345.621 (23.34×) | exact |
| LoopDouble | 300,000 | 20.172 | 1,680.505 (83.31×) | 555.535 (27.54×) | 9 ULP |
| StrBuild | 20,000 | 17.712 | 389.213 (21.97×) | 205.680 (11.61×) | exact |
| StrFuncs | 20,000 | 44.475 | 551.166 (12.39×) | 321.560 (7.23×) | exact |
| ArrayScan | 20,000 | 0.985 | 180.531 (183.35×) | 36.603 (37.18×) | exact |
| ArraySort | 4,096 | 3.683 | 443.580 (120.44×) | 146.538 (39.79×) | exact |
| Coll | 5,000 | 40.274 | 192.843 (4.79×) | 117.513 (2.92×) | exact |
| Dict | 2,000 | 12.379 | 53.188 (4.30×) | 26.266 (2.12×) | exact |
| UdtArray | 50,000 | 6.402 | 747.014 (116.68×) | 313.633 (48.99×) | exact |
| ClassCalls | 50,000 | 8.325 | 543.642 (65.30×) | 273.330 (32.83×) | exact |
| LateClassCalls | 50,000 | 137.489 | 598.507 (4.35×) | 267.415 (1.94×) | exact |
| WorksheetSum | 5,000 | 27.170 | 22.956 (0.84×) | 8.616 (0.32×) | exact |
| FileLines | 1,000 | 4.804 | 48.853 (10.17×) | 38.267 (7.96×) | exact |
| Recursion | 21 | 3.066 | 171.392 (55.89×) | 131.419 (42.86×) | exact |
| VariantMix | 100,000 | 36.162 | 1,031.419 (28.52×) | 683.688 (18.91×) | exact |
| Amort | 2,000 | 56.851 | 231.603 (4.07×) | 207.073 (3.64×) | exact |
| RangeBlock | 2,000 | 7.385 | — | — | — |
| RangeCells | 2,000 | 183.588 | — | — | — |
| UdfRecalculate | 10,000 | 106.002 | — | — | — |

Windows CalcVBA used base 74b7c5b15 and the SAFEARRAY fix included with
this report. The Win64 release binaries were cross-built on dna-firehorse
with cargo-xwin and verified by SHA-256 after transfer. Both engines
finished all 16 standalone workloads. Fifteen gave Excel's exact checksum.
LoopDouble gave 40981B23AA821252 on both engines and 40981B23AA82125B in Excel.

## Linux

On November 22, release CalcVBA ran on dna-koderbot (Intel Core Processor,
Haswell, no TSX). The Linux rows are wall-clock measurements on a different
CPU. Windows Dictionary uses native Scripting COM. The Linux Dictionary used
the portable VBA implementation before its binary string keys were indexed.

| Workload | VM3 ms | JIT ms | Checksum vs. Excel |
| --- | ---: | ---: | --- |
| LoopLong | 1,260.883 | 398.898 | exact |
| LoopDouble | 839.044 | 469.167 | 9 ULP |
| StrBuild | 295.294 | 240.999 | exact |
| StrFuncs | 273.923 | 260.821 | exact |
| ArrayScan | 78.527 | 28.368 | exact |
| ArraySort | 205.676 | 136.415 | exact |
| Coll | 97.845 | 69.855 | exact |
| Dict | timeout | timeout | — |
| UdtArray | 362.643 | 180.351 | exact |
| ClassCalls | 240.580 | 172.077 | exact |
| LateClassCalls | 287.958 | 148.382 | exact |
| WorksheetSum | 42.115 | 5.882 | exact |
| FileLines | 12.911 | 9.069 | exact |
| Recursion | 89.262 | 56.636 | exact |
| VariantMix | 633.741 | 380.795 | exact |
| Amort | 182.736 | 89.564 | exact |

The [Excel TSV](../../conformance/perf/vba-bench/excel-20261122.tsv),
[Windows TSV](../../conformance/perf/vba-bench/windows-20261122.tsv) and
[Linux TSV](../../conformance/perf/vba-bench/linux-20261122.tsv) retain
the individual runs and checksum bits. CalcVBA also records preparation time.

### dna-firehorse, November 23

Release CalcVBA at `5cd28fcb` with the two sample workloads ran on the
dna-firehorse Linux guest (AMD EPYC Processor with IBPB). Both engines
completed all 18 standalone cases and returned identical checksum bits on
all 18. Of the 16 workloads with prior Excel results, 15 matched exactly.
LoopDouble retained the nine-ULP difference. The two samples matched their
independently calculated checksums, 845207.5 and 4059500.0 respectively.

| Workload | Size | VM3 ms | JIT ms | JIT / VM3 |
| --- | ---: | ---: | ---: | ---: |
| Dict | 2,000 | 149.300 | 551.813 | 3.70× |
| Dict | 10,000 | 1,010.875 | 3,401.664 | 3.37× |
| LoopLong | 500,000 | 99.428 | 319.717 | 3.22× |
| LoopDouble | 300,000 | 75.862 | 467.573 | 6.16× |
| VariantMix | 100,000 | 70.274 | 439.584 | 6.26× |
| SampleInvoices | 20,000 | 45.584 | 135.840 | 2.98× |
| SampleLoads | 20,000 | 43.267 | 154.838 | 3.58× |

VM3 had a lower median than JIT for each of the 18 default workloads on this
host. Commit `f05c81e9` indexed the portable Dictionary's binary string keys.
Its 2,000-entry case finished on both engines here after timing out on
November 22. Hardware and revision both changed between the two Linux runs.
The TSV includes all timings and the 10,000-entry Dictionary replay.
[Firehorse TSV](../../conformance/perf/vba-bench/linux-firehorse-20261123.tsv)

In 20 GDB stack samples per workload, VM3's `run_loop_body` appeared
in all 20 for both Dictionary (4,000 entries) and LoopLong (2,000,000
iterations). Dictionary also reached the generic instruction path in six
samples and project-field access in four. For JIT LoopDouble at its default
size, 11 samples reached `rt_jit_arith_v_to_slot` and eight reached
`rt_arith_v`. At its default size, JIT Dictionary reached the statement
boundary, truthiness, and direct procedure entry helpers three times each.
These are overlapping stack counts. GDB left generated JIT frames unnamed.

Same-machine Windows and Excel measurements for the updated suite, the
three spreadsheet-host cases, and investigation of the LoopDouble checksum
remain with `dc-tey4.7`.

## Original high-volume cases

| Workload | Size | Excel ms | VM3 ms (ratio) | JIT ms (ratio) | Checksum vs. Excel |
| --- | ---: | ---: | ---: | ---: | --- |
| ArraySort | 200,000 | 235.564 | 23,976.860 (101.78×) | 15,747.911 (66.85×) | exact |
| Dict | 100,000 | 2,271.267 | 3,268.400 (1.44×) | 2,849.222 (1.25×) | exact |

The earlier benchmark ran through the deterministic differential host, which
selects the portable Dictionary even on Windows. At the time it scanned
existing keys, so filling and probing 100,000 keys took quadratic work. The
current Windows runner enables native COM and uses the same Scripting server
as Excel. Before the binary string index, the portable implementation returned
2,600 on both engines for 100 entries and reached the process limit at 2,000
entries on Linux.

Before the fix, Win64 JIT ran past the 35-second process limit for the
4,096-element sort and the 50,000-update UDT case. The generic JIT helpers
cloned the full SAFEARRAY on each read or write. The fix borrows the array
until it has identified the element to read or change. The object
default-member route still retains its receiver across the call.

## VM3 performance

This section describes the November 22 measurements. By December 18, VM3 was within
7.6× of Excel on every workload (see the first table). On November 22, the same-machine
Windows ratios justified VM3 speed work. LoopLong,
ArrayScan, ArraySort, and UdtArray each took more than 100 times Excel's
time. LoopLong also had the largest absolute VM3 median in the set.
The JIT accelerated these workloads, and each still took substantially
longer than Excel.

On Linux, 20 GDB stack samples for each of LoopLong and UdtArray
placed both workloads in Vm3::run_loop in all 20 samples. Vm3::exec
appeared in 17/20 and 20/20 respectively. write_loc appeared in 5/20
and 6/20, and store_arith in 4/20 each. The UDT samples also reached
Variant and record cloning. These overlapping stack counts point to
VM3 instruction and value handling for follow-up. Linux perf was
unavailable under the host's existing performance-counter policy.

The three spreadsheet workloads still need VM3 and JIT runs through a
spreadsheet host. The standalone worksheet service measurement exercises
dispatch and the checksum, with the host difference described above.
