# Values written into elements of typed arrays

`ArrayProbe.bas` and `ArrayProbeClass.cls` ask what happens when a value is written into a typed
array that a Variant holds, how fixed-length strings in arrays start, and what an element passed
ByRef locks. The `excel-*.txt` files are the answers of `ProbeElements`, `ProbeFixedStrings` and
`ProbeLock` in Excel 16.0.20625 (64-bit, region en-ZA) on 23 December 2026.

Excel does not compile `Dim v As Variant: v = a` when `a` is an array of fixed-length strings.

`crates/calcvba-differential/tests/it/array_elements.rs` compares both engines with the answers.
One difference is open: in Excel every write into a LongLong array in a Variant raises error 458.
