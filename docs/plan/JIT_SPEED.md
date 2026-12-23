# Making the JIT much faster than Excel's VBA

Owner's request, 22 December 2026: use the best techniques known for JIT compilers to make CalcVBA's
JIT much faster than VBA in Excel. VM3 stays the reference for correctness and for speed, and may
improve too. The build, the interface and the function sweep come first; this runs beside them.

## Where we start

- **The engines agree.** A survey of 3,156 projects ended with no JIT refusal and no difference from
  VM3 (Linux, made-up host answers). The JIT has no fallback to VM3: what it cannot compile it
  refuses, and the shapes still refused are in [ARCHITECTURE.md](../ARCHITECTURE.md#jit-refusals).
  Native COM and `Declare` on Windows were not part of the survey.
- **Both still differ from Excel** in outside COM objects (dc-fntyg). The precision of Double
  expressions (dc-tey4.12) and the order of procedure calls in an expression (dc-ocdkd) are Excel's
  since 22 December, in every case Excel has answered.
- **The JIT is about level with Excel.** Over the 18 workloads its time is 1.06 times Excel's
  (geometric mean; VM3 is at 2.15). Windows, warm calls, JIT at 84d33b613 and Excel on 18 December:

| JIT time / Excel time | Workloads |
| --- | --- |
| under 0.5 | LoopLong 0.16, Coll 0.19, LateClassCalls 0.25, WorksheetSum 0.32 |
| 0.5 to 1.3 | Amort 0.74, ArraySort 0.76, StrFuncs 0.95, UdtArray 0.97, VariantMix 0.97, ArrayScan 0.99, StrBuild 1.11, Dict 1.24 |
| over 2 | Recursion 2.76, SampleLoads 3.09, SampleInvoices 3.33, LoopDouble 3.66, ClassCalls 3.99, FileLines 4.31 |

LoopLong shows what is possible: once the values live in registers the JIT is six times faster than
Excel. The rest is slow because it still runs in helpers.

## Where the time goes

Instruction counts (callgrind, Linux, 25e22ef88, preparation included) put only 2 to 14% in generated code. The rest is
helpers, `Variant` construction, memory allocation and frame set-up. Four causes stand out:

1. **Types are forgotten inside expressions.** In `acc + Sqr(x) / (1# + x)` every operand is a
   declared Double, but the IR gives each intermediate result the type Variant. Each step then
   writes a 24-byte cell, calls a helper, reads two type tags and writes another cell. Where
   the result of `Sqr` is assigned by itself, the program even tests whether it is an object. LoopDouble spends well over
   a thousand instructions on each pass of its loop.
2. **Doubles never stay in registers.** Whole numbers and Booleans do (`plan.rs`).
3. **A call builds a frame in memory.** Two vectors of cells and an alias table are filled, the
   `Err` state is saved, and everything is undone at return. That is most of Recursion, SampleLoads,
   SampleInvoices and ClassCalls.
4. **Library functions take and return Variants**, through one general entry with a policy check.

## What other JIT compilers do, and what fits VBA

| Technique | Known from | Here |
| --- | --- | --- |
| Compile whole procedures from a typed intermediate form | V8 Maglev, ZJIT | Yes. We have it. VBA declares most types, so recording traces of hot loops (LuaJIT, CPython) would mostly rediscover them |
| Partial evaluation: run now what does not depend on the input | Futamura; [weval](https://cfallin.org/pubs/pldi2025_weval.pdf) made SpiderMonkey's and Lua's interpreters 2.17 and 1.84 times faster this way | Yes, on our IR rather than on VM3's machine code: known types, constants and tests with one possible answer. This is step 1. Applying it to VM3 itself would keep VM3's cells and frames, which are what costs time |
| Specialize on types seen at run time, with a guard and a general path | Maglev; [basic block versioning](https://arxiv.org/pdf/1411.0352) removed 71% of type tests | Yes, for real Variants (step 4). Both paths stay in the machine code, so there is no jump back into VM3 to get right |
| Inline small procedures | [Cranelift's inliner](https://fitzgen.com/2025/11/19/inliner.html), 1.26 times faster on one real program | Yes, after calls are cheap (step 3) |
| Track hot code, start in the interpreter | V8, CPython | Yes, to remove the wait for the first call (step 6), not to find what to optimize |
| Stencils copied at run time | CPython | No. It makes compiling cheaper and the code slower; Cranelift's code is better |

Cranelift limits what we can leave to it. It removes repeated loads and moves pure calculations out
of loops, but it does not remove dead stores, unroll loops or change the control flow. Repeated work
in a loop, bounds checks first, has to be removed by us before lowering.

## Excel's precision need not cost speed

Excel keeps 64 significant bits inside a Double expression and rounds again on the store
([measured](../../conformance/excel-measurements/extended-precision/README.md)), so ordinary SSE
arithmetic gives a wrong last bit now and then. Measured here on 22 December:

- **x87 code.** A small routine that does `a + x * y` with the processor's x87 instructions takes
  4.6 ns, call included, against 2.7 ns for the same call with SSE. It gives the 64-bit answer by
  construction. Cranelift has no x87 instructions, so we write these routines ourselves, one for
  each expression.
- **SSE with a check.** For one `+` or `-` stored at once, SSE is right unless the exact result lies
  next to the middle between two Doubles. The error of the sum is itself exact and shows this. In
  50 million random additions the check let no wrong answer through and sent 1.8% to the x87
  routine. Without it 9,439 were wrong, one in 5,300. This form stays inline and also works on ARM.

The JIT uses the second form for whole expressions (step 2). Over 42 million random expressions of
two to six operands it let no wrong answer through; it left 8% of them to the helper, mostly sums
that lie exactly in the middle between two Doubles, and under 1% of single operations.

The routines must set the x87 control word: Windows does not promise 64-bit precision to a thread.

An interpreter of the steps on the x87 stack takes 9 to 17 ns for one to three operations, where the
software arithmetic took 28 to 155 ns and Doubles that carry their error 47 to 108 ns (AMD EPYC).

## Steps

Each step lands only with equal results on VM3 and the JIT: the differential tests, the survey and
the benchmark checksums. Each records its figures in [VBA_PERFORMANCE.md](VBA_PERFORMANCE.md).

1. **Carry types and facts through each procedure.** Work out, for every temporary, the types it can
   hold, from the operands, the library function's result and the declared fields. Then drop the
   tests that have one possible answer, and keep Double, Single, Date and Currency values in
   registers. The rules come from `calcvba-eval` and a test compares each with what it returns.
   *Done when* LoopDouble's loop calls no helper but the arithmetic Excel's precision needs.
   Currency is computed as a 64-bit whole number of ten-thousandths (`inline/currency.rs`); values
   beyond 2^53 of them go to the shared helper.
   Done for temporaries and for the number fields of a class's own object on 22 December
   (`refine.rs`); the other mathematical functions are still to do.
2. **Exact Double expressions inline** (dc-tey4.12, dc-3xpyp), in one of the two ways above.
   *Done when* the extended-precision cases match Excel and LoopDouble is at least twice as fast as
   Excel.
   Done on 22 December: the cases match. A typed expression is one instruction, `CalcInst::Real`,
   whose steps `calcvba_eval::real` runs for both engines, on x64 on the x87 stack
   (`real/x87.rs`). The JIT emits them inline with ordinary arithmetic (`calcvba-jit/src/real.rs`):
   each value has a second Double with what the first left out, and a bound on the distance to
   the 64-bit value. If everything within the bound rounds to one Double, that is the result;
   otherwise the helper runs the steps in 64 bits. The processor needs FMA; without it the helper
   always runs. Results in Double, Single, Date, Integer and Long are inline, with Int, Fix, Abs
   and `Next` with a floating counter, and since 23 December Currency operands and results. Still to
   do: Boolean, Byte and LongLong results, and the typed entries for hosts (`typed.rs`), which call
   the helper. The
   speed against Excel waits for a run on Windows.
   ([figures](VBA_PERFORMANCE.md#linux-december-22-double-expressions-with-excels-precision))
3. **Cheap calls.** Frames on one preallocated stack, only the parts a procedure uses, numbers
   passed and returned in registers, then small procedures inlined. Recursion depth, `Err`, `Erl`
   and `Class_Terminate` keep their order. *Done when* Recursion, SampleLoads, SampleInvoices and
   ClassCalls are at least twice as fast as Excel.
   Done on 22 December for procedures that only compute with numbers and for class members that
   only use numbers, in variables, in fields of their own object and in module-level variables
   (`frameless.rs`). Since 23 December that includes procedures with ByRef parameters. The new
   values of ByRef numbers come back in registers. Arrays of numbers and records are reached where
   they are (`frameless/arguments.rs`), and a number written there is put back if the call gives up
   (`frameless/undo.rs`). An element or a field as argument needs no reference then.
   A procedure that needs a frame only in some branches, such as one that resizes a full buffer,
   gives up when it comes to one, and starts over with a frame. After 4,096 times it loses its
   frameless form. Any other procedure reuses the memory of its last frame, and a call clears only
   the variables that can own something (`code.rs`). With `On Error`, what a fault leaves in
   temporaries is released on the way from the fault to the next statement, not by every statement
   (`plan.rs`, `live.rs`). A typed variable passed to a ByRef Variant and a ParamArray take the same
   direct way into a procedure as other arguments, and an array that a function returns as its last
   statement moves to the caller (`plan.rs`, `returned`). Still to do: procedures with other variables, members that call other members, and inlining.
4. **Real Variants.** Test the two type tags inline for the common pairs of numbers. Where a loop
   keeps a Variant at one type, compile the loop for that type behind one test. *Done when*
   VariantMix is at least three times as fast as Excel.
   The first half is done on 22 December (`inline/variants.rs`): arithmetic, comparisons, conditions
   and conversions of a Double, Long, Integer or Empty in a Variant. A loop compiled for one type is
   still to do. A number or a text goes into a Variant variable with one `Box`, in every
   engine, without a temporary.
5. **Library functions and strings.** Call `Len`, `Mid$`, `Asc`, `Chr$`, `InStr`, `Sqr` and the like
   with typed arguments. Append to a string in place when nothing else can see it, which turns
   StrBuild from quadratic to linear. Read and write files in blocks. *Done when* StrFuncs, StrBuild,
   Dict and FileLines are ahead of Excel.
   Done on 22 December: `CInt`, `CLng` and `CDbl` of a number, `Len` of a String, and
   `Mid$(text, index, 1)` that is only compared with one character or passed to `Asc` or `AscW`.
   A String that a loop appends to has a buffer with room to grow (`texts.rs`), and `Line Input #`
   reads no further than its line. Text, mathematical and financial functions are called
   directly (`calcvba_lib::pure_body`), and `refine.rs` knows the type each gives. They still take
   and return Variants; the date functions that need the calendar go through the general entry.
   Also on 23 December: `Like`, `IIf`, `Format` and `DatePart` take the direct call, and plain texts
   (`"12.5"`) and masks (`0.00`, `#,##0`, `yyyy-mm-dd hh:nn`) have a short way of their own, in
   both engines. `Join` makes its text in one piece.
   Dates near ours and the extended precision of the financial functions no longer divide 128-bit
   numbers.
6. **No wait for the first call** (dc-467vw, dc-17aqo.7). Translate only what runs. Then start in
   VM3 and compile on another thread the procedures and loops that prove hot. Both engines use the
   same cells for variables, so a loop can change engine at a statement boundary. *Done when* no
   workload's first call is slower than VM3's.
   Done on 23 December: nothing is compiled before the first call. That call compiles the procedure
   and those it reaches, on several threads (`code/ahead.rs`), and loading skips the parts of the
   syntax tree that cannot matter. On Linux the JIT's way from a fresh project through its first call
   went from about 27 ms to 17 (mean of 14 workloads). VM3 takes about 11.
   A procedure of 30,000 instructions and values or more starts on quickly made code and changes to
   the optimized code when that is ready (`code/large.rs`). Starting in VM3 would save little: over
   406 real projects the compiler's wait has a median of 2.6 ms for each run of a macro, and 95% wait
   under 8 ms.
7. **Loops over arrays.** Check the bounds once before a loop whose index range is known, read the
   array's address and size once, and tell Cranelift that variables and array data never overlap.
   *Done when* ArrayScan and ArraySort are at least three times as fast as Excel.
   Done on 22 December: elements of arrays with several dimensions, of arrays held in a Variant and
   of a class's own array fields are read and written in place, and `UBound` no longer copies the
   array. The elements may be numbers, texts or Variants. `ReDim Preserve` moves the elements that
   stay instead of copying them, in both engines, and resizes a class's own array where it is. In a
   loop the array's address and bounds stay in registers (`views.rs`); each access still
   compares its index with them.
   Records and the arrays in their fields do too.
   Since 23 December arrays inside records and classes, and the records of `With`, are reached
   through references instead of being copied, also in the host that DNA Calc uses. A project with
   such references has no typed entries there, because typed frames cannot hold a reference.
   Also on 23 December: numbers in fields of a record are read and written in place, in a variable
   or a ByRef parameter; arrays move out of temporaries instead of being copied, and a copy of an
   array of numbers is one block copy in both engines. A record that is an element or a field reaches
   a ByRef parameter as a view of its storage (`VbaRecord::view`), in both engines. The JIT makes
   references, reads bounds and reads elements of arrays in records inline (`inline/places.rs`), and
   reads an element of any array a Variant holds with one light helper. The array of a ParamArray
   call and the result of a function move instead of being copied.
   `For Each` over an array reads the elements where they are, without the copy of the array both
   engines made before the loop; over a `Collection` it asks the enumerator with one light helper.
8. **Specialize procedures on their arguments.** A procedure called with the same constants, or a
   worksheet function called from thousands of cells, gets a version for that use. This meets the
   engine's own plan for partial evaluation: a formula and the VBA function it calls could become
   one piece of code. Decide after step 3, when UdfRecalculate can be timed.

Steps 1 to 5 are ordered by the time they save in the workloads that are behind Excel. Step 6 is
separate and can run beside them.

**The aim:** over the whole set, at least three times as fast as Excel, with no workload behind it.

## Before the figures can be trusted

- **More kinds of program.** The first 18 workloads had no module-level variables in a loop, no
  two-dimensional or Variant arrays (what `Range.Value` returns), no `Select Case`, no `On Error
  Resume Next` inside a loop and no search through a string by `Mid$`. `B_Work.bas` has six more
  since 22 December: ModuleState, MatrixMultiply, VariantGrid, SelectCases, ErrorResume and
  CharScan. Excel has not timed them yet.
- **Counts as well as times.** Instruction counts repeat to within a small fraction on a busy
  machine. Use them to judge a change, and Windows times against Excel to judge a step.
- **Cranelift 0.136** (we use 0.133) folds more overflow tests into the branch and makes alias
  analysis cheaper. Try it on its own, with the survey.
