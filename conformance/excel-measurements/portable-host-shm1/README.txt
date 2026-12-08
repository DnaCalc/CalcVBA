Probes for Excel from lane shm1 (dc-8svfs, 2026-12-08), not yet run. Each case is a
Public Function Main() As String: compile with the visible VBE's Debug > Compile, run with
Application.Run, record the returned line in excel-answers.tsv (case, compile result, line) with
the Excel build and the PC's time zone (tzutil /g).
tz1 -> dc-8svfs.7: GetTimeZoneInformation's whole structure, GetSystemTime/GetLocalTime and the
two conversions. The (rule) rows build their own TIME_ZONE_INFORMATION, so any PC answers them;
the (host) rows read the PC's zone. CalcVBA's CLI test
portability_modes::faithful_declare_time_zone_family_converts_with_the_supplied_and_host_rules
asserts the us/usUtc/eu/au/za/bad rows; the rest are open questions.
