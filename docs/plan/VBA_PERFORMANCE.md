# VBA performance against Excel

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

`acc = acc + Sqr(x) / (1# + x)` gives `40981B23AA82125B` in Excel and `40981B23AA821252` in
CalcVBA. Excel evaluates the right-hand side in x87 extended precision (64-bit significand) and
rounds to Double only when it stores `acc`. A reference sum done that way gives `…125B`
exactly. The same sum in Double arithmetic gives CalcVBA's `…1252`. CalcVBA's financial
functions in `calcvba-lib` already model these intermediates. Ordinary VBA expressions in VM3
and the JIT do not.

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
