Excel 16.0.20625 (this PC, 2026-12-03, ww33). Cases are Public Function Main() As String, compiled with VBE Debug > Compile and run by Application.Run.
fso1 -> dc-8svfs.8 (FSO members; paths in the Windows case are a real scratch folder).
env1/env2 -> dc-8svfs.6 (Environ$(40000) = error 6 Overflow; env1's non-ASCII literals were mangled by the ANSI VBE read: use env2, which builds them with ChrW).
win32 -> dc-8svfs.7 (GetUserNameW/GetComputerNameW/GetTempPathW/MultiByteToWideChar/WideCharToMultiByte/GetTimeZoneInformation, LastDllError).
Case rows with an unreadable first line (env1 UCaseNA/LCaseNA/Sort) are void.
negative-compile-recheck.tsv: dc-q6brh.1 / pxl20. Each of the 33 rows of vba-library/compile-refusals.tsv was restored into its probe module (ProbeFmt appended) and compiled in a fresh VBE (Excel 16.0.20625, Debug > Compile, one Excel per case): all 33 stop with the VBE's error selection on the refused statement or token shown in column 3. VBE's message text was not captured (dialog handler saw none), so only the location is confirmed, not the message. Named-argument file cases: not run (no list in the inputs).
