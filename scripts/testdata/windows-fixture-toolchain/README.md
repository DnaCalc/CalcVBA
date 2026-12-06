# Windows fixture admission test assets

These are test-only parser/loader probes. They are not canonical built fixtures,
do not supply a matrix hash and confer no capability or certification credit.

`assets-v1.json` contains base64 forms of binaries generated from fixed,
hash-pinned sources:

- `fixture.c` was compiled with MSVC x64 `cl /c /GS- /O1 /Zl`, then linked with
  `link /machine:x64 /nodefaultlib /Brepro`. The DLL uses `/dll /noentry`; the
  EXE uses `/entry:fixture_main /subsystem:console`.
- `fixture.idl` was compiled with Windows SDK MIDL `/env x64` and the SDK
  `um`/`shared` include roots. Its 1,468-byte output is retained only as the
  one-TypeInfo `msft-tlb-probe-v1` generic-parser probe; it cannot satisfy a
  controlled bundle row.
- The repository `tools/CalcVba.TestEventServer` project was built with
  `PlatformTarget=x64`, then exported by .NET Framework 4.8.1 x64 `TlbExp`
  4.8.9037.0. Its 7,400-byte, 10-TypeInfo output (rebuilt 2026-12-06 from the current TestEventServer.cs, dc-3nkq2; the earlier 6,628-byte output matched the 89aff9e8c source) is `msft-tlb-v1`, pinned at
  SHA-256 `bac0f0de6e064c263a8c32e3f4ffee5b024905508d2d0c60edbe486f601b924a`.

Recorded producers are MSVC 14.51.36231, Windows SDK 10.0.26100.0, and the
TlbExp lane above. The manifest pins each adjacent or repository-scoped source
SHA-256 using the repository's canonical UTF-8/LF text bytes, plus every output
length, SHA-256 and byte payload. Checkout CRLF is normalized only for source
provenance; binary hashes remain raw. Integration therefore depends on keeping
the existing canonical LF blobs and does not change repository EOL policy. The
mutation suite verifies those values, then requires the portable PE/MSFT
parsers and, on Windows, the non-executing image loader or
`LoadTypeLibEx(REGKIND_NONE)` to accept the decoded bytes.
