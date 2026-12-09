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

excel-answers.tsv -> Excel's lines (columns as portable-host-shm1: case, compile result, line,
job, session). cp1: Excel 16.0 build 20625 (64-bit), Windows 11 Pro 10.0.26300, ANSI code page
1252, lane vbe2, 2026-12-09 (visible VBE Debug > Compile ok, Main run, no dialog). The CLI test
text_ansi::cp1_code_pages_convert_as_excel holds CalcVBA to it field by field. What it changed:
astral= (two "?" for a surrogate pair, not one), the U+2000-2FFF block of every single-byte page
but 1252 (Windows has best fits there that the published tables lack), U+3000-D7FF of 932, and
a lead byte before trail byte 00 on the four double-byte pages (it does not take the 00). The
rows themselves are crates/calcvba-runtime/src/ansi/windows11_rows.txt, as the Windows-only test
named above printed them on that PC. neutral= had turned wrong in between (929e01695 gave every
language-only LocaleID the PC's page, from Excel's answers for LocaleID 1): see cp2.

cp2 -> dc-8svfs.5: which page StrConv takes from a LocaleID that names a language without a
country. Excel has answered two of these and they point apart: 25 and 17 convert to bytes with
1251 and 932 (cp1's neutral=), while 1 changes case through the PC's page (the atlas's
text-edges.2121-2126). CalcVBA gives every such LocaleID its language's page except 1; cp2 asks
the rest. One field per LocaleID, named L and the identifier in hexadecimal (Arabic 1, English
9, Hebrew D, Japanese 11, Russian 19, Greek 8, Thai 1E, Turkish 1F, Chinese 4, Hindi 39, the
invariant locale 7F, Arabic (Saudi Arabia) 401, Hebrew (Israel) 40D, traditional Chinese 7C04,
the custom-locale identifiers C00 and 1000, Serbian 7C1A with its Cyrillic 6C1A and Latin 701A),
of five answers joined by ":": sharp s, Cyrillic Pe, Hiragana A, dotless i, Hebrew Alef and
Arabic Alef to bytes (1252 gives DF3F3F693F3F); the bytes 82 A0 CF F0 to Unicode; and sharp s,
small Cyrillic pe, dotless i, i and capital I with dot through vbUpperCase, vbLowerCase and
vbProperCase. It writes no file and no setting.

decl5 -> dc-8svfs.7: what Excel has not been asked of the Declare entry points CalcVBA emulates;
CalcVBA's answers to these are choices. LastDllError after SetLastError 5 and then: nothing, a
string assignment (literal, variable), Left$, Len, CStr of a number, reading Err.Number, a call
of a VBA Sub, StrPtr, a Declare call with a LongPtr, a String and a vbNullString argument, a
Variant assignment, DoEvents (none= to doEvents=); then whether On Error statements, a VBA call,
Err.Raise and Err.Clear change Err.LastDllError (lastDll= to afterClear=).
SetEnvironmentVariableW with no string built since, and a name that begins "=" (env*; it sets
and removes only the process variable FB1DECL5). StrCmpLogicalW for 14 more pairs (logical=).
IIDFromString and CLSIDFromString of malformed text and CLSIDFromString of seven ProgIDs
(iidNoBraces= to clsid6=). MoveFileExW onto a folder, with a trailing backslash and from an open
file; DeleteFileW with a forward slash and with a null name; GetFileAttributesW of "C:"
(moveOntoFolder= to attrDriveOnly=). GetShortPathNameW for a base of two letters and of one, a
leading period, a plus sign, five names that share their first six letters, several periods,
accented letters, a name that is its own 8.3 name in lower case, and what a buffer too small
keeps; then Open, Dir and Dir with a wildcard by a generated short name (shortBase= to
dirTilde=). CryptStringToBinaryW for text that is not Base64 in several ways, and
CryptBinaryToStringW with both line-break flags and with no bytes (bang= to noBytesCount=). The
profile-string functions for a default cut short, a size of 0, keys with blanks, a file with no
section, text after a section's bracket, tabs, an unclosed section, and writes that replace a
spaced key, follow a comment, meet a last line without a line break, and name an empty section
(defaultCut= to wideFoundNoString=). FindFirstFileW/FindNextFileW when files are made during the
search, with a trailing separator on a folder that is not there, and below a file
(createdDuring= to findInFile=); GetTempPathA with a size and a null buffer is NOT called (it
ends Excel: temp1). It writes only below a scratch folder it makes under Environ("TEMP") and
removes again. CalcVBA's VM3 and JIT lines are the same. CalcVBA reads "VBA built a string" off
its own string allocations, leaving out the copies a backend makes of a library call's arguments
(so Len, InStr, Asc and their siblings leave the last error alone on both); Excel's answers to
none= to doEvents= are what both will be built to.

heap1 -> dc-8svfs.7: the global heap through GlobalAlloc, GlobalLock, GlobalUnlock, GlobalSize
and GlobalFree, which CalcVBA emulates from the Win32 reference. alloc= to free= a GHND object
(handle, size, address, zeroed bytes, a string stored and read back, two locks undone and a
third unlock), each with Err.LastDllError after SetLastError 5; fixed= a GPTR object (its own
address, GlobalUnlock twice); fixedSizes= and movableSizes= what GlobalSize reports for 14 sizes
asked for (the reference says it may be more; "!" marks a failed allocation); discarded= a
movable object of no bytes (handle, lock, LastDllError, size); fixedEmpty= a fixed one;
flags0= to flags8000= GMEM_FIXED, an ignored 16-bit flag alone and with GMEM_MOVEABLE, and two
flags the reference does not define; huge= 2^46 bytes. It frees every object it allocates, uses
no handle after freeing it, and touches no file, no setting and not the clipboard. CalcVBA's
choices where the reference is silent: LastDllError is left alone by a call that succeeds (so 5
in most fields), GlobalSize is the size asked for, the discarded lock's error is 157, and
undefined flags are refused (E5).
