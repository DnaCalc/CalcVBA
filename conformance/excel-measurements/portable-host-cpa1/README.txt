Probes for Excel from lane cpa1's questions (dc-8svfs.8), written and run by lane vbe2 on
2026-12-09. Each case is a Public Function Run() As String that returns one "label -> value"
line per question: an error reads E<number>:<source>:<description>, control and non-ASCII
characters read {code}. excel-answers.json has Excel's lines. CalcVBA's calcvba-cli tests
portable_com_excel run the probes off Windows on VM3 and the JIT and compare every line.

c1 TextStream; c2 FileSystemObject (needs ThisWorkbook); c4 ADODB.Stream; c5 Scriptlet.TypeLib;
c6a MSXML parse errors; c6b the rest of the MSXML DOM; c7b-xml, c7b-xml-noresume (Microsoft XML,
v6.0), c7b-xml30 (v3.0), c7b-scr (Microsoft Scripting Runtime), c7c (Microsoft ActiveX Data
Objects 6.1), d7e1 and d7e2 (mscorlib.tlb) early bound with that reference; c7d LenB and Len of
byte arrays; c8 and c8b .NET classes; d9 MSForms.DataObject and WScript.Shell; d10 TypeOf.
