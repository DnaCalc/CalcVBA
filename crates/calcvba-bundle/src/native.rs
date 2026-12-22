//! `NativeImplId` — the complete enumeration of the VBA base library / built-in
//! surface whose bodies are native (the "DLL side"). Each variant names one
//! library function; `calcvba-lib` provides the body, the interpreter dispatches it.
//!
//! This list is a *total* partition of the genuine library functions in the
//! legacy `Instruction` set (the structural primitives — arrays, with-events,
//! pointers, object identity — stay as core `Op`s in `isa.rs`; they are not
//! library surface). COM member invocation and `Declare Lib` are not here: they
//! are `NativeCallee::ComDispatch` / `NativeCallee::Declare` (see `isa.rs`),
//! because their target is data-driven, not a fixed built-in.
//!
//! The grouping mirrors the real `VBA` type library's modules.

/// Declares the [`NativeImplId`] enum and [`NativeImplId::ALL`] from a single
/// variant list, so the set of native ops and the slice enumerating them are one
/// source of truth and cannot drift apart.
macro_rules! native_impl_ids {
    ( $( $(#[$attr:meta])* $variant:ident ),+ $(,)? ) => {
        /// A single natively-implemented VBA library function.
        ///
        /// Generated together with [`NativeImplId::ALL`] (see [`native_impl_ids!`]).
        /// The exhaustive `intrinsic_entry` match in `calcvba-symbol` and the dispatch
        /// match in `calcvba-lib` then make each variant's name/signature/body a
        /// compile-time obligation — there is no hand-maintained roster to keep in sync.
        #[derive(
            Debug,
            Clone,
            Copy,
            PartialEq,
            Eq,
            Hash,
            serde::Serialize,
            serde::Deserialize,
        )]
        pub enum NativeImplId {
            $( $(#[$attr])* $variant, )+
        }

        impl NativeImplId {
            /// Every variant, in declaration order — generated alongside the enum,
            /// so adding a variant extends this slice automatically.
            pub const ALL: &'static [NativeImplId] = &[ $( NativeImplId::$variant, )+ ];
        }
    };
}

native_impl_ids! {
    // ── Strings ──────────────────────────────────────────────
    Len,
    LenB,
    Left,
    LeftB,
    AscB,
    ChrB,
    InStrB,
    MidB,
    Right,
    RightB,
    Mid,
    MidStmt, // `Mid(s, i, n) = ...` statement form
    MidBStmt, // `MidB(s, i, n) = ...` statement form (byte positions)
    LSetStmt, // `LSet s = ...` statement form
    RSetStmt, // `RSet s = ...` statement form
    InStr,
    InStrRev,
    LCase,
    UCase,
    Split,
    Join,
    Replace,
    Trim,
    LTrim,
    RTrim,
    StrComp,
    Like,
    Chr,  // `Chr`/`Chr$` — ANSI (Windows-1252)
    Asc,  // `Asc` — ANSI (Windows-1252)
    ChrW, // `ChrW`/`ChrW$` — Unicode-wide
    AscW, // `AscW` — Unicode-wide
    Space,
    StringRepeat, // `String(n, ch)`
    StrReverse,
    StrConv,
    Format,
    FormatNumber,
    FormatCurrency,
    FormatPercent,
    FormatDateTime,
    Filter, // `Filter(arr, match, [include], [compare])`

    // ── Math ─────────────────────────────────────────────────
    Abs,
    Int,
    Fix,
    Sgn,
    Round,
    Sqr,
    Sin,
    Cos,
    Log,
    Exp,
    Atn,
    Tan,

    // ── DateTime ─────────────────────────────────────────────
    Calendar,
    CalendarLet,
    DateSerial,
    TimeSerial,
    DateValue,
    TimeValue,
    DateAdd,
    DateDiff,
    Year,
    Month,
    Day,
    Weekday,
    Hour,
    Minute,
    Second,
    MonthName,
    WeekdayName,
    DatePart, // `DatePart(interval, date, …)`
    DateNow,  // `Date`
    TimeNow,  // `Time`
    DateNowText, // `Date$` — the date as a `mm-dd-yyyy` String
    TimeNowText, // `Time$` — the time as a `hh:mm:ss` String
    Now,
    Timer,

    // ── Conversion ───────────────────────────────────────────
    Hex,
    Oct,
    CStr,
    Str,
    Val,
    CDate,
    CVErr,
    // Numeric / type conversions (`CDbl`/`CLng`/… — coerce the argument to the named
    // type with VBA banker's rounding + overflow).
    CBool,
    CByte,
    CInt,
    CLng,
    CLngLng,
    CLngPtr,
    CSng,
    CDbl,
    CCur,
    CDec,
    CVar,
    MacID,
    MacScript,
    IMEStatus,
    ErrObjectValue,
    UserForms,
    Load,
    Unload,
    FileInputBytes,
    FileReset,
    FileWidthFunction,

    // ── Random ───────────────────────────────────────────────
    Rnd,
    Randomize,

    // ── Financial ────────────────────────────────────────────
    Fv,
    Pv,
    Pmt,
    Npv,
    Irr,
    Mirr,
    Rate,
    NPer,
    IPmt,    // interest portion of a period's payment
    PPmt,    // principal portion of a period's payment
    Sln,     // straight-line depreciation
    Syd,     // sum-of-years'-digits depreciation
    Ddb,     // double-declining-balance depreciation

    // ── Information ──────────────────────────────────────────
    IsArray,
    VarType,
    TypeName,
    IsNumeric,
    IsError,
    IsDate,
    IsObject,
    IsNull,
    IsEmpty,
    IsMissing, // `IsMissing(optionalArg)` — True for an omitted optional Variant
    ErrorText, // `Error([number])` / `Error$([number])` → default error message
    IIf,       // `IIf(cond, t, f)` — eager (both arms evaluated)
    Choose,    // `Choose(idx, v1, …)` — 1-based, eager
    Switch,    // `Switch(c1, v1, c2, v2, …)` — eager
    Rgb,       // `RGB(red, green, blue)` → packed Long colour
    QbColor,   // `QBColor(0..15)` → legacy 16-colour palette Long

    // ── File / Console I/O ───────────────────────────────────
    FreeFile,
    FileOpen,
    FileClose,
    FileKill,
    FileMkDir,
    FileRmDir,
    FileCurDir, // `CurDir([drive])`
    FileChDir,  // `ChDir path`
    FileLen,    // `FileLen(path)` — file size
    FileCopy,    // `FileCopy source, dest`
    FileGetAttr, // `GetAttr(path)` — file attribute bits (vbReadOnly|vbHidden|…)
    FileSetAttr, // `SetAttr path, attributes`
    FileChDrive,  // `ChDrive drive`
    FileDateTime, // `FileDateTime(path)` — last-modified as a Date serial
    FileRead,
    FileWrite,
    FilePrint,
    ConsolePrint,
    FileInput,
    ConsoleInput,
    FileLineInput,
    ConsoleLineInput,
    FileEof,
    FileLof,
    FileSeek,
    FileAttr, // `FileAttr(n, 1)` — the mode a file number was opened in
    FileLoc,
    FilePut,     // `Put #n, [rec], value` — write a record
    FileGetInto, // `Get #n, [rec], var` — read a record (lowered as an assignment)
    FileWidth,   // `Width #n, width`
    FileRename,  // `Name old As new`
    FileLock,    // `Lock #n [, range]`
    FileUnlock,  // `Unlock #n [, range]`

    // ── Interaction ──────────────────────────────────────────
    Command,        // `Command` / `Command$` → host command-line arguments
    GetSetting,     // `GetSetting(app, section, key[, default])`
    GetAllSettings, // `GetAllSettings(app, section)` → 2-D settings array or Empty
    SaveSetting,    // `SaveSetting app, section, key, setting`
    DeleteSetting,  // `DeleteSetting app, section[, key]`
    Partition,      // `Partition(number, start, stop, interval)` → range label
    MsgBox,
    InputBox,
    Beep,
    DoEvents,
    SendKeys,
    AppActivate,
    Shell,
    Environ,
    Dir,
    CreateObject,
    GetObject,
    ComSubscribeEvent,
    ComUnsubscribeEvent,
    ComEventCallbackSubscription,
    ComEventCallbackArg,
    ComReleaseEventCallback,

    // ── Diagnostics ──────────────────────────────────────────
    DebugPrint,
    /// Character input expression; distinct from the parser-bound Input # statement.
    FileInputChars,
    /// `AppObject(class)`: the session's instance of an application object (a library's
    /// `appobject` coclass, or a host-injected coclass), by CLSID or ProgID.
    AppObject,
    /// `EvaluateForeign(object, text)`: a foreign name `[text]`, the object's
    /// `DISPID_EVALUATE` member called with the text. More arguments are error 450.
    EvaluateForeign,
    /// Variant date conversion: Null is returned and conversion failures raise 13.
    CVDate,
    // A native template built earlier finds a function by its place in this list: add at the end.
    /// VBA for Mac's `AppleScriptTask(script file, handler, parameter)`.
    AppleScriptTask,
    /// VBA for Mac's `GrantAccessToMultipleFiles(paths)`.
    GrantAccessToMultipleFiles,
    /// Halt a hosted workbook at the entry to a procedure that failed to bind.
    DeferredCompileError,
    /// Attempt to set the current date with `Date = value`.
    DateLet,
    /// `New Lib.Class` and `As New Lib.Class` of an imported COM class, by its ProgID: the
    /// activation `CreateObject` makes, bound early.
    NewComObject,
}

/// The `VBA`-typelib-style module a library function belongs to. Provenance for
/// the descriptor; host-sensitivity is tracked per module/id below.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LibraryModule {
    Strings,
    Math,
    DateTime,
    Conversion,
    Random,
    Financial,
    Information,
    FileIo,
    Interaction,
    Diagnostics,
}

/// What a library function reads of an object argument ([`NativeImplId::object_argument`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectArgument {
    /// The object itself.
    Object,
    /// Its default member's value; `Nothing` is error 91.
    Value,
    /// Its default member's value where it has one to read without arguments, else the object.
    ValueIfAny,
}

impl NativeImplId {
    /// Whether this function takes an object argument as the object itself. Every other
    /// library function reads an object argument's default member first, as VBA does
    /// (`CStr(w)`, `Abs(w)`, `Format(w)` of an object whose default is 42 are "42", 42, "42";
    /// probe temp/variant-layout-probe/ops13). These inspect the object (`TypeName`,
    /// `IsObject`), hand it on (`CVar`, the results of `IIf`, `Choose` and `Switch`: [`Self::object_argument`]), or use it as an
    /// object (COM events, `AppObject`, `EvaluateForeign`, record I/O). `VarType` reads the
    /// default when there is one (`VarType(w)` is its type) and is handled by the callers.
    pub fn keeps_object_args(self) -> bool {
        use NativeImplId::*;
        matches!(
            self,
            IsArray
                | VarType
                | TypeName
                | IsObject
                | IsDate
                | IsNumeric
                | IsNull
                | IsEmpty
                | IsMissing
                | IsError
                | CVar
                | IIf
                | Choose
                | Switch
                | CreateObject
                | NewComObject
                | GetObject
                | ComSubscribeEvent
                | ComUnsubscribeEvent
                | ComEventCallbackSubscription
                | ComEventCallbackArg
                | ComReleaseEventCallback
                | AppObject
                | EvaluateForeign
                | FilePut
                | FileGetInto
                | Load
                | Unload
        )
    }

    /// How this function takes an object given as its argument `index` (from 0). `IIf`, `Choose`
    /// and `Switch` test the object's value and hand on the others; `IsNull`, `IsEmpty`,
    /// `IsNumeric`, `IsDate`, `IsError` and `VarType` test the value of an object that has one, a
    /// recordset's field or a cell (Excel 16.0.20625, dc-z07hc).
    pub fn object_argument(self, index: usize) -> ObjectArgument {
        use NativeImplId::*;
        match self {
            IIf | Choose if index == 0 => ObjectArgument::Value,
            Switch if index.is_multiple_of(2) => ObjectArgument::Value,
            IsNull | IsEmpty | IsNumeric | IsDate | IsError | VarType => ObjectArgument::ValueIfAny,
            _ if self.keeps_object_args() => ObjectArgument::Object,
            _ => ObjectArgument::Value,
        }
    }

    /// The owning library module (provenance + host-sensitivity grouping).
    pub fn module(self) -> LibraryModule {
        use LibraryModule as M;
        use NativeImplId::*;
        match self {
            Len | LenB | Left | LeftB | AscB | ChrB | InStrB | MidB | Right | RightB | Mid
            | MidStmt | MidBStmt | LSetStmt | RSetStmt | InStr | InStrRev | LCase | UCase
            | Split | Join | Replace | Trim | LTrim | RTrim | StrComp | Like | Chr | Asc | ChrW
            | AscW | Space | StringRepeat | StrReverse | StrConv | Format | FormatNumber
            | FormatCurrency | FormatPercent | FormatDateTime | Filter => M::Strings,
            Abs | Int | Fix | Sgn | Round | Sqr | Sin | Cos | Log | Exp | Atn | Tan => M::Math,
            Calendar | CalendarLet | DateLet | DateSerial | TimeSerial | DateValue | TimeValue
            | DateAdd | DateDiff | Year | Month | Day | Weekday | Hour | Minute | Second
            | MonthName | WeekdayName | DatePart | DateNow | TimeNow | DateNowText
            | TimeNowText | Now | Timer => M::DateTime,
            Hex | Oct | CStr | Str | Val | CDate | CVDate | CVErr | CBool | CByte | CInt | CLng
            | CLngLng | CLngPtr | CSng | CDbl | CCur | CDec | CVar | MacID => M::Conversion,
            Rnd | Randomize => M::Random,
            Fv | Pv | Pmt | Npv | Irr | Mirr | Rate | NPer | IPmt | PPmt | Sln | Syd | Ddb => {
                M::Financial
            }
            IsArray | VarType | TypeName | IsNumeric | IsError | IsDate | IsObject | IsNull
            | IsEmpty | IsMissing | ErrorText | IIf | Choose | Switch | Rgb | QbColor
            | IMEStatus | ErrObjectValue => M::Information,
            FreeFile | FileOpen | FileClose | FileKill | FileMkDir | FileRmDir | FileCurDir
            | FileChDir | FileLen | FileCopy | FileGetAttr | FileSetAttr | FileChDrive
            | FileDateTime | FileRead | FileWrite | FilePrint | ConsolePrint | FileInput
            | ConsoleInput | FileLineInput | ConsoleLineInput | FileEof | FileLof | FileSeek
            | FileAttr | FileLoc | FilePut | FileGetInto | FileWidth | FileRename | FileLock
            | FileUnlock | FileInputChars | FileInputBytes | FileReset | FileWidthFunction => {
                M::FileIo
            }
            UserForms
            | Load
            | Unload
            | MacScript
            | AppleScriptTask
            | GrantAccessToMultipleFiles
            | Command
            | GetSetting
            | GetAllSettings
            | SaveSetting
            | DeleteSetting
            | MsgBox
            | Partition
            | InputBox
            | Beep
            | DoEvents
            | SendKeys
            | AppActivate
            | Shell
            | Environ
            | Dir
            | CreateObject
            | NewComObject
            | GetObject
            | ComSubscribeEvent
            | ComUnsubscribeEvent
            | ComEventCallbackSubscription
            | ComEventCallbackArg
            | ComReleaseEventCallback
            | AppObject
            | EvaluateForeign => M::Interaction,
            DebugPrint | DeferredCompileError => M::Diagnostics,
        }
    }

    /// The synthetic `VBA`-bundle location `(module, member)` this id is exported
    /// under, or `None` for an id that does **not** route through the bundle.
    ///
    /// This is the single source of truth shared by the bundle's export tokens
    /// (`calcvba-bundle/vba_library`) and the binder's `ExternMember` resolution
    /// (`calcvba-symbol/providers/vba_library`), so a cross-bundle import is linked to
    /// its export by construction (case-insensitive name match). The member name
    /// mirrors the primary (first) user-facing name in the `calcvba-symbol` intrinsic
    /// catalog (e.g. `StringRepeat` → `"String"`, `DateNow` → `"Date"`, `Fv` →
    /// `"FV"`), and the module name is the [`LibraryModule`] the id belongs to; both
    /// live here because the bundle cannot depend on the catalog.
    ///
    /// `Some` exactly for the **migrated** ids:
    /// - the whole `Strings`, `Math`, `DateTime`, `Conversion`, `Random`,
    ///   `Financial` modules — minus their name-less members (`MidStmt`, `LSetStmt`,
    ///   `RSetStmt`, the statement forms, and `Like`, the operator, which are not
    ///   ordinary by-name library functions);
    /// - the `Information` by-name functions (`IsArray`/`VarType`/`TypeName`/
    ///   `IsNumeric`/`IsError`/`IsDate`/`IsObject`/`IsNull`/`IsEmpty`/`IsMissing`/
    ///   `Error`/`RGB`/`QBColor`) — ordinary by-name functions; their siblings `IIf`,
    ///   `Choose`, `Switch` are **special forms** (eager but with dedicated binder
    ///   lowering, resolved by `special_form`, not `name_to_intrinsic`) and stay
    ///   `None`;
    /// - the `Interaction` by-name functions (`Partition` plus the host functions
    ///   `Command`/`GetSetting`/`GetAllSettings`/`SaveSetting`/`DeleteSetting`/
    ///   `MsgBox`/`InputBox`/`Beep`/`DoEvents`/`SendKeys`/`AppActivate`/`Shell`/
    ///   `Environ`/`Dir`). The host
    ///   functions still reach host services through `invoke_native_lib`;
    ///   `Partition` is deterministic but shares the same VBA typelib module. Their
    ///   `Interaction`-module siblings `CreateObject` (object activation / `New`
    ///   lowering target) and the `Com*` event-machinery ids (not user-callable by
    ///   name) stay `None`;
    /// - the `FileIo` by-**name** members, exported under the canonical VBA typelib
    ///   module **`FileSystem`** (member = catalog primary). These split into the
    ///   catalog-`Ordinary` FUNCTION forms (`FreeFile`/`CurDir`/`FileLen`/`GetAttr`/
    ///   `FileDateTime`/`EOF`/`LOF`/`Seek`/`Loc`) and the by-name `FileStatement` forms
    ///   that are *not lexer keywords* (`Kill`/`MkDir`/`RmDir`/`ChDir`/`ChDrive`/
    ///   `SetAttr`/`FileCopy`), which parse as ordinary statement-calls and resolve via
    ///   `name_to_intrinsic` just like a function — the binder never consults the
    ///   catalog `CallShape`, so both kinds migrate identically. Like `Interaction`,
    ///   they reach host filesystem services through `invoke_native_lib`, so rerouting
    ///   changes only the dispatch route, not behaviour. Their name-LESS `FileIo`
    ///   STATEMENT-form siblings (`FileOpen`/`FileClose`/`Print #`/`Put`/`Get`/`Name`/
    ///   `Lock`/… — parsed to dedicated CST nodes and lowered in `calcvba-bind/stmt.rs`,
    ///   not resolved by name) live in [`NativeImplId::library_statement_member`]
    ///   instead (they have no catalog name for the primary-name drift-guard).
    ///
    /// `None` for every other id: the `Information`/`Interaction` exceptions above, the
    /// special forms `IIf`/`Choose`/`Switch`/`CreateObject`, the name-LESS `FileIo`
    /// statement forms (see `library_statement_member`) and the name-less `FileRead`,
    /// `Diagnostics` (`Debug.Print`/`Debug.Assert`, internal), and the `Collection`
    /// members (a class, not a free function). The special forms and `FileRead` keep
    /// the bespoke `DispatchRoute::Native(id)` route; the parser-bound file statements
    /// are emitted as `ExternProc` calls to their `library_statement_member` location.
    pub fn library_member(self) -> Option<(&'static str, &'static str)> {
        use NativeImplId::*;
        // The owning module name for the migrated id; `None` for any module/id that
        // does not route through the bundle. `Information`, `Interaction`, and `FileIo`
        // are partially migrated (predicates / Interaction by-name functions / by-name file functions
        // only), so the per-id `match` below — not the module alone — decides their
        // membership; the excluded ids of those modules fall through to the final
        // `_ => return None`.
        let member = match self {
            // ── Strings ──
            Len => "Len",
            LenB => "LenB",
            Left => "Left",
            LeftB => "LeftB",
            AscB => "AscB",
            ChrB => "ChrB",
            InStrB => "InStrB",
            MidB => "MidB",
            Right => "Right",
            RightB => "RightB",
            Mid => "Mid",
            InStr => "InStr",
            InStrRev => "InStrRev",
            LCase => "LCase",
            UCase => "UCase",
            Split => "Split",
            // The statement already owns FileSystem.Input's internal token.
            // Source Input/Input$ resolve here through the intrinsic catalogue.
            FileInputChars => "InputString",
            Join => "Join",
            Replace => "Replace",
            Trim => "Trim",
            LTrim => "LTrim",
            RTrim => "RTrim",
            StrComp => "StrComp",
            Chr => "Chr",
            Asc => "Asc",
            ChrW => "ChrW",
            AscW => "AscW",
            Space => "Space",
            StringRepeat => "String",
            StrReverse => "StrReverse",
            StrConv => "StrConv",
            Format => "Format",
            FormatNumber => "FormatNumber",
            FormatCurrency => "FormatCurrency",
            FormatPercent => "FormatPercent",
            FormatDateTime => "FormatDateTime",
            Filter => "Filter",
            // Statement forms (`MidStmt`/`LSetStmt`/`RSetStmt`) and `Like` (operator)
            // are name-less — not bundle members, even though their module is `Strings`.
            MidStmt | MidBStmt | LSetStmt | RSetStmt | Like => return None,
            // ── Math ──
            Abs => "Abs",
            Int => "Int",
            Fix => "Fix",
            Sgn => "Sgn",
            Round => "Round",
            Sqr => "Sqr",
            Sin => "Sin",
            Cos => "Cos",
            Log => "Log",
            Exp => "Exp",
            Atn => "Atn",
            Tan => "Tan",
            // ── DateTime ──
            Calendar => "Calendar",
            CalendarLet | DateLet => return None,
            MacID => "MacID",
            MacScript => "MacScript",
            AppleScriptTask => "AppleScriptTask",
            GrantAccessToMultipleFiles => "GrantAccessToMultipleFiles",
            IMEStatus => "IMEStatus",
            DateSerial => "DateSerial",
            TimeSerial => "TimeSerial",
            DateValue => "DateValue",
            TimeValue => "TimeValue",
            DateAdd => "DateAdd",
            DateDiff => "DateDiff",
            Year => "Year",
            Month => "Month",
            Day => "Day",
            Weekday => "Weekday",
            Hour => "Hour",
            Minute => "Minute",
            Second => "Second",
            MonthName => "MonthName",
            WeekdayName => "WeekdayName",
            DatePart => "DatePart",
            DateNow => "Date",
            TimeNow => "Time",
            DateNowText => "Date$",
            TimeNowText => "Time$",
            Now => "Now",
            Timer => "Timer",
            // ── Conversion ──
            Hex => "Hex",
            Oct => "Oct",
            CStr => "CStr",
            Str => "Str",
            Val => "Val",
            CDate => "CDate",
            CVDate => "CVDate",
            CVErr => "CVErr",
            CBool => "CBool",
            CByte => "CByte",
            CInt => "CInt",
            CLng => "CLng",
            CLngLng => "CLngLng",
            CLngPtr => "CLngPtr",
            CSng => "CSng",
            CDbl => "CDbl",
            CCur => "CCur",
            CDec => "CDec",
            CVar => "CVar",
            // ── Random ──
            Rnd => "Rnd",
            Randomize => "Randomize",
            // ── Financial ── (catalog primaries are upper-cased)
            Fv => "FV",
            Pv => "PV",
            Pmt => "Pmt",
            Npv => "NPV",
            Irr => "IRR",
            Mirr => "MIRR",
            Rate => "Rate",
            NPer => "NPer",
            IPmt => "IPmt",
            PPmt => "PPmt",
            Sln => "SLN",
            Syd => "SYD",
            Ddb => "DDB",
            // ── Information (by-name functions — IIf/Choose/Switch stay special forms) ──
            IsArray => "IsArray",
            VarType => "VarType",
            TypeName => "TypeName",
            IsNumeric => "IsNumeric",
            IsError => "IsError",
            IsDate => "IsDate",
            IsObject => "IsObject",
            IsNull => "IsNull",
            IsEmpty => "IsEmpty",
            IsMissing => "IsMissing",
            ErrorText => "Error",
            // RGB/QBColor are ordinary by-name `Information` members (unlike the
            // `IIf`/`Choose`/`Switch` special forms).
            Rgb => "RGB",
            QbColor => "QBColor",
            // ── Interaction (by-name functions) ──
            Command => "Command",
            GetSetting => "GetSetting",
            GetAllSettings => "GetAllSettings",
            SaveSetting => "SaveSetting",
            DeleteSetting => "DeleteSetting",
            Partition => "Partition",
            MsgBox => "MsgBox",
            InputBox => "InputBox",
            Beep => "Beep",
            DoEvents => "DoEvents",
            SendKeys => "SendKeys",
            AppActivate => "AppActivate",
            Shell => "Shell",
            Environ => "Environ",
            Dir => "Dir",
            // ── FileSystem (the FileIo by-NAME members — non-empty catalog `names`) ──
            // Module is "FileSystem" (the canonical VBA typelib module name), not the
            // `LibraryModule::FileIo` enum name; see the module-name lookup below.
            //
            // These split into the `Ordinary` FUNCTION forms and the `FileStatement`
            // forms that are *still resolved by name* (`Kill`/`MkDir`/… are not lexer
            // keywords, so they parse as ordinary statement-calls and bind through
            // `name_to_intrinsic`). Both kinds resolve identically — the catalog's
            // `CallShape` is informational and not consulted by the binder — so both
            // migrate here, with the member name = catalog primary (covered by the
            // `migrated_library_member_name_matches_catalog_primary` drift-guard). The
            // name-LESS `FileStatement` forms (`FileOpen`/`Print #`/`Put`/… — parsed to
            // dedicated CST nodes, lowered in `calcvba-bind/stmt.rs`) instead live in
            // `library_statement_member` (they have no catalog name to guard against).
            FreeFile => "FreeFile",
            FileCurDir => "CurDir",
            FileLen => "FileLen",
            FileGetAttr => "GetAttr",
            FileDateTime => "FileDateTime",
            FileEof => "EOF",
            FileLof => "LOF",
            FileSeek => "Seek",
            FileAttr => "FileAttr",
            FileLoc => "Loc",
            // The by-name `FileStatement` forms (not parser-bound — they resolve by
            // name like a function): member = catalog primary.
            FileKill => "Kill",
            FileMkDir => "MkDir",
            FileRmDir => "RmDir",
            FileChDir => "ChDir",
            FileChDrive => "ChDrive",
            FileSetAttr => "SetAttr",
            FileCopy => "FileCopy",
            // Everything else is NOT a by-name `library_member`: the name-less
            // `MidStmt`/`LSetStmt`/`RSetStmt`/`Like`; the `Information` special forms
            // `IIf`/`Choose`/`Switch`; the `Interaction` `CreateObject` + `Com*`
            // machinery; the name-LESS
            // `FileIo` STATEMENT forms (now `library_statement_member` — parser-bound,
            // emitted as `ExternProc` from `stmt.rs`) and the name-less `FileRead`;
            // `Diagnostics` (`DebugPrint`); and the `Collection` members. The special
            // forms / `FileRead` keep the `Native(id)` route.
            _ => return None,
        };
        // The owning module name. `module()` is the authoritative grouping; the
        // per-id `match` above already excluded the non-migrated ids of the partially
        // migrated `Information`/`Interaction` modules, so this only ever runs for a
        // migrated id (every migrated module maps to a name here).
        let module = match self.module() {
            LibraryModule::Strings => "Strings",
            LibraryModule::Math => "Math",
            LibraryModule::DateTime => "DateTime",
            LibraryModule::Conversion => "Conversion",
            LibraryModule::Random => "Random",
            LibraryModule::Financial => "Financial",
            LibraryModule::Information => "Information",
            LibraryModule::Interaction => "Interaction",
            // The `FileIo` by-name FUNCTIONS export under the canonical VBA typelib
            // module name "FileSystem" (not the `LibraryModule::FileIo` enum name); the
            // partially migrated module's STATEMENT/name-less ids were already excluded
            // by the per-id `match` above, so only a migrated function reaches here.
            LibraryModule::FileIo => "FileSystem",
            // `Collection`/`Diagnostics` have no migrated members, so no id that reaches
            // here belongs to them; if one ever did it would be a bug to surface loudly
            // rather than silently mis-route.
            LibraryModule::Diagnostics => {
                unreachable!(
                    "non-migrated module {:?} yielded a member name",
                    self.module()
                )
            }
        };
        Some((module, member))
    }

    /// Additional source-visible aliases exported by the synthetic `VBA` bundle
    /// for the same native body. The primary export remains [`Self::library_member`],
    /// while aliases preserve call-site spelling such as `Left$` when the binder
    /// imports the member.
    pub fn library_member_aliases(self) -> &'static [&'static str] {
        use NativeImplId::*;
        match self {
            Left => &["Left$"],
            LeftB => &["LeftB$"],
            ChrB => &["ChrB$"],
            MidB => &["MidB$"],
            Right => &["Right$"],
            RightB => &["RightB$"],
            Mid => &["Mid$"],
            LCase => &["LCase$"],
            UCase => &["UCase$"],
            Trim => &["Trim$"],
            LTrim => &["LTrim$"],
            RTrim => &["RTrim$"],
            Chr => &["Chr$"],
            ChrW => &["ChrW$"],
            Space => &["Space$"],
            StringRepeat => &["String$"],
            Oct => &["Oct$"],
            Str => &["Str$"],
            Format => &["Format$"],
            Hex => &["Hex$"],
            ErrorText => &["Error$"],
            Command => &["Command$"],
            FileInputChars => &["Input$"],
            _ => &[],
        }
    }

    /// The exported library location for a user-spelled member name. This keeps
    /// suffixed aliases (`Left$`) distinct from primary names (`Left`) while still
    /// resolving both to the same native implementation.
    pub fn library_member_for_name(self, name: &str) -> Option<(&'static str, &'static str)> {
        let (module, primary) = self.library_member()?;
        if primary.eq_ignore_ascii_case(name) {
            return Some((module, primary));
        }
        self.library_member_aliases()
            .iter()
            .copied()
            .find(|alias| alias.eq_ignore_ascii_case(name))
            .map(|alias| (module, alias))
    }

    /// True when a source-visible library alias denotes a string-returning `$`
    /// form whose `Null` handling differs from the unsuffixed Variant-returning
    /// form.
    pub fn is_string_typed_library_alias(self, member: &str) -> bool {
        self.library_member_aliases()
            .iter()
            .any(|alias| alias.eq_ignore_ascii_case(member))
    }

    /// The informational parameter count recorded on the bundle's
    /// [`ProcedureDescriptor`] for this migrated library function — its
    /// **maximum** arity (the native body reads its arguments positionally and
    /// ignores this; it is only a descriptor field). `0` for any id that is not a
    /// migrated bundle member. Mirrors the catalog's `max_args` (the bundle cannot
    /// depend on the catalog), with `0` standing in for the variadic forms here
    /// (`Filter`/`Split`/etc. cap their own args).
    pub fn library_param_count(self) -> usize {
        use NativeImplId::*;
        match self {
            // ── Strings ──
            Len | LenB | LCase | UCase | Trim | LTrim | RTrim | Chr | Asc | ChrW | AscW | Space
            | StrReverse | AscB | ChrB => 1,
            Left | LeftB | Right | RightB | Join | StringRepeat | FormatDateTime => 2,
            Mid | MidB | StrComp | StrConv => 3,
            InStr | InStrB | InStrRev | Split | Format | Filter => 4,
            FormatNumber | FormatCurrency | FormatPercent => 5,
            Replace => 6,
            // ── Math ──
            Abs | Int | Fix | Sgn | Sqr | Sin | Cos | Log | Exp | Atn | Tan => 1,
            Round => 2,
            // ── DateTime ──
            CalendarLet | DateLet | MacID | MacScript | GrantAccessToMultipleFiles => 1,
            AppleScriptTask => 3,
            Calendar | IMEStatus => 0,
            Year | Month | Day | Hour | Minute | Second | DateValue | TimeValue => 1,
            Weekday | MonthName => 2,
            DateSerial | TimeSerial | DateAdd => 3,
            DatePart | WeekdayName => 4,
            DateDiff => 5,
            DateNow | TimeNow | DateNowText | TimeNowText | Now | Timer => 0,
            // ── Conversion ── (all single-argument)
            Hex | Oct | CStr | Str | Val | CDate | CVDate | CVErr | CBool | CByte | CInt | CLng
            | CLngLng | CLngPtr | CSng | CDbl | CCur | CDec | CVar => 1,
            // ── Random ──
            Rnd | Randomize => 1,
            // ── Financial ──
            Npv | Irr => 2,
            Mirr | Sln => 3,
            Syd => 4,
            Ddb => 5,
            Fv | Pv | Pmt | NPer => 5,
            Rate | IPmt | PPmt => 6,
            // ── Information predicates ── (all single-argument)
            IsArray | VarType | TypeName | IsNumeric | IsError | IsDate | IsObject | IsNull
            | IsEmpty | IsMissing | QbColor => 1,
            ErrorText => 1,
            // ── Information colour functions ──
            Rgb => 3,
            // ── Interaction by-name functions ──
            Beep | Command | DoEvents => 0,
            GetAllSettings => 2,
            DeleteSetting => 3,
            GetSetting | SaveSetting | Partition => 4,
            Environ => 1,
            SendKeys | AppActivate | Shell | Dir => 2,
            MsgBox => 5,
            InputBox => 7,
            // ── FileSystem by-name members ──
            // The single-argument forms (functions + the 1-arg name-statements).
            FreeFile | FileCurDir | FileLen | FileGetAttr | FileDateTime | FileEof | FileLof
            | FileSeek | FileLoc | FileKill | FileMkDir | FileRmDir | FileChDir | FileChDrive => 1,
            // The two-argument name-statements.
            FileSetAttr | FileCopy | FileAttr => 2,
            // Not a migrated bundle member (the parser-bound statements use
            // `library_statement_param_count`).
            _ => 0,
        }
    }

    /// The synthetic `VBA`-bundle location `(module, member)` for a **name-less**
    /// file STATEMENT — the funny-syntax forms parsed to dedicated CST nodes and
    /// lowered in `calcvba-bind/stmt.rs` (`Open`/`Close`/`Print #`/`Write #`/`Input #`/
    /// `Line Input #`/`Width #`/`Name … As`/`Lock`/`Unlock`/`Put`/`Get`). Returns
    /// `None` for any other id.
    ///
    /// This is the statement-form analogue of [`NativeImplId::library_member`]. It is a
    /// SEPARATE table because these ids have **empty** catalog `names` (they are not
    /// user-resolvable by name — `name_to_intrinsic` never returns them), so they
    /// cannot be guarded by the catalog-primary-name parity check that the by-name
    /// members use. Instead they are exported under fixed INTERNAL member names of the
    /// `FileSystem` module (chosen to read like the VBA keyword), and the binder
    /// emits a cross-bundle `ExportToken::ModuleFunc` import + `Op::CallExtern` to
    /// them — replacing the bespoke `CoreCallee::Native(File*)` lowering that
    /// `stmt.rs` used. A drift-guard test (`statement_members_are_native_library_procs`
    /// in `calcvba-bundle/vba_library`) asserts the bundle exports each of these.
    ///
    /// `FileSeek` is **not** here: its function form `Seek(n)` is a by-name member
    /// (`library_member` → `FileSystem.Seek`), and the `Seek #n, pos` STATEMENT reuses
    /// that same member (the `calcvba-lib` body dispatches on the argument count), so
    /// `stmt.rs` routes the statement through `library_member(FileSeek)`.
    pub fn library_statement_member(self) -> Option<(&'static str, &'static str)> {
        use NativeImplId::*;
        let member = match self {
            FileOpen => "Open",
            FileClose => "Close",
            FilePrint => "Print",
            FileWrite => "Write",
            FileInput => "Input",
            FileLineInput => "LineInput",
            FileWidth => "Width",
            FileRename => "Name",
            FileLock => "Lock",
            FileUnlock => "Unlock",
            FilePut => "Put",
            FileGetInto => "Get",
            _ => return None,
        };
        Some(("FileSystem", member))
    }

    /// The informational parameter count recorded on the bundle's
    /// [`ProcedureDescriptor`](crate::ProcedureDescriptor) for a name-less file
    /// statement member (see [`NativeImplId::library_statement_member`]) — its
    /// maximum fixed arity. The native body reads its arguments positionally and
    /// ignores this; variadic print/input forms cap their own args, so `0` stands in
    /// for them. `0` for any id that is not a statement member.
    pub fn library_statement_param_count(self) -> usize {
        use NativeImplId::*;
        match self {
            // `FileOpen(path, packed-mode, reclen)` — see `bind_open` in `stmt.rs`.
            FileOpen => 3,
            // `FileGetInto(handle, rec, type-code, str-len)` / `FilePut(handle, rec,
            // value, fixed-flag)` — fixed 4-tuples assembled by `bind_get`/`bind_put`.
            FileGetInto | FilePut => 4,
            // `FileClose([handle…])`, the `Print #`/`Write #`/`Input #` families and
            // `Width #`/`Name … As`/`Lock`/`Unlock` are variadic; cap at 0.
            FileClose | FilePrint | FileWrite | FileInput | FileLineInput | FileWidth
            | FileRename | FileLock | FileUnlock => 0,
            _ => 0,
        }
    }

    /// True when the body must reach host services (UI, filesystem, process,
    /// time, COM activation) rather than being a pure computation.
    pub fn is_host_sensitive(self) -> bool {
        matches!(
            self.module(),
            LibraryModule::FileIo | LibraryModule::Diagnostics
        ) || matches!(
            self,
            NativeImplId::DateNow
                | NativeImplId::DateLet
                | NativeImplId::TimeNow
                | NativeImplId::DateNowText
                | NativeImplId::TimeNowText
                | NativeImplId::Now
                | NativeImplId::Timer
                | NativeImplId::Command
                | NativeImplId::GetSetting
                | NativeImplId::GetAllSettings
                | NativeImplId::SaveSetting
                | NativeImplId::DeleteSetting
                | NativeImplId::MsgBox
                | NativeImplId::InputBox
                | NativeImplId::Beep
                | NativeImplId::DoEvents
                | NativeImplId::SendKeys
                | NativeImplId::AppActivate
                | NativeImplId::Shell
                | NativeImplId::Environ
                | NativeImplId::Dir
                | NativeImplId::CreateObject
                | NativeImplId::NewComObject
                | NativeImplId::GetObject
                | NativeImplId::ComSubscribeEvent
                | NativeImplId::ComUnsubscribeEvent
                | NativeImplId::ComEventCallbackSubscription
                | NativeImplId::ComEventCallbackArg
                | NativeImplId::ComReleaseEventCallback
                | NativeImplId::AppObject
                | NativeImplId::EvaluateForeign
        )
    }
}

/// The native body of a [`ProcedureDescriptor`](crate::ProcedureDescriptor):
/// either a pure/host **library function** ([`NativeImplId`], run through
/// `calcvba-lib` with no VM access) or a **built-in object method**
/// ([`NativeMethodId`], run inside the VM with `&mut self` access). The two are
/// dispatched differently by the VM — a `Library` body is invoked exactly like
/// `Op::CallNative { NativeCallee::Builtin(..) }` (its arguments arrive already
/// assembled, no frame is pushed), whereas a `Method` body runs via the VM's
/// `run_native_method` so it can mutate VM-held instance state.
///
/// This is what lets every ordinary built-in surface — both library functions
/// (Strings/Math/…) and built-in classes (`Collection`, …) — appear as members
/// of the synthetic `VBA` library bundle and dispatch through the ordinary
/// cross-bundle machinery, instead of via a bespoke `CoreCallee::Native` route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum NativeBody {
    /// A pure/host library function (`calcvba-lib`); the VM runs it with no frame,
    /// exactly as `Op::CallNative` runs a `NativeCallee::Builtin`.
    Library(NativeImplId),
    /// A built-in object's method, run inside the VM (`&mut self`) so it can reach
    /// VM-held instance state.
    Method(NativeMethodId),
}

/// The body of a built-in object's method that is implemented as native VM code
/// rather than bytecode. A `NativeMethodId` body runs inside the VM with
/// `&mut self` access — needed for built-in objects (`Collection`, …) whose
/// methods mutate VM-held instance state. A
/// [`ProcedureDescriptor`](crate::ProcedureDescriptor) carrying
/// `Some(NativeBody::Method(..))` is invoked by the VM directly via
/// `run_native_method` instead of pushing a bytecode frame; this is how the
/// synthetic `VBA` library bundle's classes get native method bodies while
/// dispatching through the ordinary class machinery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum NativeMethodId {
    /// `Collection.Add(item, [key], [before], [after])`.
    CollectionAdd,
    /// `Collection.Item(indexOrKey)` (also the default member).
    CollectionItem,
    /// `Collection.Count`.
    CollectionCount,
    /// `Collection.Remove(indexOrKey)`.
    CollectionRemove,
    /// `Collection.[_NewEnum]`.
    CollectionNewEnum,
}

/// Internal `StrConv` mode the binder uses for a `Byte() = String` store: the text's UTF-16LE
/// bytes. Outside the range of VBA's documented `vbStrConv` bits.
pub const STRCONV_UTF16_BYTES: i32 = 0x4000_0000;

/// Arguments at the runtime entry for the exported StrConv function. The extra slot
/// distinguishes it from older compiled Byte() assignments that use the internal mode.
pub const STRCONV_LIBRARY_ARGUMENTS: usize = 4;
