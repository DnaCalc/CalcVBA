# Runtime Variant as the real Automation VARIANT: design and plan (2026-11-13)

Read at CalcVBA `219403627` (master, pulled). Excel facts in section 2 were captured on this
machine (Excel x64, VBA7) with `scripts/run-excel-probe-session.ps1` on a private desktop; the
probe modules are kept under `temp/variant-layout-probe/` and are to become checked-in
oracle cases (section 9). Everything else was read from the code; **V** marks a claim verified
by reading the code, **I** one inferred from it that still needs a test.

## Decisions (owner, 2026-11-13)

1. The runtime cell becomes the platform's real `VARIANT`, and **arrays and records go with
   it**: `BRECORD` with a real `IRecordInfo`, and Automation `SAFEARRAY`s.
2. On Windows, `SAFEARRAY`s are allocated by oleaut32; elsewhere by CalcVBA with the identical
   layout and prefixes.
3. No compatibility with CalcVBA's old internal layout. No benchmarking against it: optimise
   later against the correct types. Borrow-instead-of-copy improvements are made as each
   step lands. A temporary VM3 slowdown is acceptable.
4. `ProcRef` (0xFFF0) stays for now as an internal tag (section 3.4), to be revisited. If
   compatibility problems show up, generate real callback thunks so `AddressOf` yields a code
   address as in VBA.
5. Close the `VarPtr` gap now: `VarPtr`, `StrPtr` and ByRef `Declare` arguments use real
   addresses, and writes through them are seen by later reads, in VM3 and the JIT alike.
6. Prepare the shared value crate as part of this work (section 7). CalcDb does not need it
   yet.
7. Excel/VBA oracle probing on this machine is allowed.

The goal is true VBA compatibility, with VM3 and the JIT behaving identically.

## 1. History: why the cell is 16 bytes

| When | Commit / bead | What happened |
|---|---|---|
| 2026-02-26 | `11ac22592` | `PLAN.md:200` proposed a 24-byte `repr(C)` union "for ABI compatibility with COM VARIANT" (the 24 came from a 16-byte Decimal payload, not `BRECORD`). `BRAINSTORM.md:254-260` argued for a non-COM 16-byte cell, four per cache line. |
| 2026-02-26 | `7e0a794f6` | First `variant.rs`: `repr(C, align(16)) { vtype, payload: [u8; 14] }`, the cache-line design. |
| 2026-02-27 | `f944c62d4` | "Align Variant plan and runtime to COM VARIANT layout": today's `vt + reserved1..3 + data`. It removed the cache-line rationale; the text it removed already claimed the Windows `VARIANT` "is 16 bytes". |
| 2026-04-20 | `61dd72a46`, `bd-t8rr.2.3` | The x64 VARIANT/SAFEARRAY fact pack (later deleted) "confirmed" 16 bytes with a probe "derived from the documented field layout"; judging from its wording it left out the `BRECORD` arm. |
| 2026-06-22 | `eaf574ba8` | `docs/spec/OXVBA_REPRESENTATION_LAYOUT_DOCTRINE_V1.md:17-20` states the 16-byte overlay as fact. |
| 2026-07-11 | `a62f773a1`, `bd-59co.2.2.20/.21` | "Exact 16-byte VBA/COM-shaped Variant core" (`variant.rs:178`); the Miri bead treats 16 as given. |
| 2026-11-04 | `736c79301`, `3f034effe` | First correct 24 in the code (`NATIVE_EXPORT_PE_TEMPLATE_V1.md:124`, `vba_record.rs:1792`), worked around rather than fixed. |

No performance, Miri, 32-bit, record or "simulated x64 carrier" reason was recorded for 16
bytes on x64. The one performance argument belonged to the earlier non-COM cell and was
withdrawn by the commit that adopted the COM layout.

## 2. What Excel shows (x64, captured 2026-11-13)

**Cells and strides.** `LenB(LongPtr)` = 8. `VarPtr(a(1)) - VarPtr(a(0))`: Variant 24, Long 4,
String 8, a UDT `{Long, Variant, Integer}` 40.

**Cell bytes** (offset 0 first):

| Value | Bytes 0-23 |
|---|---|
| `CLng(5)` | `0300 0000 0000 0000` `05000000 00000000` `00000000 00000000` |
| `1.5#` | `0500 …` `000000000000F83F` `0000000000000000` |
| `CDec("12345678901234567890.5")` | `0E00 0100 06000000` `396C362F819F4EB1` `0000000000000000`: `wReserved`=vt, scale 1 at 2, sign at 3, `Hi32` at 4, `Lo64` at 8 |
| `True` | vt `&HB`, payload `FFFF` |
| `CVErr(2042)` | vt `&HA`, `scode` `&H800A07FA` |
| Missing `Optional x As Variant` | vt `&HA`, `scode` `&H80020004`, `IsMissing` True |
| `Nothing` | vt `&H9`, null payload; a `Collection` is also `&H9` |

VBA does not clear unused payload bytes: after `v = CDec(...)` then `v = CLng(1)`, bytes 12-15
still held old data. CalcVBA zeroing them is unobservable except through `CopyMemory`, and need
not copy the junk.

**Arrays.** The `SAFEARRAY*` is at offset 8. `Array(1, 2)` and `Dim a() As Variant` are
`vt &H200C`, `fFeatures &H880` (`FADF_HAVEVARTYPE | FADF_VARIANT`), `cbElements` 24, and the
`vt` prefix at `psa - 4` is `&HC`. A `Long()` is `&H2003`, `&H80`, 4, prefix 3. A `String()` is
`&H2008`, `&H180` (`FADF_BSTR`), 8. An unallocated `Long()` in a Variant is `&H2003` with a null
pointer.

**Copies.** `CopyMemory` of 24 bytes between Variants round-trips Double, Decimal and String
(the copy shares the BSTR); 16 bytes is enough for Decimal. Writes through `VarPtr` reach the
variable: a Long, a Variant's payload, a Variant array element, a UDT field. `StrPtr(s) - 4`
holds `LenB(s)`.

**UDTs.** `{Long n; Double d}`: `Len` 12, `LenB` 16. `{Long a; Variant v; Integer b}`: `Len` 30,
`LenB` 40, `v` at 8, `b` at 32. A nested `{Byte x; TWithVar t; Variant arr(1 To 2); String s;
String * 3 f}`: `Len` 90, `LenB` 112, `t` at 8, `arr(1)` at 48, `arr(2)` at 72, `s` at 96.
`VarPtr(fixedString)` gives the address of a temporary, not of the field.

**UDT memory** (captured 2026-11-13, `temp/variant-layout-probe/UdtProbe.bas`): `{Byte; Object; Byte}`
is `Len` 10, `LenB` 24, the Object field an 8-byte pointer at 8 holding `ObjPtr`; `{Byte; Collection}`
`LenB` 16; `{Byte; Long(); Byte}` `LenB` 24, the dynamic-array field an 8-byte `SAFEARRAY*` at 8;
a `f(0 To 1, 0 To 2) As Long` field stores `f(0,0)` at 4, `f(1,0)` at 8, `f(0,1)` at 12 (first
dimension fastest); `{Byte; String * 3; Byte; Long}` puts the string at 1, the Byte at 7, the Long at
8 (`LenB` 12). A dynamic array of a UDT has `fFeatures` 0, no `vt` prefix and no `IRecordInfo`;
a fixed one `&H12` (`FADF_STATIC | FADF_FIXEDSIZE`); `cbElements` = `LenB` of the UDT.

**SAFEARRAYs** (captured 2026-11-14, `temp/variant-layout-probe/arr6/ArrProbe.bas`): elements are
stored first dimension fastest (`f(0 To 1, 0 To 2) As Long`: `f(1,0)` at 4, `f(0,1)` at 8; three
dimensions alike; UDT and Variant arrays too), and `For Each` walks that memory order (`00 10 01 11
02 12`). `rgsabound` is reversed: `rgsabound[0]` describes the last dimension. `fFeatures`: a fixed
typed array `&H92` (`HAVEVARTYPE | FIXEDSIZE | STATIC`, local or module-level), a dynamic one `&H80`,
Variant `&H880` (`| FADF_VARIANT`), String `&H180` (`| FADF_BSTR`), a UDT array `&H12` with no `vt`
prefix; the `vt` prefix is the element type (`&H3`, `&H11`, `&HC`, `&H8`). `cLocks` is 0 at rest.
`ReDim Preserve` keeps the descriptor's flags; assigning a fixed array to a Variant copies it into a
dynamic (`&H80`) array.

**Records in Variants.** A `Type` from a standard module cannot be put in a Variant at all:
"Only user-defined types defined in public object modules can be coerced to or from a variant
or passed to late-bound functions" (compile error). In Excel VBA, `VT_RECORD` arises only from
type-library records (and public UDTs of referenced libraries).

**ByRef Variant parameters** (`Sub P(v As Variant)`):

| Argument | Callee's `v` |
|---|---|
| A Variant variable or Variant array element | The caller's own cell (`VarPtr` equal) |
| A typed variable, typed array element or UDT field (Long, String, Double, Boolean) | A `VT_BYREF \| vt` cell whose pointer is the storage itself (`&H4003`, `&H4008`, `&H4005`, `&H400B`) |
| A typed array | `VT_BYREF \| VT_ARRAY \| vt` (`&H6003`) |
| An `As Object` variable | `&H4009` pointing at the variable |
| An `As Collection` variable | `&H4009` pointing at a temporary holding the same pointer; `Set` through it is copied back |
| An expression `n + 0`, or `(n)` | A plain copy (`&H3`) |
| The same cell passed on to a nested call | The same cell |

Assignment through such a reference coerces to the target's type: `"12"` to a Long gives 12,
`2.5` gives 2 and `3.5` gives 4 (banker's rounding), `"abc"` raises 13, `Null` 94 and `1E20` 6,
each leaving the target unchanged. `TypeName`/`VarType` see through the reference (`Long`, 3).

So VBA's own runtime cells hold `VT_BYREF` values. That is the model CalcVBA adopts for ByRef
binding, which is also what COM receives, with no conversion.

## 3. Target layout

| Offset (64-bit) | Offset (32-bit/wasm32) | Field |
|---|---|---|
| 0 | 0 | `vt: u16` (for `VT_DECIMAL`, `DECIMAL.wReserved`) |
| 2, 4, 6 | 2, 4, 6 | `wReserved1..3` (for `VT_DECIMAL`: `scale`, `sign`, `Hi32`) |
| 8 | 8 | union: `llVal`, `dblVal`, `cyVal`, `date`, `bstrVal`, `punkVal`, `pdispVal`, `parray`, `byref`, `scode`, `boolVal`, …; `DECIMAL.Lo64` |
| 8, 16 | 8, 12 | `BRECORD { pvRecord, pRecInfo }` |
| size 24, align 8 | size 16, align 8 | |

### 3.1 The cell definition

| Option | For | Against |
|---|---|---|
| A. Widen the sealed byte carrier to `[u8; 2 * size_of::<usize>()]` | Smallest diff | Pointers stay exposed-provenance `u64`s (`variant.rs:344-357`); 32-bit stays a fiction. |
| B. A real `#[repr(C)]` union with typed fields, and an outer union with `DECIMAL` | Native-width pointers with provenance; 32-bit and wasm32 correct by construction; field-for-field the platform header; Miri strict provenance works | Larger diff in `variant.rs` |
| C. `windows_sys::VARIANT` on Windows, own type elsewhere | No layout of our own on Windows | Two truths; Drop/Clone would differ by platform |

**Choice: B**, one portable definition, with compile-time asserts on Windows that size and every
field offset equal `windows_sys::Win32::System::Variant::VARIANT`.

*As built (step 4a):* the cell has the platform size and layout, but the payload stays the sealed
byte carrier: the existing eight bytes plus a zeroed union tail (`BRECORD.pRecInfo` on 64-bit,
empty on 32-bit), with pointers stored at native width in the low bytes. That gives the exact
layout and correct 32-bit cells with a small diff. The typed union (B's provenance benefit) is
done when the value types move into `calcvba-automation`, after records and arrays (steps 5-6)
have rewritten the pointer payloads. `Variant` stays
`repr(transparent)` over it. Addresses that VBA code sees as integers (`VarPtr`, `StrPtr`,
`ObjPtr`) use `expose_provenance` / `with_exposed_provenance` at that boundary only.

### 3.2 Records

*Revised 2026-11-13 after the UDT probe (section 2).* VBA itself never uses `IRecordInfo` for its own
`Type`s: a UDT value is plain memory in VBA's layout, cannot enter a Variant, and UDT arrays are plain
SAFEARRAYs without `FADF_RECORD`. So step 5 is: (a) UDT memory in VBA's layout (pointer-sized
Object and dynamic-array fields, first-dimension-fastest fixed arrays); (b) `VT_RECORD` cells, which
only type-library records from COM produce, as real `BRECORD`s; (c) the compile error for a `Type`
in a Variant. A CalcVBA `IRecordInfo` for VBA `Type`s is needed only where CalcVBA exposes a public
UDT through COM, and is not part of step 5. The text below is the original design.

`VT_RECORD` holds `pvRecord` (the record data in Automation layout) and `pRecInfo` (a real
`IRecordInfo`). Today's boxed `RecordPayload::{Com, Vba}` (`variant.rs:372-404`) and the
two-layout split (`vba_record.rs:514-523` vs `:1788-1843`; Variant width is the only
difference) are deleted.

- Typelib records keep the OS `IRecordInfo` (`GetRecordInfoFromGuids`,
  `windows_variant.rs:1687`).
- VBA `Type`s get CalcVBA's `IRecordInfo`, which exists on Windows today
  (`automation_record.rs:111-413`) and becomes portable, built from `VbaRecordLayout`.
- A VBA `Type` value (a local, a field, an array element) is its Automation-layout bytes in
  place, exactly as VBA stores it. Excel never puts a standard-module `Type` in a Variant
  (section 2), so the `IRecordInfo` for VBA `Type`s is needed for typed `SAFEARRAY`s of UDTs, for
  `Declare` and COM parameters typed as the UDT, and for public UDTs of referenced CalcVBA
  projects. Assigning a standard-module `Type` to a Variant must be a compile error, as in
  VBA.

### 3.3 Off Windows: the portable COM stand-in

`IUnknown`, `IDispatch` and `IRecordInfo` are CalcVBA's vtables with the Windows layout. First,
`RawRuntimeIUnknownVtbl` (`object_ref.rs:725-731`) changes from `extern "C"` with
`iid: RuntimeGuid` by value to `extern "system"` with `*const GUID` (V); `HostObject` uses the
same table (`host-api/src/object.rs:532-558`, V). Then a project object can sit in `punkVal`
and be handed to foreign code.

### 3.4 Tags

| Tag | Today (V) | Target |
|---|---|---|
| Automation scalars, `VT_BSTR`, `VT_DISPATCH`, `VT_ERROR`, `VT_DECIMAL` | Real values | Unchanged |
| `VT_UNKNOWN` (0x0D) | Decodes to `Object` (`variant.rs:50`) | Distinct |
| `VT_RECORD` | Boxed CalcVBA payload | 3.2 |
| `ArrayVariant` 0x200C | The only array tag; element type in the `SAFEARRAY` or in `reserved1` (`variant.rs:439-452`) | `VT_ARRAY \| vt`; unallocated typed arrays are `VT_ARRAY \| vt` with null `parray` |
| `VT_BYREF \| vt` | Never in runtime cells | **In runtime cells**, as in VBA (section 2): ByRef binding of a typed variable, element or field to a Variant parameter. Reads and writes go through; writes coerce to the target type. |
| `ProcRef` 0xFFF0 | AddressOf procedure index (`variant.rs:615-627`) | Stays internal for now (decision 4): never in an address-exposed cell, an array or a record; every boundary refuses it with a VBA error. To revisit; real thunks if compatibility needs them. |

## 4. Address-of and storage stability

Today every `VarPtr`/`StrPtr` result and every ByRef `Declare` argument is a copy in a
side buffer (a pin in a process registry, or a boxed cell in the HAL), with write-back only
to simple variables and only when the pointer expression is written directly in the call (V,
`pointer_helpers.rs:1534-1581`, `vm3/src/lib.rs:1818-1834, 4952-5119`, `jit/helpers.rs:4660-4956`).
The obstacle is not moving storage: VM3 and the generic JIT read every operand as a deep clone
(`vm3/src/lib.rs:5354-5374`), so the helpers never see the slot.

**One address-of primitive, shared by both backends.**
`OxInst::AddrOf { dst, place_path, kind }` (base place + field chain + element indices),
lowered from `VarPtr`, `StrPtr`, `ObjPtr` and every ByRef native argument, and backed by one
runtime function `place_address(slot: *mut VARIANT, path) -> *mut u8`:

| Kind | Address |
|---|---|
| Variant | the cell |
| Typed scalar | `&cell.payload` (offset 8) |
| String | `&cell.bstrVal`; `StrPtr` reads `cell.bstrVal` |
| UDT | `pvRecord` + Automation field offset per field |
| Array | `&cell.parray` |
| Element | `pvData + linear index × cbElements`, bounds-checked (error 9) |

VM3 calls it after `resolve`, the JIT after `slot_mut`, so both produce the same address for
globals (one allocation) and stable addresses for locals.

**Stable storage** (V for today's shape):

| Storage | VM3 today | JIT today | Change |
|---|---|---|---|
| Locals | `Frame.locals: Vec<Variant>`, never resized | `JitFrame.locals: Vec<Variant>` | `Box<[UnsafeCell<Variant>]>`; never hold `&`/`&mut` across a native call |
| ByRef params | alias to caller `Loc` | `SlotAlias` | `VT_BYREF` cells (section 2) for typed targets; the caller's cell for Variant targets |
| Temporaries | `HashMap<usize, Variant>`, moves on rehash | `Vec<Variant>` | VM3 to `Vec`, sized from `func.temps`; released at `StmtBoundary` (VBA's statement lifetime) |
| Globals | `programs[p].globals: Vec<Variant>` | same store | Never resized after load |
| Class fields | `RefCell<BTreeMap<i32, Variant>>`; assigning Empty removes the entry | same | `Box<[Variant]>` by field ordinal, Empty kept |
| Array elements | runtime `SafeArray` | same | oleaut-owned `pvData`; addresses change only on `ReDim`, as in VBA |
| UDT fields | canonical layout ≠ Automation | same | Automation layout in place (3.2) |
| Typed-tier slots | `RawActivation.slots: [ScalarBits; 128]` | `PhysicalSlots::Stack` | Functions using `AddrOf` stay on the generic tier at first; then address-taken slots become real memory in the typed tiers |

The pin registry, `lookup_pointer`, `free_pins`, `PtrWritebackKind`, `DeclarePtrWriteback` and
the binder's write-back detection (`calcvba-bind/src/call.rs:1019-1064`) are deleted.
`TrackedBstrAccountingToken` and the live BSTR counters need a redesign, because native code
may now free or replace runtime BSTRs legitimately.

## 5. The interop sweep: optimal approach at each point

General rules, now that the layouts agree:

- **Borrow** a runtime cell for a ByVal `[in]` argument (bit-copy into `rgvarg`/the call frame,
  never cleared by the callee).
- **Point** at the runtime storage for ByRef: `VT_BYREF | VT_VARIANT` to the cell, or
  `VT_BYREF | vt` to the payload of a typed variable, as VBA does.
- **Adopt** results by move into the destination cell: no copy and clear.
- **Copy** only where VBA does: parenthesised or expression arguments, ByVal parameters the
  callee assigns, ANSI conversions for `Declare`, coercion to a declared type, and QI to a
  declared interface.
- One marshalling layer: VARIANT to VARIANT. `ComValue`, `DynamicValue`, `ComInvokeValue` and
  the legacy `i32` token transport are deleted (`calcvba-com/src/model.rs`,
  `dynamic_object.rs`, `windows_invoke.rs:867, 978, 1072`, `compat.rs`). This also fixes lost
  subtypes: today Integer and Byte go out as `VT_I4` and come back as Long, and Single comes
  back as Double (`model.rs:103-216`, `windows_variant.rs:2066-2079, 2333`,
  `windows_vtable.rs:1154, 1456`, V).

### 5.1 COM client (VBA calls out)

CalcVBA has two client stacks (V): stack A (VM3 and the generic JIT, through `ComHal` into
`windows_bridge.rs`, `windows_invoke.rs`, `windows_vtable.rs`, `windows_variant.rs`, with
foreign objects as `i32` handles into a bindings map) and stack B (the typed host stack,
`calcvba_host_api::HostObject` into `typed_slots/*`), which already borrows argument views,
uses real `VT_BYREF` views, calls `pfnDeferredFillIn`, and enumerates lazily. **Stack B's model
becomes the one marshaller.**

| Point | Today (V) | Optimal | Copies that stay | VM3/JIT |
|---|---|---|---|---|
| Late-bound `Invoke` (`vm3/lib.rs:4758`, `jit/helpers.rs:4508-4653`, `windows_bridge.rs:922-1147`) | Each argument read as a copy, then `DynamicValue` → `ComValue` → fresh VARIANT; BSTRs reallocated, arrays rebuilt per element; `GetIDsOfNames` per call; retry with `PROPERTYGET` re-marshals; ByRef supports Long only (`windows_invoke.rs:727-741`); passing `Nothing` reaches an `.expect()` (`dynamic_object.rs:93`, `model.rs:286`) | Borrowed `rgvarg` for ByVal; `VT_BYREF \| VT_VARIANT` to the cell or `VT_BYREF \| vt` to typed storage for ByRef; result adopted into the destination; DISPID cache per object and name; one `Invoke` with `METHOD \| PROPERTYGET` | Expression/parenthesised arguments; fixed-length strings | Shared HAL today; the JIT write-back skips VM3's For-Each array lock check (`helpers.rs:4644` vs `lib.rs:5377-5388`), and the JIT refuses constant arguments (`lowering.rs:2645`). Both go away with pointer-into-slot. |
| Early-bound vtable (`windows_vtable.rs:316-535`, `windows_invoke.rs:3222`) | Strings go through `to_string` → `SysAllocString`, truncating at NUL and losing lone surrogates (`:689-708`, `:885-907`); a boxed cell per ByRef; ByRef writes discarded on failure HRESULT (`:502-504`); `[lcid]` synthesised as 0 | `[in] BSTR` = the runtime BSTR; ByRef = `&cell.payload`; retval written into the destination cell's payload, then `vt` set; ByRef record = `pvRecord` of the variable | QI to the declared IID; Variant-content coercion to a declared type | Shared helper; stack B's typed path is a third marshaller, folded in |
| Property Let/Set, default members, CallByName (`windows_invoke.rs:1252-1571`, `vm3/lib.rs:2578-2616`, `jit/helpers.rs:4999-5100`) | Arguments silently dropped when `requires_argument` is false (`:1294-1329`) | As above; `Set` passes the IDispatch; excess arguments raise 450 | QI for `Set` when the variable holds another interface | Error construction differs only (5 in both) |
| For Each over COM (`windows_variant.rs:349-431`) | Enumerator drained eagerly into a `SafeArray`; any `VT_UNKNOWN` result that is an `IEnumVARIANT` becomes an array | Lazy: `Next(1, &loopvar_cell, &fetched)`, as stack B | QI for a typed loop variable | VM3 uses `Fault::from_hal`, the JIT error 13 by default (`helpers.rs:7096-7105`): unify |
| Events/WithEvents (`windows_connection_point.rs`, `vm3/lib.rs:2375, 3949-4064`) | One Advise per handled DISPID; handlers queued and run after the source's `Invoke` returns; ByRef ignored except one Boolean; **the JIT never subscribes** (`helpers.rs:3291-3350`) | One sink per WithEvents variable covering all DISPIDs; handler runs synchronously inside `Invoke`; ByRef parameters are views on `rgvarg` | Coercion to the handler's declared type | **Divergent: fix in the JIT** |
| CreateObject/GetObject/New/`Is`/`ObjPtr` (`com.rs:247-395`, `windows_client.rs:245-343`) | Objects are `i32` handles; bindings never released before state reset (I); `GetObject` ignores `class` | Interface pointer in `punkVal`/`pdispVal`; `Is` compares QI(IUnknown); `Set x = Nothing` releases; `New` uses the coclass CLSID | None | Shared |
| Typelib records (`windows_variant.rs:145-317, 1346-1684`) | `RecordCreateCopy` in, `deep_clone` out, `PutField` per field; 1-D record arrays lose their LBound | `pvRecord` borrowed; record `SAFEARRAY` passed as `&cell.parray` | `RecordCopy` for ByVal; `IsMatchingType` failure | Shared |
| Arrays (`windows_variant.rs:1218-1300, 1949-1994`) | Variant arrays rebuilt with `SafeArrayCreateVector(..., 0, n)`, losing LBound; a legacy `VT_I4` token fallback | `cell.parray` (ByVal view) or `&cell.parray` (ByRef); the callee's `SafeArrayRedim`/`Destroy` is legitimate | Locked arrays raise 10 (via `fLocks`) | Shared |
| Project objects passed to COM (`windows_runtime_object.rs:33`) | A wrapper whose `Invoke` returns `DISP_E_MEMBERNOTFOUND`, cached until reset, delaying `Class_Terminate` | The object's own COM-correct IDispatch (3.3) | None | Shared |

### 5.2 Declare and pointer helpers

| Point | Today (V) | Optimal | Copies that stay |
|---|---|---|---|
| ByVal scalar (`dynlink.rs:1217-1245`) | `variant_i32` truncates Double with `as i32` | The coerced payload read from the cell | None |
| ByRef scalar (`dynlink.rs:824-956`) | `Box<T>` copy, written back afterwards | `&cell.payload` | None; a typed mismatch is a compile error in VBA |
| ByVal/ByRef String (`dynlink.rs:878-899, 1246-1318`) | ByVal: a plain byte buffer with no BSTR prefix; `vbNullString` becomes `""`; conversion via lossy `as_str` | An ANSI BSTR temporary (NULL for a null BSTR); after the call, convert back and replace `cell.bstrVal` in place; ByRef passes `&temp` and adopts what the callee left | The ANSI conversion and copy-back (VBA semantics) |
| ByRef Variant (`dynlink.rs:1116-1137`) | `ComValue` → boxed VARIANT; Objects refused | The cell itself | None |
| Arrays (`dynlink.rs:934-999`) | `SafeArrayCreate` + `SafeArrayPutElement` per element, read back per element | `&cell.parray` | String arrays and UDT arrays with strings: ANSI copy (to confirm with Excel) |
| Records / `As Any` (`dynlink.rs:1073-1147`) | ANSI projection for every record | `pvRecord` when the record (recursively) has no strings; real address for scalars and elements | ANSI projection with copy-back when it has strings |
| Array element ByRef | A temporary plus write-back; `VarPtr(a(i))` ignores the index (`calcvba-bind/src/call.rs:1025-1033`) | `pvData + offset` | None |
| ByVal Object / ByVal Variant | Fall back to an `i32` (`dynlink.rs:1266`) | The interface pointer; on x64 a pointer to a VARIANT copy | The VARIANT copy for ByVal Variant |
| Unix FFI (`dynlink.rs:707-790, 1149-1192`) | ByRef refused | The same direct-address scheme | ANSI/UTF-16 conversion as the platform requires |
| `VarPtr`/`StrPtr`/`ObjPtr`/`VarPtrArray` (`pointer_helpers.rs`) | Pins of copies; `ObjPtr` already real | Section 4 | Statement-lifetime temporaries for r-values (`StrPtr("lit")`) |
| `AddressOf` (`callback_thunks.rs`) | Windows x64 only; 32 fixed thunks; only for `CallWindowProc` (`vm3/lib.rs:5167-5177`); **not wired in the JIT** (`helpers.rs:4660-4904`) | JIT parity with VM3 now; real per-procedure thunks when decision 4 is revisited | None |
| Call preparation (`windows_ffi_bridge.rs:149-181`) | A libffi CIF built on every call | One prepared CIF per call site, as AOT does (`native-template/src/foreign.rs:55-140`) | None |

`interop_plan.rs` (identity and verification only, x64 hard-coded at `:277`) gains a per-parameter
marshal class (Direct, AnsiStr, AnsiRecord, ArrayPtr, Callback) and an architecture, and is
built once for VM3, the JIT and AOT; today VM3 and the JIT each build it.

*As built 2026-11-20.* The per-`Declare` plan VM3 and the JIT share is the HAL's
`declare::DeclarePlan` (library, entry point, CIF and result shape, prepared once per descriptor
and cached; the per-argument marshal class follows from the parameter type and the argument's
cell). `calcvba_runtime::interop_plan`, which both backends built and then discarded, is
deleted, with its x64 hard-coding. AOT keeps its per-call-site CIF (`native-template/src/foreign.rs`).

The AOT native lane already passes real slot addresses and real BSTRs (`jit/native_values.rs:1196-1366`,
`native-template/src/foreign.rs:200-264`); it is the model for VM3 and the generic JIT.

### 5.3 Inbound: native exports, COM servers, hosting

| Point | Today (V) | Optimal | Copies that stay | VM3/JIT |
|---|---|---|---|---|
| Native export ABI (`jit/native.rs:690-830, 1718-2130`) | Already real VARIANT cells; ByRef binds the caller's pointer; result moved out | Unchanged; literal 24s become shared constants; assigning to a ByRef Variant holding `VT_BYREF` writes through (today it replaces the reference, `values.rs:109-127`, I) | ByVal Variant/String parameters the body assigns; `VariantCopyInd` of `VT_BYREF` inputs; ANSI/UTF-8 import | JIT only by design |
| Native template runtime services (`native-template/src/services.rs:233-505`, `members.rs:186-330`) | Native cell → runtime `Variant` → `ComValue` → native cell: about three copies per string; arrays via `SafeArrayGetElement` per element | `read` borrows the cell (after `VT_BYREF` deref); `write` moves; arrays are the same oleaut `SAFEARRAY` | ANSI string arrays; coercion | AOT only |
| Project objects returned from exports (`services.rs:444-451`, `classes.rs:12-19`) | A compat pointer with three vtable slots in a `VT_DISPATCH` cell | The object's COM-correct IDispatch (3.3) | None | — |
| COM EXE server (`native-template/src/server.rs:93-256`) | `DispInvoke` over the compiled vtable and type info | Keep | None | AOT only |
| COM DLL server (`calcvba-comhost/src/lib.rs:1060-1300, 3720-3800, 4109-4271`) | `VARIANT` → `ComValue` → `Variant` (subtypes lost); **named arguments dropped** (`:1110-1118`); write-back index wrong with named arguments (I); a new wrapper per returned object, so `Is` fails (I); **VM3 only** (`calcvba-engine/src/engine.rs:766-767`) | `DispInvoke` over a generated vtable and typelib, as the EXE server; ByRef Variant formals bound to `pvarVal`; ByVal borrowed; results moved into `pVarResult`; one wrapper per object; route through `calcvba-host`'s `Session` so the JIT runs it too | Typed byref of a different `vt` (oleaut reports a type mismatch) | **Divergent: admit the JIT** |
| Host/embedding API (`host-api/src/value.rs:97-168, 306+`, `rt-abi/src/host_entry/activation.rs:186-347`, `calcvba-host/src/lib.rs:828-1003`) | `Value` is a declared-type carrier, not a second Variant; ByRef copied in and back; results cloned via `retain_bits` although `take_result` exists | `Value` reuses the shared `BStr`/`SafeArray`/`Variant`; `ValueSlot::Record` becomes `pvRecord` + `IRecordInfo`; ByRef `Variant`/`String` arguments alias the host's cell; results by `take_result` | ByVal arguments the body assigns; typed coercion | Shared frames (`RawActivation`) |
| Wire encoding (`variant.rs:307-341, 482-563`) | `[u8; 16]`; used only by `pointer_helpers.rs` and tests | A validated decoder for tests and debugging at `[u8; size_of::<VARIANT>()]`; `pointer_helpers` copies cells directly | None | — |
| Built-ins (Collection `collection.rs:43-52`, Dictionary as VBA source, `Err`) | Store runtime Variants directly | Follow the type | None | Shared |
| wasm32 | VM3 only; no Variant crosses to JS | 16-byte cell with native-width pointers | None | VM3 only on wasm |

## 6. Defects found by the sweep

These are bugs against VBA independent of the layout, found while reading. Most are fixed by
the steps below; each is filed as a bead so none is lost:

1. A stored `VarPtr` result used twice writes into freed memory: pins are freed at the first
   `Declare` that receives the address (`vm3/lib.rs:5013, 5117`, `jit/helpers.rs:4806-4811`, I).
2. Boxed ByRef/`As Any` cells and pins are as small as the declared type, so
   `CopyMemory arr(0), src, 16` writes past them (`dynlink.rs:825-833, 1073-1107`,
   `pointer_helpers.rs:1274-1285`, I).
3. `VarPtr(a(i))` ignores `i` (`calcvba-bind/src/call.rs:1025-1033`, V).
4. `vbNullString` to `ByVal As String` passes `""`, not NULL (`dynlink.rs:1252-1257`, V).
5. `ByVal` Object and `ByVal` Variant to `Declare` pass an `i32` (`dynlink.rs:1266`, V).
6. `ComValue` loses Integer/Byte/SignedByte/UnsignedInteger and Single subtypes in both
   directions (V).
7. Early-bound `[in] BSTR` is truncated at an embedded NUL (`windows_vtable.rs:689-708`, V).
8. Passing `Nothing` to a late-bound call reaches an `.expect()` (V for the chain).
9. COM objects are never released before state reset (I).
10. Late-bound ByRef supports only `Long` (V).
11. 1-D Variant and record arrays passed to COM lose their LBound (V).
12. The JIT never subscribes WithEvents to COM sources (V).
13. The JIT has no `AddressOf` registration (V).
14. The COM DLL server drops named arguments (V) and runs VM3 only (V).
15. Each returned project object gets a fresh COM wrapper, breaking `Is` in clients (I).
16. Off Windows, `StrPtr` pins a buffer without a length prefix (`pointer_helpers.rs:1522-1526`, V).
17. `BStr::as_str` (lossy UTF-16) on the Declare ANSI path and about 20 library sites (V).
18. The JIT takes 15.2 s on the `udt_nested_arrays` bench fixture, VM3 39 ms (measured).

## 7. The shared value crate: `calcvba-automation`

Moves out of `calcvba-runtime` (dependency evidence from each file's `use` lines, V):

- `VarType` (with `VT_UNKNOWN`, `VT_ARRAY | vt`, `VT_BYREF | vt`), the union cell, the owning
  `Variant` (Drop, Clone, move), and the validated decoder.
- `bstr.rs` in full.
- The `SAFEARRAY` descriptor, bounds, element access, and oleaut or portable allocation,
  including record arrays through `IRecordInfo*`.
- `abi`: `VARIANT_SIZE`, `VARIANT_ALIGN`, `VT_OFFSET`, `PAYLOAD_OFFSET`, `RECINFO_OFFSET`.
- A COM core: `GUID`; `IUnknownVtbl`, `IDispatchVtbl`, `IRecordInfoVtbl` (`extern "system"`,
  `*const GUID`); a ref-counted `UnknownRef`.
- The portable `IRecordInfo`, from `automation_record.rs`, driven by a field-descriptor
  schema.
- `Decimal96`, `CurrencyValue`, `F64Value`.
- The `live_counters` and `owning_boundary` test hooks, behind features.

Stays in `calcvba-runtime`: `CompatObjectBase`, project instances and termination,
`object_owner`, `collection`; `VbaRecordLayout`/`VbaRecord` semantics, which build the shared
`IRecordInfo`; the `ProcRef` extension; VBA array helpers; `coerce`, arithmetic, string
compare, dates; `pointer_helpers`, `call_frame`, `interop_plan`, `builtins`, `callback_thunks`.
`com_record.rs` is deleted. `calcvba-runtime` re-exports the shared types so existing paths
keep working for DnaCalc. Today `Variant`, `SafeArray`, `VbaRecord`, `ObjectRef` and `BStr`
form one dependency cycle; it breaks once records are `BRECORD` and arrays carry `IRecordInfo*`,
because the shared crate then needs only the `IRecordInfo` interface. `Variant` stays `!Send`.

*As built 2026-11-20 (dc-yqq0.12).* `calcvba-automation` now holds the values: `variant`
(`VarType`, `VariantData`, `VariantCore`, the owning `Variant`), `bstr`, `safe_array`,
`com_record`, `vba_record` (UDT layouts and record memory), `object_ref` (`ObjectRef`, one COM
reference: `AddRef` on clone, `Release` on drop, and `RawRuntimeIUnknown`), `decimal`,
`value_types` (Currency, F64), `live_counters` (feature `live-counters`) and, on Windows,
`automation_record`. `calcvba-runtime` re-exports each module at its old path
(`calcvba_runtime::variant`, `::bstr`, `::safe_array`, ...), so DnaCalc's paths are unchanged.
Two departures from the list above: `vba_record` moved too, because the engine's UDT cell
(`VT_RECORD` with a boxed `VbaRecord` and a null `pRecInfo`) and UDT arrays (the layout in the
`pRecInfo` position) still need it for drop and clone; and the project-object half of
`ObjectRef` (compat identity, class descriptor, fields, native collection state, termination)
stays in `calcvba-runtime` as the `ObjectRefExt` trait, which callers import. The payload is a
typed `#[repr(C)]` union (`bytes`, one `pointer`, `BRECORD`): pointers are stored and loaded as
pointers, so the cell keeps their provenance, and the byte carrier with exposed provenance is
gone. Only the trusted wire decoders (`Variant::from_trusted_wire_bytes`,
`Variant::adopt_automation`, for bytes from `to_wire_bytes` or a foreign callee) rebuild
pointers with `with_exposed_provenance`, and `to_wire_bytes` exposes the pointers it writes.
Checks: Linux, `x86_64-pc-windows-msvc`, `i686-pc-windows-msvc` and `wasm32-unknown-unknown`.
Miri (`scripts/run-miri.sh`, 2026-11-20 at 796ab175): calcvba-automation and calcvba-runtime pass with no
integer-to-pointer warnings. Tests take cells through `Variant::from_trusted_cell` (provenance kept); the one
test of the address-only wire decoder is skipped under Miri.

DnaCalc (`calc-vba`, `calc-host-vba`, pinned at `219403627`) needs, when it moves its pin:
`VarType::ArrayVariant` checks (`calc-vba/src/runtime/mod.rs:644, 806`) replaced by an array
predicate, and the new crate at the same revision. Its matches on `VarType` already have
catch-all arms. CalcDb's stage-0 plan (`CalcDb/docs/book/00-stage0-plan.md:13, 159`) already
defines the canonical VARIANT as the platform ABI's.

## 8. Migration order

Tracked in DnaCalc as epic `dc-yqq0`; step *n* is `dc-yqq0.n`. Defect 17's library part is
`dc-yqq0.11`, defect 18 is `dc-cvvw`; every other defect in section 6 is named in the step
bead that fixes it.

Each step builds and passes `./scripts/check.ps1`, and keeps VM3 and the JIT in agreement:
both use one `Variant` type, and the generic JIT stores no Variant offsets of its own
(`lowering.rs` passes descriptors to Rust helpers taking `*mut Variant`, V).

1. **Oracle cases.** Check in the section 2 probes as Excel oracle cases that also run under
   VM3 and the JIT, with today's CalcVBA failures recorded as known differences.
2. **The shared crate and constants.** Create `calcvba-automation` with the `abi` constants
   and the COM core types; the native/AOT JIT (`native.rs:98, 593, 624, 1447, 1487-1517, 1568,
   1908`, `native_values.rs:806, 1316`) and `native-template/src/foreign.rs:127` use them.
3. **COM-correct vtables.** `extern "system"`, `REFIID` by pointer, for every runtime and
   `HostObject` vtable.
4. **The cell.** Platform size (4a), `VT_ARRAY | vt` tags (4b: the cell stores the raw
   `VARTYPE`, `vtype()` still classifies every array as `ArrayVariant`), the wire decoder, size
   and offset tests, specs corrected. `VT_BYREF` cells moved to step 7, where ByRef binding and
   address-of change together. `VT_UNKNOWN` moved to step 8: only the COM marshaller produces and
   consumes it, and step 8 rewrites that marshaller
   (`CALCVBA_REPRESENTATION_LAYOUT_DOCTRINE_V1.md:17-20`, `VBA_TYPE_SYSTEM_V1.md`,
   `CALCVBA_POINTER_HELPERS_CONTRACT_V1.md`). VM3 hot paths move from clone to borrow as they
   are touched. Miri on `calcvba-runtime`, `calcvba-automation`, `calcvba-jit` and the
   `calcvba-com` mock (`scripts/run-miri.sh`).
5. **Records** (revised, see 3.2). 5a: UDT memory in VBA's layout (pointer-sized Object and
   dynamic-array fields; the duplicate `automation_shape` goes). Element order moved to step 6:
   VM3's `flat_index` is C-order (last dimension fastest) for every array, so multi-dimensional
   SAFEARRAYs and fixed-array fields change together there. 5b: `VT_RECORD` cells as real `BRECORD`s with oleaut's protocol (measured: `VariantClear`
   calls `RecordClear`, frees `pvRecord` with `CoTaskMemFree` and `Release`s; `VariantCopy` calls
   `GetSize`, allocates, `RecordCopy`, `AddRef`), replacing `ComRecord`. 5c: the compile error for a
   standard-module `Type` in a Variant, a ByVal Variant or a late-bound argument.
   *As built 2026-11-14.* 5b: a `VT_RECORD` cell is the `BRECORD` itself (`pvRecord` in the first
   eight union bytes, `pRecInfo` after it); `ComRecord` owns task-allocator memory and one
   `IRecordInfo` reference and copies and clears exactly as `VariantCopy`/`VariantClear` do, so a
   cell can go to oleaut32 unchanged. An engine UDT value in a cell (internal only, since VBA
   refuses it) is a `VT_RECORD` with a null `pRecInfo` and a boxed `VbaRecord` in `pvRecord`.
   5c (Excel probe `temp/variant-layout-probe/udtvar`, 17 cases): every conversion of a project
   `Type` to or from a Variant is that compile error: `v = t`, `t = v`, ByVal/ByRef/Optional
   Variant and ParamArray parameters, late-bound and `Collection.Add` arguments, `Array(t)`, a
   Variant function result, a Variant array element, and `TypeName`/`VarType`/`IsEmpty`. An
   operator on a UDT (`"x" & t`) is a compile-time Type mismatch; `Len`/`LenB` and UDT copies bind.
6. **SAFEARRAYs.** oleaut32 allocation on Windows, the standard prefix elsewhere; VM3 and the JIT
   re-read `pvData` after every foreign call. UDT arrays as VBA has them: `fFeatures` 0 (dynamic) or
   `FADF_STATIC | FADF_FIXEDSIZE` (fixed), no `vt` prefix, no `IRecordInfo`; the record layout
   pointer CalcVBA keeps at `psa - 8` today moves out of the descriptor. Elements of every
   multi-dimensional array, and of fixed-array UDT fields, stored first dimension fastest as VBA
   does (today C-order); `For Each` order and the boundary conversions follow.
   *As built 2026-11-14 (6a, element order).* Every array stores the first dimension fastest and
   its `rgsabound` lists the last dimension first, as the Excel capture shows; `SafeArray::bounds`
   still returns declared order. The one index rule lives in `calcvba_runtime::safe_array`
   (`element_index`, `element_subscripts`, `advance_subscripts`, `preserved_element_index`), and
   VM3, the JIT, `calcvba-rt-abi`, the COM boundary and the pointer helpers use it instead of
   their own row-major folds (three `ReDim Preserve` remaps among them). `For Each` is storage
   order, so the enumeration remap is gone, and so is the Office record projection's reorder of
   fixed-array fields. `GetAllSettings` stores all keys, then all values. The native template
   already walked OS order and needed no change. Hosts that hand CalcVBA row-major cells (DnaCalc's
   range values) must place `a(r, c)` at `r + c * rows`. Not yet visible from VBA code: element
   `VarPtr` still returns a pinned copy until step 7.
   *As built 2026-11-14 (6b, descriptors).* A descriptor is oleaut32's: the header, `rgsabound`,
   and the 16 hidden bytes before it, with the vt at `psa-4` (`FADF_HAVEVARTYPE`) or the IID at
   `psa-16` (`FADF_HAVEIID`). On Windows `SafeArrayAllocDescriptorEx`, `SafeArrayAllocData` and
   `SafeArrayDestroy` allocate and free it, so a callee may `SafeArrayRedim` or destroy a
   CalcVBA array, and an array a callee creates is adopted as it is; elsewhere the runtime lays
   out the same bytes. The private owner prefix (magic, allocation rank, layout pointer) is
   gone. `fFeatures` are VBA's (Excel probe `temp/variant-layout-probe/arr6b`): typed
   `&H80`, String `&H180`, Variant `&H880`, object and class arrays `VT_DISPATCH` with
   `FADF_HAVEIID` and IID_IDispatch (`&H440`; until now they were Variant arrays), UDT arrays `0`
   with no vt and no `IRecordInfo`, and `FADF_STATIC | FADF_FIXEDSIZE` added on a fixed-size
   array (`&H92`, `&H892`, `&H12`). An array assigned into a variable takes that variable's
   storage kind, so `v = fixedArray` is dynamic (`&H80`) on both backends. A UDT array's record
   layout is no longer in the descriptor: the `SafeArray` handle carries it, and the cell keeps
   it in the `pRecInfo` position beside `parray` (an unallocated UDT array is a null `parray`
   with its layout), as VBA knows it from the declaration. Pointer-sized elements (BSTR,
   objects) are pointer width on 32-bit targets. VM3 and the JIT never cache `pvData`; every
   element access reads the descriptor. Known differences left: a class-typed array gets
   IID_IDispatch where VBA writes the class's interface IID; an empty `Array()` has vt `0` at
   `psa-4` in Excel; `ReDim` keeps the descriptor address in VBA (step 7); `For Each` sets
   `cLocks` in VBA; the native template still builds UDT arrays with `SafeArrayCreateEx(VT_RECORD)`
   and fixed arrays with `FADF_FIXEDSIZE` only (step 10). Defect 11 (LBound lost to COM) belongs
   to the marshaller rewrite in step 8, which passes `cell.parray` itself.
7. **Address-of and storage** (section 4), with `VT_BYREF` binding for ByRef Variant
   parameters; the pin registry deleted.
   *Plan (2026-11-14).* Excel probe `temp/variant-layout-probe/addr7` (x64): the address of a
   local is stable for the procedure's life, a Static, module or class field for the
   variable's; a ByRef Long parameter has the caller's `VarPtr`, a ByVal or `(x)` argument a
   copy's; a ByRef Variant parameter bound to a Long is a `&H4003` cell whose pointer is the
   Long; `VarPtr(s)` holds `StrPtr(s)`, and a Variant holding a String has that BSTR at +8 (so
   `StrPtr(v)` is it); `ObjPtr` is the pointer `VarPtr(o)` holds; `ReDim Preserve` keeps the
   variable's slot and moves the elements; `VarPtr(a(0))` is `pvData`; writes through
   `CopyMemory` reach locals, Variant payloads and class fields. Three parts:
   - **7a, real addresses.** One `OxInst::AddrOf { dst, kind, base, path }` (base a place, an
     object field or a statement temporary holding an r-value; path steps `Index` and
     `Field`) replaces `OxInst::Ptr`, and one runtime walker computes the address for VM3 and
     the JIT alike: a Variant's cell, the payload at +8 of a typed scalar, String or object
     cell, a record's memory, `pvData` + offset for an element (error 9 out of bounds), the
     field offset inside a record. Storage that can move becomes stable: VM3 temporaries a
     pre-sized vector, class fields boxed and kept when set to Empty. A `ByVal LongPtr` Declare
     argument is the integer itself. The pin registry, `ptr_writebacks` and the binder's
     write-back detection are deleted; procedures that take an address stay off the typed
     tiers.
   - **7b, `VT_BYREF` cells.** A typed variable, element or field bound to a ByRef Variant
     parameter becomes a `VT_BYREF | vt` cell pointing at it, and ByRef parameters bound to
     elements and fields alias the storage instead of copying in and out.
   - **7c.** Array locks and `ReDim` in place, in three parts. 7c1: a reference locks every
     array on its path while its call runs (Excel: `cLocks` 1 per reference; `ReDim`,
     `ReDim Preserve`, `Erase`, array assignment and overwriting a Variant that holds the array
     raise 10; the lock goes when the call returns or raises; a record assignment replaces a
     locked field array and the reference keeps writing to the detached one). 7c2: `ReDim` and
     `ReDim Preserve` keep the descriptor (`SafeArrayRedim`: same `SAFEARRAY*`, new `pvData`;
     a rank change, or a plain `ReDim` of a Variant, gets a new descriptor). 7c3: `For Each`
     locks through `cLocks` (`Exit For` releases; a `GoTo` out of the loop keeps the lock until
     the procedure returns).
   *As built 2026-11-14 (7a).* As planned; also `VT_ERROR` cells hold the SCODE
   (`CVErr(2042)` is `&H800A07FA`), and the native lane addresses typed array elements. The Excel
   comparison `variant_layout_excel` now runs with the native Declare lane, so its probe reads real
   memory; VM3 matched every layout case there after 7a.
   *As built 2026-11-14 (7b1).* `VarType::ByRef` is a `VT_BYREF | vt` cell (`VT_BYREF | VT_ARRAY |
   vt` for a typed array): cloning it reads the target, `Variant::write_through` stores a value of the
   target's type, and `calcvba_eval::arith::coerce_for_byref_target` applies VBA's Let coercion
   first. A typed variable (scalar, String, object, typed array) passed ByRef to a Variant parameter
   becomes such a cell in the callee's slot, decided from the caller's declared type
   (`OxTy::is_byref_variant_reference`) by VM3's `byref_reference` and the JIT's
   `byref_variant_reference`; VM3's `write_loc` and the JIT's `store_slot` write through it, and the
   in-place array accessors see through it, so `ReDim`, element writes, `For Each` and `Erase` act on
   the caller's array. Excel probe `temp/variant-layout-probe/byref7b` (engine test
   `byref_variant_references`) and the `BIND`/`ASSIGN` cases of the Excel comparison match on both
   backends; the JIT now runs that comparison too. Still copies: typed array elements and UDT fields
   (7b2), class-typed objects (VBA uses a temporary there), fixed-length strings.
   *As built 2026-11-14 (7b2).* `OxInst::MakeRef { dst, base, path }` puts a `VT_BYREF` reference
   to an array element or UDT field (scalar, String, object, Variant or dynamic-array field) in a
   statement temporary that is passed as the argument; the elaborator's `byref_reference_ty`
   decides which places qualify, and records, fixed-array fields, fixed-length strings and class
   fields keep copy-in and copy-out. The runtime walker gives the reference
   (`Location::reference`); VM3 and the JIT build it from the same path, a reference already in a
   slot is passed on unchanged to a nested call, and the JIT's array helpers accept a
   `VT_BYREF | VT_ARRAY` slot (`Variant::holds_array`). So `VarPtr(n)` in the callee is the
   element's address, writes are visible through the array before the call returns, and
   `ReDim Preserve` on a ByRef dynamic-array field changes the field. Excel probe
   `temp/variant-layout-probe/byref7b2` (engine test `byref_element_references`) matches on both
   backends. Four layout cases remain different on both backends: `BIND.TypedObjectVar`,
   `BSTR.Prefix` (step 9), and the two UDT-array descriptor probes, which read through the VBE7
   `ArrPtr` alias (step 9). The native lane has no reference cells yet, so native builds
   elaborate with `ElaborateOptions { byref_references: false }` and keep copy-in and copy-out
   until step 10. The JIT's ParamArray element write goes through `store_slot`, so a ParamArray
   built from elements writes to them. Not yet done: VBA also locks the arrays on a reference's
   path for the call (first part of 7c).
   *As built 2026-11-14 (7c1).* `address::locate_locking` locks each descriptor an `Index` step
   walks (`safe_array::ArrayLock`, `cLocks` + 1); `MakeRef` keeps the locks in the frame against
   its temporary, and `OxInst::ReleaseRef` after the call, clearing the temporary at a statement
   boundary, or leaving the procedure drops them. Replacing a cell that holds or refers to a
   locked array raises 10 (VM3 `write_loc`, JIT `store_slot`), and dropping a locked
   `SafeArray` orphans it; the last unlock frees it. A compound `ReDim`/`Erase` of a
   dynamic-array field goes through a `MakeRef` reference instead of copy and write-back, so it
   acts on the field and sees its lock. Excel probes `temp/variant-layout-probe/redim7c`
   (engine test `byref_array_locks`) match on both backends. The source-module host
   (`calcvba-host`), whose typed-stack interpreter has no reference cells either, elaborates
   with `byref_references: false` like native builds until step 10.
   *As built 2026-11-14 (7c2).* `SafeArray::swap_storage` exchanges bounds and `pvData` between
   two descriptors of the same rank and element layout, and `Variant::redim_in_place` uses it so
   a `ReDim` result moves into the array the place holds or refers to (VM3 `store_redimmed`, the
   JIT's redim helper); a rank change, an unallocated array, or a plain `ReDim` of a Variant
   stores a new array. A `Variant()` array passed to a ByRef Variant parameter is now a
   `VT_BYREF | VT_ARRAY | VT_VARIANT` reference like other typed arrays (Excel: `VarPtr` of the
   parameter + 8 is `ArrPtr`); UDT arrays are still passed as the cell. Excel probe
   `temp/variant-layout-probe/redim7c/SlotProbe.bas` (engine test `redim_keeps_descriptor`,
   Windows) matches on both backends; it finds the slot through that reference because VBE7's
   `VarPtr` loads only inside Office (supplying it is step 9).
   *As built 2026-11-14 (7c3).* `ForEachInit` over an array place (or a reference to a
   dynamic-array field, which the loop now walks instead of a copy) takes an `ArrayLock` kept in
   the frame by iterator temp. Each `For Each` has its own exit block, reached by `Exit For` and by
   running out, where `OxInst::ForEachEnd` releases the lock; a `GoTo` out skips it and the lock
   stays until the procedure returns, as in Excel. The error-10 checks now come only from locks
   (`Variant::holds_locked_array`); VM3's and the JIT's scans of the iterator table are gone.
   The native lane and the host's typed stack take no array locks, and `ForEachEnd` is a no-op
   there. Excel probe `temp/variant-layout-probe/redim7c/ForEachProbe.bas` (engine test
   `for_each_locks`, Windows) matches on both backends.
8. **One COM marshaller** (5.1), replacing stack A with stack B's model; `ComValue` and the
   legacy transports deleted; JIT WithEvents; `VT_UNKNOWN` kept distinct from `VT_DISPATCH`
   (`VarType` reports 13). With it the interpreter lanes can run the OS `Scripting.Dictionary`,
   so `TypeLibResolver::dictionary_source`'s default becomes the platform default.
   *Plan (2026-11-14, from a map of both stacks).* Stack B is not a ready model either: its
   `NativeVariant::input` still copies every argument through `ComValue`, and its receivers are
   looked up in stack A's bindings map. So step 8 builds the one marshaller over the runtime
   cell and moves both stacks onto it, in this order:
   - **8a, objects are their interface pointers.** A foreign object in a cell is an `ObjectRef`
     over the real `IDispatch` (or `IUnknown`, `VT_UNKNOWN`, `VarType` 13), AddRef'd, released
     when the cell drops (`Set x = Nothing` releases it, as in VBA). The bindings map, its i32
     handles (20000+n), `ComObjectToken` and `from_compat_identity` for foreign objects go;
     `Is` compares `QI(IUnknown)`. A host's root objects (Excel's `Application`) are a registry
     of `ObjectRef`s, not handles. VBA calls `GetIDsOfNames` on each late-bound call, so the
     per-binding DISPID cache goes too.
   - **8b, one invoke.** `rgvarg` is built from the runtime cells: ByVal arguments are bit
     copies the callee must not clear (borrowed), ByRef places are `VT_BYREF | VT_VARIANT` to
     the cell or `VT_BYREF | vt` to typed storage (the step 7 references), named arguments
     go through one `GetIDsOfNames` call, and the result is moved into the destination cell.
     `METHOD | PROPERTYGET` is one `Invoke`; Let/Set use `PROPERTYPUT`/`PUTREF`; excess
     arguments raise 450; `pfnDeferredFillIn` runs before `EXCEPINFO` is read. Early-bound
     vtable calls build their frame the same way from the `FUNCDESC` (`[in] BSTR` is the
     runtime BSTR, retval written into the destination's payload). VM3, the JIT and the typed
     host stack call the same functions; `DynamicValue`, `ComInvokeValue`, the
     `*_legacy_i32_result` chain (already dead) and the `u32::MAX` write-back ids go.
   - **8c, For Each and events.** `For Each` over an object holds the `IEnumVARIANT` and calls
     `Next(1, &cell, &fetched)` per item. One sink per WithEvents variable covers all its
     DISPIDs; the handler runs inside the source's `Invoke` with ByRef parameters as views on
     `rgvarg`; the JIT subscribes like VM3. The projection side channel that synthesises
     events from invoke arguments goes.
     *Event design (2026-11-15).* Excel x64 (probe `temp/variant-layout-probe/events8`,
     `WithEvents App As Application`; the harness runs with `EnableEvents` off, so the probe
     turns it on) gives:
     - The handler runs inside the call that fires the event, before it returns
       (`before[new True]after`).
     - A ByVal object argument is the same object the call returns (`Is` is True).
     - A ByRef argument is the server's storage: `Cancel` arrives False, and `Cancel = True`
       keeps the workbook open.
     - An event fired inside a handler runs nested, at once
       (`[change A1 d=1[change B1 d=2 end B1] end A1]`).
     - `Set App = Nothing` stops delivery.
     - An unhandled error in a handler is a top-level run-time error: the error dialog shows and
       the whole macro ends; the `On Error Resume Next` around the call that fired the event never
       sees it.

     The design follows from that:
     - *One sink per WithEvents variable.* `WithEventsSet` with a COM source advises one sink
       object (`IUnknown`, `IDispatch` and the source interface from the declared type's type
       library, `EventRoute::native`) on that connection point. The sink covers every DISPID of
       the interface; an event without a handler returns `S_OK`. The sink holds only its
       subscription key, never the owner, so there is no reference cycle.
       `Set x = Nothing`, rebinding, or the owner's release unadvises it (dropping the connection
       calls `Unadvise`).
     - *Synchronous delivery through the running VM.* Events reach VBA only while it is inside a
       host call (a COM call, a Declare, `DoEvents`, an activation), as in VBA, where they come
       from the call or its message loop. Around each such call VM3 and the JIT register
       themselves as the thread's event executor (`calcvba_runtime::events`), with the pointer
       taken from `&mut self` right before the call, the contract `AddressOf` callbacks already
       use. The sink's `Invoke` asks the executor to run the handler, so nested events re-enter
       the same way. With no executor (the run is over), an event is not delivered.
     - *Arguments as VBA builds them.* `rgvarg` is taken in source order. For a ByRef handler
       parameter, a `VT_BYREF` argument is passed as the reference (the step 7 cells), so writes
       reach the server. A by-value argument to a ByRef parameter gets a local copy. ByVal
       parameters get copies (`VariantCopyInd`). Coercion to the declared types is the ordinary
       call path's.
     - *Unhandled handler errors end the run.* The executor records the fault as an abort that
       no `On Error` handler can catch, and the run ends with it once the host call returns. The
       sink returns `DISP_E_EXCEPTION` with the error's number, description and source.
     - *One implementation.* The sink and connection live in `calcvba_com::automation`, behind
       `ComHal::advise_events`. VM3 and the JIT both implement the executor. The queued path is
       removed (HAL `subscribe_event`/`poll_event_callback`, VM3's statement-boundary pump, stack
       A's per-DISPID sinks, and the projection side channel).

     *As built 2026-11-15 (8c events).*
     - `calcvba_runtime::events` is the executor registry. `calcvba_com::automation::advise_events`
       is the sink and its connection, behind `ComHal::advise_events`. The runtime ABI's
       `ExecState::com_event_interface`, `insert_com_connection`, `take_com_connections` and
       `com_event_call` are shared by VM3 and the JIT. Advise and Unadvise run with no borrow of the
       state held, and owner termination repeats until no sink is left.
     - VM3 registers itself around each host call: COM calls, `For Each`, Declares and context-free
       builtins such as `DoEvents` and `CreateObject`. An unhandled handler error becomes
       `Vm3Error::EventAbort`, which no `On Error` catches.
     - The JIT registers its run once, since its helpers hold no borrow across host calls. An
       unhandled handler error returns `ST_ABORT` after the host call, and the top level reports
       the recorded fault.
     - Excel passes event arguments by name (`rgdispidNamedArgs` are the parameter positions); the
       sink maps them.
     - Fixes found on the way:
       - `is_nothing` treated every interface pointer as `Nothing` (`raw() == 0`), and `ObjPtr`
         returned 0 for them. `ObjectRef::is_nothing_placeholder` now tells the cases apart.
       - `Is` released an out-of-process proxy's `IUnknown` through the wrong vtable.
       - The binder rejected `ByVal Sh As Object` for an event's `Object` parameter.
     - Engine test `com_events_excel` (ignored, live out-of-process Excel) matches the probe on both
       backends, including the unhandled-error abort.
     - Left for later: stack A's queued HAL methods and `calcvba-lib`'s event builtins (deleted
       with stack A in step 10).
     *As built 2026-11-15 (8c, End and the events matrix).* `End` in a handler ends the whole run,
     as in Excel (probe `temp/variant-layout-probe/events8end`: the rest of the handler, the code
     after the call that fired the event and `Class_Terminate` never run). The run-ending state a
     handler leaves is `calcvba_rt_abi::RunAbort` (a fault or `End`). VM3 counts nested
     `run_loop` activations, and `End` below the outermost unwinds with the internal
     `Vm3Error::Halted` to the outermost loop, which ends the run; the JIT returns `ST_HALT`.
     `com_matrix_events` runs again (`OxVba.TestEventServer` is registered for the current user
     from `tools/OxVba.TestEventServer`); with that server Excel runs a nested event at once and
     ends the macro on an unhandled handler error (probe `events8tes`), which V9 and V10 now
     expect.
   - *As built 2026-11-15 (8a/8b completed).*
     - **Early-bound calls.** `calcvba_com::automation::early` builds an early-bound call from
       the member's `FUNCDESC` metadata over the runtime cells and calls the vtable slot through
       `oleaut32!DispCallFunc`, so every `VARTYPE` gets the platform's calling convention (x64
       and x86; the libffi lane was x64 only).
       - *Arguments.* A ByVal argument is converted to the parameter's type by VBA's argument
         coercion (`calcvba_eval::arith::coerce_for_byref_target`, supplied by the HAL), or
         borrowed when it already has that type. A ByRef argument whose reference has the
         parameter's type is passed as that pointer; otherwise it goes through a temporary of the
         parameter's type, written back after the call. Named arguments are placed by parameter
         name, as VBA's compiler does, and a property assignment's value is the last parameter.
       - *Omitted and hidden parameters.* An omitted optional is `DISP_E_PARAMNOTFOUND` or the
         typelib default, `[lcid]` is the call's locale, and a ParamArray tail is a SAFEARRAY.
       - *Results.* `[out, retval]` writes into the result cell's payload, and the value moves
         into the runtime as it is.
       - *When `Invoke` is used instead.* A pure dispinterface member, a parameter shape the
         marshaller does not build, or a proxy whose vtable is not the type library's goes
         through `Invoke` with the DISPID.
       - *Refusals.* A dual member with an untrustworthy descriptor (reserved or out-of-bounds
         slot, no bound, no IID, not `stdcall`) is refused with 430, never hidden behind
         `Invoke`.
       - The omitted-optional gap (`Workbooks.Add`) is closed.
     - **Bindings.** A native object carries no binding: `CreateObject`, `GetObject`, call results
       and `bind_native_dispatch_value` hand over the interface pointer. A host root
       (`bind_native_dispatch_object_variant`) is kept as one `IDispatch` reference per ProgID,
       and each lookup hands out its own reference. So `Set x = Nothing` releases at once, as in
       VBA. Compat (projection) objects keep their bindings until step 10.
     - **The older request calls.** For foreign objects, `dispatch_invoke_variant` and
       `dispatch_invoke_dynamic_variant(_with_writebacks)` go through the one path as well. That
       includes `VarType`'s default-member read, which before fell through to the deterministic
       fake lane.
     - **`TypeName`.** For a COM object it is the class name from the object's own type
       information: `IProvideClassInfo`, else the coclass whose default interface the object's
       is, else the interface's name. `TypeOf ... Is` falls back to that name when the binder has
       no IID (Excel's `Worksheet`).
     - **The typed host stack.** Its Variant arguments and results are the runtime cell itself.
       A prepared host object crosses as its native `IDispatch`, and an object in a result
       becomes a prepared host object. `ComValue` no longer appears on that path.
     - **`Scripting.Dictionary`.** It is the platform's class wherever the host may activate
       native COM classes (`HostServices::permits_com_activation`, which `PolicyHost` and
       deterministic hosts answer `false`), and builds use the platform default too. A project
       that names `Scripting.Dictionary` without the Scripting reference gets it, as the engine
       class needed none. Adopted BSTRs and arrays count in the live-handle counters.
   - **8d, `ComValue` out of the client.** The remaining users of `ComValue` (comhost,
     `dynlink`, the native template, connection points) move in steps 9 and 10, where they are
     rewritten anyway; `ComValue` is deleted at the end of step 10.
     *As built 2026-11-20 (8d).* `ComValue` is deleted. Every COM carrier that wrapped it
     (`ComInvokeValue`, `ComCallbackValue`, `DynamicValue`, `ComEventCallbackValue`) holds the
     runtime cell and converts nothing. Stack A's marshaller reads a `VARIANT` into a cell and
     writes a cell into a `VARIANT` keeping every subtype (`variant_to_com_value`,
     `set_variant_from_com_value`): an Integer or Byte argument goes out as `VT_I2`/`VT_UI1`, and
     `VT_I2`/`VT_UI1`/`VT_I1`/`VT_UI2`/`VT_UI4`/`VT_INT`/`VT_UINT` results keep their type
     (defect 6; before, all of them were Long or LongLong). `VT_ERROR` keeps its SCODE. The legacy
     i32 token of a compat-object call is computed from the cell (`compat::variant_to_runtime_token`).
     Typelib defaults stay a `Send` metadata carrier (`ComDefaultValue::from_variant`). The Miri
     mock of the old marshaller (`miri_variant_mock`) is gone: the real cell runs under Miri in
     `calcvba-automation`. Windows runs: `RUN-ON-WINDOWS.txt`.
9. **Declare** (5.2): direct addresses, ANSI BSTR temporaries, prepared CIFs, the shared
   interop plan, `AddressOf` in the JIT.
   *As built 2026-11-15 (Windows x64).* VM3 and the JIT hand `DynamicLinkHal::invoke_declare`
   one `ComArg` per parameter: the argument's value, a `VT_BYREF` reference to its storage, or
   Missing. `calcvba-hal/src/adapters/standard/declare.rs` builds the call. The library, entry
   point and libffi CIF are prepared once per descriptor and cached. Then, per argument:
   - **Strings** become ANSI BSTR temporaries (`WideCharToMultiByte`, `NULL` for a null BSTR).
     They are converted back into the variable after the call, ByVal String included, as Excel
     does (`CharUpperA` on a ByVal String changes it).
   - **ByRef arguments of the parameter's type** pass the caller's own storage. A ByRef array
     passes its `SAFEARRAY*` slot.
   - **String arrays** pass an ANSI copy. **Records holding Strings** (or record arrays) pass an
     ANSI copy, converted back. **A record without Strings** is its own memory, so the callee
     gets `VarPtr(t)`.
   - **ByVal scalars** take VBA's argument coercion (`CLng(2.5)` is 2). **ByVal Object** passes
     the interface pointer. **ByVal Variant** passes a pointer to a copy of the cell.
   - **A Variant result** is adopted.
   - **Foreign rewrites** of cells and temporaries the callee may take over are counted in the
     live-handle counters.
   `AddressOf` callbacks run on the JIT too (`calcvba-jit/src/callbacks.rs`, `CallWindowProc`
   only, as on VM3). `PolicyHost` forwards `invoke_declare` with its FFI check. A String nothing
   has assigned, and `vbNullString` (`CoreConst::NullStr`/`OxConst::NullStr`), hold a null BSTR:
   `StrPtr` 0, `NULL` to a Declare, `""` in every operation. Fixed by this step: defects 2, 4, 5,
   13 and 17 on the Declare path (1 and 3 went with the real addresses of step 7). Not done here: the shared per-parameter interop plan (VM3 and the
   JIT still build their own `interop_plan`); Unix ByRef and defect 16 (Unix keeps the value
   marshaller, as do Windows targets other than x64); the `as_str` library sites of defect 17.
   Tests: `calcvba-engine/tests/it/declare_cells.rs` and `real_addresses.rs` (`STRPTR_NULL=0`).
   *As built 2026-11-20 (off Windows).* The same marshaller runs wherever native code loads
   (`cfg(not(target_arch = "wasm32"))`): `PreparedNativeCall` is a libffi CIF with the platform's
   `Declare` convention (Win64, `stdcall` on 32-bit Windows, the C ABI elsewhere), libraries are
   owned `dlopen` references, and ANSI temporaries use `calcvba_runtime::ansi`'s code page
   (`CP_ACP` on Windows, Windows-1252 elsewhere) over UTF-16 units. `calcvba_automation::oleaut`
   gives the oleaut32/ole32 calls the values need (`SysAllocStringByteLen`, `VariantClear`,
   `VariantCopyInd`, `SafeArrayCopy`, `CoTaskMemAlloc`, ...) with the same contracts elsewhere,
   so the portable `IRecordInfo` (`automation_record`) builds on every platform and COM records
   use one task allocator. Engine test `declare_cells_unix.rs` (libc `memcpy`, `memset`,
   `strlen`, `abs`; VM3 and the JIT): ByRef scalars, array elements and records without Strings
   are the caller's storage, a ByVal String is an ANSI buffer copied back, ByVal scalars take
   VBA's coercion, `VarPtr` writes land, and `StrPtr(s) - 4` holds `LenB(s)` (defect 16): 7/7,
   1/7 with the old value marshaller. Still Windows-only: the ANSI projection of records holding
   Strings and of UDT arrays (`pointer_helpers::native_record_pin`), which refuse off Windows.
   The trusted decoders now have a typed form (`Variant::from_trusted_cell`,
   `Variant::adopt_automation_cell`) that reads a cell in place and keeps its pointers'
   provenance; COM results and `Declare` Variant results use it.
10. **Inbound** (5.3): native template services by borrow and move; comhost on `DispInvoke`
    and on the shared `Session`, so the JIT runs it; host API aliases and `take_result`.

## 8b. Other beads (as built 2026-11-20)

- *dc-yqq0.11.* `Format` (no mask, string masks, text a number mask leaves alone), `StrConv`
  (all case modes, `vbUnicode`/`vbFromUnicode` over code units), `StrReverse`, `InStr` and
  `InStrRev` (text compare folds code units) keep unpaired surrogates; `Mid$` on a Variant and
  `Filter` already did. Engine test `more_string_functions_keep_unpaired_surrogates` (VM3, JIT):
  11 checks, 5 before. `Asc` and the number/date parsers give the same results either way.
- *dc-yqq0.15.* A runtime object's `QueryInterface` answers `IUnknown` only: its vtable has
  those three slots, so IDispatch and class interfaces are `E_NOINTERFACE` (their descriptors
  are still resolved by `ObjectRefExt::query_interface_descriptor`). The native lane's `Is`
  takes a Variant operand's object through the template's Object coercion instead of reading
  the cell's header as a pointer.
- *dc-yqq0.10, host API.* A host ByRef argument is the caller's storage: the root frame's ByRef
  parameter is an alias (`Activation::alias_host`) to the host's `Value`, followed by every
  slot read/write, by descendants it is passed to, and by the JIT's ByRef slot helpers.
  `call_values_with_writebacks` aliases its `&mut [Value]` (no snapshot or copy-back; ByRef
  Variant, records, arrays and objects are accepted); `call_values_by_ref` takes `ByRefCell`s,
  which a host callback can read during the call and cannot replace while lent. Event
  handlers alias the event's argument cells. Test `calcvba-host/tests/it/typed_incoming_byref.rs`.
- *dc-yqq0.14.* `TypeLibResolver::dictionary_source` defaults to
  `DictionarySource::platform_default` (8b); the Windows validation runs are in
  `RUN-ON-WINDOWS.txt`.

## 9. Tests

**Excel oracle cases** (from section 2, run under Excel, VM3 and the JIT): strides; cell bytes
per subtype; `SAFEARRAY` headers; `CopyMemory` round-trips; writes through `VarPtr`; UDT `Len`,
`LenB` and field offsets; the `StrPtr` prefix; the ByRef Variant parameter table and coercion
errors; the standard-module `Type`-to-Variant compile error.

**To add from the sweep:**
- COM: `VarType` of Integer/Byte/Single/LongLong arguments and results; late-bound ByRef
  String/Double/Variant/array/object; passing `Nothing`; a callee changing a ByRef Variant's
  type; embedded NUL in BSTRs; ByRef writes after a failing HRESULT; the `[lcid]` value; LBound 1
  arrays; callee `ReDim` of a ByRef array; release counts after `Set x = Nothing`; `Is` across
  interfaces; lazy For Each `Next` counts; JIT WithEvents; multi-event sinks.
- Declare: `p = VarPtr(x): CopyMemory ByVal p, …` twice; `CopyMemory a(0), src, 16`;
  `VarPtr(a(3)) = VarPtr(a(0)) + 12`; Variant and String swaps; `vbNullString` arriving as NULL;
  ByVal Object; `ByRef arr()` to `SafeArrayRedim`; String arrays to an ANSI DLL; `AddressOf`
  under the JIT, EnumWindows.
- Inbound: exports returning class instances, checked by an oleaut client; comhost `VarType`
  of `VT_I2`/`VT_UI1` arguments, named arguments, the same object returned twice; host ByRef
  aliasing through callbacks.
- Layout unit tests: on Windows, size and every field offset equal `windows_sys::VARIANT`; on
  32-bit and wasm32, size 16 and `BRECORD` at 8 and 12.

The existing COM, Declare, native-export and comhost suites stay green at every step:
`calcvba-engine/tests/it/com_matrix_*.rs`, `native_declare_*`, `calcvba-build/tests/it/native_exports.rs`,
`wrapped_com_server_smoke.rs`, `calcvba-host/tests/typed_*`, `scripts/run-com-*.ps1`.

## 10. Risks

- **R1. Size of the change.** Steps 7-10 rewrite every interop layer. Each step lands with its
  oracle and suite green; no step leaves a boundary converting through a layout that no longer
  exists.
- **R2. Provenance.** Typed pointer fields replace exposed-provenance bytes; addresses visible
  to VBA code use exposed provenance only at `VarPtr`/`StrPtr`/`ObjPtr`. Miri is the check.
- **R3. Address stability.** Slots must not move while foreign code holds an address, and no
  Rust reference may be held across a native call (section 4).
- **R4. Foreign ownership.** Once COM callees and DLLs may free or replace BSTRs and
  `SAFEARRAY`s in runtime cells, live-handle counting and any cached pointer (`pvData`, BSTR)
  must be re-read after every foreign call.
- **R5. Records off Windows.** The portable `IRecordInfo` is new code; a wrong
  `RecordCopy`/`RecordClear` leaks or double-frees.
- **R6. `VT_BYREF` cells.** Every Variant read and write must handle the reference, and
  coercion on write must match VBA (section 2). A missed site reads a pointer as a value.
- **R7. Downstream.** DnaCalc moves its pin together with the new crate (section 7).
