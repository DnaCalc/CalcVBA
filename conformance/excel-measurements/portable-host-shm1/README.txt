Probes for Excel from lane shm1 (dc-8svfs, 2026-12-08). Each case is a
Public Function Main() As String: compile with the visible VBE's Debug > Compile, run with
Application.Run, record the returned line in excel-answers.tsv (case, compile result, line) with
the Excel build and the PC's time zone (tzutil /g).
tz1 -> dc-8svfs.7: GetTimeZoneInformation's whole structure, GetSystemTime/GetLocalTime and the
two conversions. The (rule) rows build their own TIME_ZONE_INFORMATION, so any PC answers them;
the (host) rows read the PC's zone. CalcVBA's CLI test
portability_modes::faithful_declare_time_zone_family_converts_with_the_supplied_and_host_rules
asserts the us/usUtc/eu/au/za/bad rows; the rest are open questions.
fso2 -> dc-8svfs.8: Folder.Files/SubFolders order (against Dir's), hidden files, Count,
Item by name and index, default member, Attributes and DateLastModified (against GetAttr and
FileDateTime, with the fraction of a day to see sub-second precision), ParentFolder of a root.
It creates and deletes %TEMP%\shm1fso2. CalcVBA's portable_com
faithful_file_system_object_lists_folder_files_and_subfolders asserts Dir's order and the
FileDateTime/GetAttr agreement.
decl2 -> dc-8svfs.7: RtlZeroMemory over a Byte array element, CoCreateGuid's version and variant
bits over 200 GUIDs (into a record and a byte buffer), lstrlenA over VBA's ANSI copy (including
a character outside the code page), and LastDllError after each. CalcVBA's
portability_modes::faithful_declare_zero_memory_guid_and_ansi_length asserts the same shapes.
tstream -> dc-8svfs.8: TextStream Read, Skip, SkipLine, WriteBlankLines, AtEndOfLine, Line and
Column at their edges: CR or LF alone as a line end, the end of the file, zero and negative
counts, Skip into a CR LF, reading members on a writing stream and the reverse, members after
Close. It creates and deletes %TEMP%\shm1ts. CalcVBA's portable_com
faithful_mode_text_stream_reads_skips_and_counts_lines_and_columns asserts the documented cases.
fso3 -> dc-8svfs.8: File/Folder Name writes onto another file and case-only, Move onto an existing
file or folder, Copy onto itself and without overwrite, Folders.Add of an existing name, Delete of
a read-only file with and without force, Size's type for a file and a folder, GetSpecialFolder's
type, path and text (default member) for 0, 1, 2 and 3, and File/Folder text. It creates and
deletes %TEMP%\shm1fso3. CalcVBA's portable_com
faithful_mode_file_and_folder_objects_copy_move_rename_and_delete and
faithful_mode_get_special_folder_answers_the_temporary_folder assert the plain cases.
fso4 -> dc-8svfs.8: CopyFile/MoveFile onto a folder name, CopyFolder onto a file / into itself /
missing / without overwrite / merging, MoveFolder onto a folder or file / missing / into a missing
folder, wildcards that match nothing, in a parent component or in the destination, hidden files
under a wildcard, DeleteFile and DeleteFolder of read-only content without and with Force,
GetAbsolutePathName edges (empty, ".", trailing dot and space, past the root, UNC, "/", a
lower-case drive), OpenAsTextStream for writing and on a deleted file, Folder.CreateTextFile with
a bare name, DateCreated's type and precision, and whether TemporaryFolder is TMP or TEMP. It
creates and deletes %TEMP%\shm1fso4. CalcVBA's portable_com tests for CopyFolder, wildcards,
Force, GetAbsolutePathName, Size/IsRootFolder/dates and OpenAsTextStream assert the plain cases.
fso5 -> dc-8svfs.8: GetTempName's text, type and length (five calls); DriveExists for a letter,
"c:", a root, a folder, a missing drive and ""; GetDrive's object and every Drive property's
value or type; GetDrive of a root, a folder, a missing drive, "" and a UNC share; Drives (type,
Count, Item by letter, first in For Each); File.Drive and Folder.Drive. Reads only. The portable
FileSystemObject has neither GetTempName nor Drive objects yet (438); these answers decide them.
xml1 -> dc-8svfs.8: MSXML DOM parsing answers, once for MSXML2.DOMDocument (3.0, XSLPattern by
default) and once for MSXML2.DOMDocument.6.0 (XPath): TypeName of selectNodes' result, an item and
an attribute node; item out of range and negative; getAttribute of a missing attribute; [@a='v'],
[@a], [2] and [0] predicates; attribute steps; *, no match; [child='v'] and [.='v']; ..; whitespace-
only text nodes (childNodes.length), text and xml normalisation; parseError for "<broken>" and
after a good load. In memory only. CalcVBA's portable_com
portable_dom_selects_node_lists_and_reads_attributes asserts the plain cases.

xml2 -> dc-8svfs.8: MSXML DOM tree walking, once per ProgID as xml1: the document before any
load; the XML declaration as a child of the document (count, TypeName, nodeName, nodeType,
nodeValue, attributes); an attribute node's children, siblings, parent and owner; attributes of a
text node and an instruction; TypeName of childNodes, attributes and getElementsByTagName; a CDATA
section, comment and instruction as children; a DOCTYPE; a padded text node's nodeValue and text
with preserveWhiteSpace False; the document's text; parentNode and ownerDocument after the
DOMDocument variable is released. In memory only. CalcVBA's portable_com
portable_dom_walks_the_node_tree asserts the plain cases.

xmlerr -> dc-8svfs.8: MSXML parseError after failed loads, once per ProgID as xml1: errorCode
(Long and hex), reason, line/linepos/filepos, srcText and url for nine kinds of bad input
(empty, unclosed, mismatched end tag, plain text, two roots, unquoted attribute, second-line
error, undefined entity, bare "<"); identity of parseError across reads; an object held across a
later good load; a missing file. In memory only, plus one load of a missing file. CalcVBA's
portable_com portable_dom_parse_error_is_clear_after_a_good_load asserts the clear state.

adocopy -> dc-8svfs.8: ADODB.Stream edges the ADO reference leaves open: Mode before Open,
Mode 1/2/12/99 and while open, Flush when empty and closed, LineSeparator 0/32 and while closed,
writing with Mode 1, CopyTo text into binary (source Position after, a character count, UTF-16),
into the middle of a destination, text into text (same and another charset), binary into text,
into a closed stream, into itself, NumChars -2; ReadText(adReadLine) with each separator,
SkipLine with CR, CRLF after CR and past the end, SkipLine on a binary stream, ReadText and
ReadText(0) at the end, an empty and a BOM-only text stream. In memory only. CalcVBA's
portable_com faithful_mode_adodb_stream_copies_text_to_binary_and_skips_lines asserts the
documented cases.

wshnet -> dc-8svfs.8: WScript.Network's UserName, ComputerName and UserDomain against Environ
(and ComputerName's case), TypeName of WScript.Network and WScript.Shell objects (CalcVBA
answers the coclass names WshNetwork and WshShell, unmeasured), WScript.Network.1, and
Scriptlet.TypeLib's GUID: TypeName, length, the codes after the closing brace, case, the
version digit, and whether a repeated read or a new object gives a new GUID. Reads only. CalcVBA's
portable_com faithful_mode_wscript_network_answers_the_session_identity asserts the Environ
agreement.

xml3 -> dc-8svfs.8: MSXML DOM writing and serialization, once per ProgID: building with the
create* methods, appendChild/insertBefore/removeChild/replaceChild/cloneNode, attribute and text
writes, moving a node, wrong calls (a node of another document, a child of a text node, bad or
empty names, removing a non-child, appending a node to itself, a second root), the xml text of
built and parsed documents (declaration, empty elements, escaping, line breaks, white space),
the bytes save writes for each declared encoding, and the bin.base64 / bin.hex dataType idiom.
Writes and deletes %TEMP%\shm1xml3*.xml. The portable DOM builds none of this yet; the answers
decide it.

fsoargs -> dc-bkkka: late-bound named arguments of CopyFile, CopyFolder, MoveFile, MoveFolder,
DeleteFile, DeleteFolder, File.Copy and File.Delete under the reference names (overwrite,
folderspec, force) and under OverWriteFiles, a third argument to MoveFile, and DeleteFolder and
Folder.Delete of a read-only folder (plain, through a wildcard, with Force) and of a folder
holding a read-only subfolder with a file. Creates and removes %TEMP%\shm1fsoargs. CalcVBA's
portable_com faithful_file_system_object_takes_documented_argument_names and
faithful_delete_folder_keeps_a_read_only_folder_without_force assert the documented cases.

decl3 -> dc-8svfs.7: DeleteFileW and DeleteFileA where the Win32 reference leaves the answer open
(a missing folder, a folder, a wildcard, an empty name, a file open for Input, LastDllError after
a success) beside its documented cases (a missing file, a read-only file), and IIDFromString and
CLSIDFromString on lower case, unbraced, malformed and empty text and on ProgIDs (a registry read,
no writes). SetLastError 5 precedes each call. Creates and removes %TEMP%\shm1decl3. CalcVBA's
windows_paths faithful_declare_delete_file_removes_a_mapped_file and portability_modes
faithful_declare_guid_strings_parse_to_guid_records assert the documented cases.

b64 -> dc-8svfs.7: CryptBinaryToStringW and CryptStringToBinaryW with CRYPT_STRING_BASE64 where
the Win32 reference leaves the answer open: the line length and final new line without
CRYPT_STRING_NOCRLF (13, 48, 49 and 100 bytes, and with CRYPT_STRING_NOCR), an empty input, an
output buffer one or two characters short, decoding text with CR/LF, spaces, tabs, missing or
inner padding, non-canonical last characters, URL-safe letters or nothing, a short byte buffer,
and pdwSkip/pdwFlags/LastDllError after a size query and a call. No files, no registry.
CalcVBA's portability_modes faithful_declare_crypt_base64_round_trips asserts the documented
cases.

ini1 -> dc-8svfs.7: GetPrivateProfileString/WritePrivateProfileString (A and W) where the Win32
reference leaves the answer open: LastDllError after a found key, a missing key or section and a
write; empty and missing section lists; nSize 0 and 1; a tab or spaces in the default; comment
lines, blanks around names and values, a line without '=', a half-quoted value, repeated keys and
sections, entries before the first section, LF-only and UTF-8/UTF-16 files; where a new key goes
when a blank line follows its section, where a new section goes, which spelling a case-different
key keeps, values with blanks, deleting a missing key or section or from a missing file, deleting a
section followed by a blank line, writing to an LF-only, read-only or missing-folder file, the
flush call, the encoding WritePrivateProfileStringW gives a new file, and a character the ANSI
file cannot hold. Creates and removes %TEMP%\shm1ini1; one read names a relative file (the Windows
directory; read only, the file does not exist). CalcVBA's windows_paths
faithful_declare_private_profile_strings_read_and_write_ini_files asserts the documented cases.

open1 -> bd-vms39 (CalcVBA tracker): Open with an Access clause and files with the read-only
attribute, where the VBA reference leaves the answer open: Put on an Access Read file and the
file after Close, plain Binary and Random of a read-only file, Access Write and Read Write and
Append of a read-only file, Access Read of a missing file (created or not), Get on an Access Write
file, Output/Append with Access Read (does Output still truncate), Input with Access Write, and a
second Access Read open of the same file. Creates and removes %TEMP%\shm1open1. CalcVBA's
windows_paths open_access_read_reads_a_read_only_file asserts the reads the access clause allows.

decl4 -> dc-8svfs.7: MoveFileExW, CreateDirectoryW and GetFileAttributesW where the Win32
reference leaves the answer open: a move onto an existing file without REPLACE_EXISTING (with
and without COPY_ALLOWED), onto a read-only file, from a missing file, into a missing folder, a
file onto a folder, a folder onto a folder or into itself, a case-only rename, a move onto
itself, a trailing backslash; CreateDirectoryW over a file, with a trailing backslash, a
relative or empty name, and LastDllError after success; GetFileAttributesW of a folder with a
trailing backslash, a missing folder, a wildcard, an empty name and a drive root, and
LastDllError after success. Creates and removes %TEMP%\shm1decl4 (and a relative folder in the
current directory if Excel creates it). CalcVBA's windows_paths
faithful_declare_move_create_and_attribute_entries_use_the_path_map asserts the documented cases.

find1 -> dc-8svfs.7: FindFirstFileA/W, FindFirstFileExW, FindNextFileA/W and FindClose where the
Win32 reference leaves the answer open: the order of names and of . and .. (with _, ! and digit
names), what *.*, *. and .* match (noext, a folder), a trailing backslash, a missing folder, an
empty name, the drive root, cAlternateFileName for a long name, the record of a read-only file
and a folder, FindExInfoBasic, FindExSearchLimitToDirectories, FindNextFile after the end and
after FindClose, a second FindClose, files created during a search, and LastDllError after
success. Each row carries Dir's listing of the same pattern with vbDirectory Or vbReadOnly.
Creates and removes %TEMP%\shm1find1. CalcVBA's windows_paths
faithful_declare_find_files_lists_a_mapped_folder asserts the documented cases.

time1 -> dc-8svfs.7: FileTimeToSystemTime and SystemTimeToFileTime where the Win32 reference
leaves the answer open: sub-millisecond ticks, the last FILETIME below 0x8000000000000000 (year
30828), the failures' return and LastDllError, each SYSTEMTIME field out of range, the first and
last valid years, and LastDllError after success. Touches no files. CalcVBA's portability_modes
faithful_declare_file_time_converts_to_and_from_system_time asserts the documented cases.

short1 -> dc-8svfs.7: GetShortPathNameW where the Win32 reference leaves the answer open: a
name that is already 8.3 spelled in another case, a long name in another case, a folder with a
trailing backslash, a missing file or folder, .., a doubled backslash, a trailing dot, a forward
slash, a relative or empty name, a NULL buffer with a nonzero size, the buffer left by a short
one, and LastDllError after success. Each answer is printed below the scratch folder's own short
path; root= says whether the volume gave that folder a short name. Creates and removes
%TEMP%\shm1short1. CalcVBA's windows_paths
faithful_declare_short_path_name_returns_the_long_path asserts the documented cases.

mkpath1 -> dc-8svfs.7: MakeSureDirectoryPathExists (imagehlp) where the Win32 reference leaves
the answer open: a file in the way as the first or last folder, LastDllError after success with
new and with existing folders, a relative name (removed again from the current directory), a
forward slash, .., a doubled backslash, a trailing dot or space, an empty name, the drive root
and a bare drive. Creates and removes %TEMP%\shm1mkpath1. CalcVBA's windows_paths
faithful_declare_make_sure_directory_path_exists_creates_each_folder asserts the documented cases.

temp1 -> dc-8svfs.7: GetTempPathA where the Win32 reference leaves the answer open: LastDllError
after success, a buffer with no room for the terminator, a short buffer (written or not), and a
NULL buffer with size 0 and with a nonzero size. Prints comparisons with Environ$("TMP") only.
Touches no files. CalcVBA's portability_modes
faithful_declare_temp_path_reads_tmp_with_a_trailing_backslash asserts the documented cases.

wnet1 -> dc-8svfs.7: WNetGetConnectionW where the Win32 reference leaves the answer open: the
%TEMP% drive as "X:", "x:", "X:\" and "X", an unused drive letter, a UNC name and an empty name,
with the length variable, the buffer and LastDllError after each. Touches no files. CalcVBA's
windows_paths faithful_declare_wnet_get_connection_reports_a_mapped_drive_as_local asserts the
documented case.

env1 -> dc-8svfs.7: SetEnvironmentVariableW and what Environ$ and GetEnvironmentVariableW see
after it: create, read in another case, replace, set in another case, an empty value, remove
(NULL value), remove a missing name, a non-ASCII value, = in the name, an empty name, with the
Environ$(n) count. Uses only SHM1ENV1 and SHM1ENV2 and removes them. CalcVBA has no
SetEnvironmentVariableW yet; the answers decide what it does to Environ$.

cmp1 -> dc-8svfs.7: StrCmpLogicalW over 34 pairs (digit runs, leading zeros, case, accents, ß,
punctuation, spaces, empty strings, a 20-digit number, a full-width digit). The reference says the
order can change between Windows releases, so CalcVBA waits for these answers.

Excel's answers (excel-answers.json): fso2, fso3, fso4, fso5, fsoargs, tstream, wshnet, adocopy,
xml1, xml2, xml3 and xmlerr, from Excel 16.0.20625 (lane vbe2, 2026-12-09). CalcVBA's
calcvba-cli tests portable_com_excel run each probe off Windows and compare every field.

excel-answers-declare.tsv (fb1, 2026-12-09): lane vbe2's Excel answers to the dc-8svfs.7 Declare
cases above (Excel 16.0.20625 64-bit, Windows 11, South Africa Standard Time; columns case,
compile result, line, job, session), copied from its excel-answers.tsv. ini1 does not compile in
VBA (For control variable already in use) and find1 and temp1 end Excel (a second FindClose or
FindNextFile on a closed handle; GetTempPathA with a size and a null buffer): ini1v.bas,
find1v.bas and temp1v.bas are vbe2's variants without those lines, and their rows are the
answers. CalcVBA's CLI tests declare_excel::* run each case on VM3 and the JIT and compare every
field with Excel's, apart from the fields each test lists as still open.
