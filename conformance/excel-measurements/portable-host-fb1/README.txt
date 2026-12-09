Probes for Excel from lane fb1 (dc-8svfs.4, .5, .7; 2026-12-09). Each case is a
Public Function Main() As String: compile with the visible VBE's Debug > Compile, run with
Application.Run, record the returned line in excel-answers.tsv (case, compile result, line) with
the Excel build. calcvba-answers.tsv holds what CalcVBA answered on Linux (windows-faithful,
VM3 and JIT alike) at the commit that added or last changed the case.

settings1 -> dc-8svfs.4: SaveSetting, GetSetting, GetAllSettings and DeleteSetting where the VBA
reference leaves the answer open: names in another case beyond ASCII (and which letters the
registry folds: fold= is one digit per pair in the probe's Folding function); DeleteSetting of a
section that has a child section (with and without values of its own), then of the child and the
parent; section names with a leading, trailing or doubled backslash or a forward slash, an
application name with a backslash, a key name with one; empty names when reading and deleting;
the registry's name lengths (a key name of 255 and 256 characters, a value name of 16,383 and
16,384) and a 100,000-character value; a NUL character in a value, a key, a section and an
application name; GetAllSettings of a section with only a child, its order after a delete and a
new value and for twelve names; and DeleteSetting of an application whose sections are S_a, SB
(with a value and a child) and SZ: which go before error 5 and whether SB keeps its value.
It writes only through SaveSetting, under HKCU\Software\VB and VBA Program Settings\ in keys
whose names start with CalcVbaFb1Probe, and deletes them: the last row must read
left=00,00,00,00, followed by the 256-character application's answer. CalcVBA's CLI tests
settings::native_settings_names_compare_without_case_beyond_ascii and
settings::native_settings_refuse_names_longer_than_a_registry_name assert the two rules taken
from the Windows registry reference; the other rows are open questions.

cp1 -> dc-8svfs.5: the Windows ANSI code pages as Excel VBA converts with them, asked through
StrConv's LocaleID argument so that the PC's code page stays as it is. own= the PC's page
(euro sign and e-acute; LocaleID 0, 1024, 2048); russian= and case= Russian text with and
without the Russian LocaleID (bytes, and the casing modes); hindi= a locale with no ANSI page;
invalid= LocaleIDs that are none; neutral= language-only LocaleIDs 25 and 17; japanese= a lead
byte alone, before an ASCII letter, before a kana trail byte and before CR LF, and a best fit;
astral= a surrogate pair and a lone surrogate (one "?" or two). Then one field per LocaleID
(Thai 874, Polish 1250, Russian 1251, English 1252, Greek 1253, Turkish 1254, Hebrew 1255,
Arabic 1256, Latvian 1257, Vietnamese 1258, Japanese 932, Chinese PRC 936, Korean 949, Chinese
Taiwan 950) of checksums a.b joined by "/": bytes 128-255 each alone to Unicode; on the four
double-byte pages every byte 129-254 before trail bytes 0-63, then before 64-255; then code
units to bytes in five blocks (U+0000-00FF, 0100-1FFF, 2000-2FFF, 3000-D7FF, E000-FFFF).
A checksum that differs says the page differs in that block, not where: the Windows-only test
calcvba-runtime ansi::tests::portable_code_pages_equal_the_win32_conversions prints each
differing byte and code unit against MultiByteToWideChar and WideCharToMultiByte, and
regional::tests::portable_locale_code_pages_equal_get_locale_info each locale's page. CalcVBA's
line is for code page 1252 (own=, and the fields without a LocaleID, follow the PC's page).
It writes no file and no setting.
