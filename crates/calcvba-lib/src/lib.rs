//! `calcvba-lib` — the native bodies of the VBA base library.
//!
//! Every currently cataloged `calcvba_bundle::NativeImplId` is dispatched here to
//! a Rust body. Pure functions compute over
//! `calcvba_runtime::Variant`; host-sensitive functions delegate to the
//! `calcvba_hal::HostServices` facets. Runtimes route every native built-in through
//! either [`invoke_context_free`] or [`invoke_contextual`]; there is deliberately
//! no safe dispatcher that accepts both a host and mutable library context (COM
//! dispatch and `Declare` are handled by the VM via the host directly, not here).
//!
//! Exhaustive matching proves coverage of the current internal catalog, not
//! completeness of the real VBA library. Member-level signature, VM3/JIT,
//! host/locale and Excel evidence is governed by system clause `LIB-VBA-001`.

use calcvba_runtime::ObjectRefExt;
mod format;
pub mod triage;
pub use triage::{
    Prediction, PredictionSource, capabilities_of, predicted_capabilities,
    predicted_capabilities_lexical,
};
mod host;
mod math;
pub mod objects;
mod pure;
pub mod regexp;
mod trig;
/// The check of `CreateObject`'s ServerName, which the engine's own Dictionary also asks.
pub use host::server_is_this_computer;
/// Unboxed numeric kernels shared by Variant callers and native exports.
pub use pure::{abs_f64, next_random, sqr_f64};
/// Host-independent value operations shared with owning typed execution.
pub use pure::{cstr as convert_to_string, var_type as variant_type_code};
/// Borrowed UTF-16 slice and scalar fast paths shared with VM3.
pub use pure::{
    date_add_gregorian_units, instr_binary_units, mid_units, replace_binary_units,
    round_f64_digits, trim_units, ucase_units,
};

use calcvba_bundle::NativeImplId;
use calcvba_hal::{HalError, HalErrorKind, HostServices};
use calcvba_runtime::calendar::{self, Calendar as CalendarMode};
use calcvba_runtime::variant::VarType as Vt;
use calcvba_runtime::{
    Utf16String, Variant, coerce::coerce_to, variant::VarType, variant_to_vba_string,
    vba_error::error_description,
};

/// A VBA run-time error raised by a library body (number + message).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibError {
    pub code: i32,
    pub message: Utf16String,
}

pub type LibResult<T> = Result<T, LibError>;

impl LibError {
    /// `detail` says what went wrong; `Err.Description` is VBA's text for `code` when it has one.
    pub fn new(code: i32, detail: impl AsRef<str>) -> Self {
        Self {
            code,
            message: error_description(code, detail.as_ref()).into(),
        }
    }
    /// Run-time error 13 — Type mismatch.
    pub fn type_mismatch(detail: impl AsRef<str>) -> Self {
        Self::new(13, detail)
    }
    /// Run-time error 6 — Overflow.
    pub fn overflow(detail: impl AsRef<str>) -> Self {
        Self::new(6, detail)
    }
    /// Run-time error 5 — Invalid procedure call or argument.
    pub fn invalid_call(detail: impl AsRef<str>) -> Self {
        Self::new(5, detail)
    }
    /// Run-time error 94 — Invalid use of Null.
    pub fn invalid_use_of_null() -> Self {
        Self::new(94, "")
    }
}

impl From<String> for LibError {
    fn from(message: String) -> Self {
        LibError::type_mismatch(message)
    }
}

impl From<HalError> for LibError {
    fn from(err: HalError) -> Self {
        // Preserve the rich VBA `Err.Number` the HAL recovered from the host (e.g.
        // 429/432 for a failed COM activation, or a Declare host code); only fall
        // back to the generic invalid-call (5) when the HAL gave no host code.
        // (The COM *dispatch* path reaches the VM via `Fault::from_hal` instead,
        // which already threads `host_error_code`.)
        // A description the host gave (or VBA's default text for its number) is the
        // `Err.Description`, as on the dispatch path.
        let (code, message) = match (err.host_error_code, err.host_error_info) {
            (Some(code), Some(info)) if info.description.is_some() => {
                (code, info.description.unwrap_or_default())
            }
            (Some(code), _) => (code, error_description(code, &err.message).into()),
            (None, _) => (5, err.message.into()),
        };
        LibError { code, message }
    }
}

/// Mutable per-execution library state: RNG, Calendar and built-in object identities.
/// Contextual built-ins never call the host; context-free built-ins receive no
/// mutable context, which permits a host operation such as `DoEvents` to re-enter
/// the owning VBA session without aliasing this state.
#[derive(Debug, Clone)]
pub struct LibContext {
    /// `Rnd`/`Randomize` LCG state.
    pub rng_state: u64,
    /// Whether this execution set the calendar, which as the thread's own ends with it.
    calendar_set: bool,
    user_forms: Option<Variant>,
    err_object: Option<Variant>,
}

impl Default for LibContext {
    fn default() -> Self {
        // VBA's `Rnd` is deterministic until `Randomize`; the 24-bit LCG starts
        // from this fixed default seed.
        Self {
            rng_state: 0x0005_0000,
            calendar_set: false,
            user_forms: None,
            err_object: None,
        }
    }
}

/// A live view of this session's UserForms collection. The host can update it
/// during callbacks without retaining a borrow of the library.
#[derive(Clone)]
pub struct UserForms(calcvba_runtime::ObjectRef);

impl LibContext {
    pub fn form_loaded(&mut self, form: &calcvba_runtime::ObjectRef) {
        self.user_forms().loaded(form);
    }

    pub fn form_unloaded(&mut self, form: &calcvba_runtime::ObjectRef) {
        if self.user_forms.is_some() {
            self.user_forms().unloaded(form);
        }
    }

    pub fn user_forms(&mut self) -> UserForms {
        UserForms(
            self.user_forms
                .get_or_insert_with(objects::new_user_forms)
                .as_object_ref()
                .expect("UserForms object"),
        )
    }
}

impl UserForms {
    /// A form the host loaded joins UserForms in load order.
    pub fn loaded(&self, form: &calcvba_runtime::ObjectRef) {
        let identity = form.is_identity();
        self.0.with_native_collection(|forms| {
            if !forms.values().iter().any(|f| {
                f.as_object_ref()
                    .is_some_and(|f| f.is_identity() == identity)
            }) {
                let _ = forms.add(Variant::from_object_ref(form.clone()), None, None, None);
            }
        });
    }

    /// A form the host unloaded leaves `UserForms`.
    pub fn unloaded(&self, form: &calcvba_runtime::ObjectRef) {
        let identity = form.is_identity();
        self.0.with_native_collection(|forms| {
            if let Some(index) = forms.values().iter().position(|f| {
                f.as_object_ref()
                    .is_some_and(|f| f.is_identity() == identity)
            }) {
                let _ = forms.remove(&calcvba_runtime::collection::Selector::Index(
                    index as i32 + 1,
                ));
            }
        });
    }
}

impl Drop for LibContext {
    fn drop(&mut self) {
        if self.calendar_set {
            calendar::reset_thread();
        }
    }
}

/// Outcome distinction for the context-free built-in dispatcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextFreeInvokeError {
    /// This ID belongs to the context-only dispatcher and did not call the host.
    ContextRequired,
    /// The context-free body ran and raised a VBA library fault.
    Library(LibError),
}

/// Whether a built-in requires mutable per-execution library context.
///
/// Calendar-sensitive operations read the calling session's Calendar setting.
/// Host calls use the separate context-free dispatcher.
pub const fn is_contextual(id: NativeImplId) -> bool {
    matches!(
        id,
        NativeImplId::Format
            | NativeImplId::DateSerial
            | NativeImplId::DateValue
            | NativeImplId::DateAdd
            | NativeImplId::DateDiff
            | NativeImplId::Year
            | NativeImplId::Month
            | NativeImplId::Day
            | NativeImplId::DatePart
            | NativeImplId::Rnd
            | NativeImplId::Randomize
            | NativeImplId::Calendar
            | NativeImplId::CalendarLet
            | NativeImplId::UserForms
            | NativeImplId::ErrObjectValue
    )
}

// ── Argument / value helpers (shared by the family modules) ──────────────────

pub(crate) fn need(args: &[Variant], index: usize) -> LibResult<&Variant> {
    args.get(index)
        .ok_or_else(|| LibError::invalid_call(format!("missing argument {index}")))
}

pub(crate) fn opt(args: &[Variant], index: usize) -> Option<&Variant> {
    args.get(index).filter(|arg| {
        !(arg.vtype() == VarType::Error && arg.as_error_code() == Some(0x8002_0004u32 as i32))
    })
}

/// Read any numeric Variant as `f64`. Reads `LongLong`/`Single`/`Currency`
/// directly (the `coerce_to` table has no path for them) and routes the rest
/// (`Integer`/`Long`/`Byte`/`Boolean`/`Date`/`Empty`) through `Double`.
pub(crate) fn as_f64(value: &Variant) -> LibResult<f64> {
    if value.vtype() == VarType::Object && value.as_object_ref().is_none() {
        return Err(LibError::new(
            91,
            "Object variable or With block variable not set",
        ));
    }
    if value.vtype() == VarType::Null {
        return Err(LibError::invalid_use_of_null());
    }
    if let Some(v) = value.as_f64() {
        return Ok(v); // Double
    }
    if let Some(v) = value.as_i32() {
        return Ok(f64::from(v)); // Long
    }
    if let Some(v) = value.as_i16() {
        return Ok(f64::from(v)); // Integer
    }
    if let Some(v) = value.as_f32() {
        return Ok(v as f64); // Single
    }
    if let Some(v) = value.as_i64() {
        return Ok(v as f64); // LongLong
    }
    if let Some(v) = value.as_currency_scaled_i64() {
        return Ok(v as f64 / 10_000.0); // Currency (fixed 4-dp scale)
    }
    if value.raw_vt() == 0 {
        return Ok(0.0); // Empty
    }
    coerce_to(value, VarType::Double)?
        .as_f64()
        .ok_or_else(|| LibError::type_mismatch("expected a numeric value"))
}

/// Read any numeric Variant as `i64`, using VBA's banker's rounding for
/// fractional values. (`coerce_to` has no `LongLong`/`Double→Long` path.)
pub(crate) fn as_i64(value: &Variant) -> LibResult<i64> {
    if let Some(v) = value.as_i32() {
        return Ok(i64::from(v)); // Long
    }
    if let Some(v) = value.as_i16() {
        return Ok(i64::from(v)); // Integer
    }
    if let Some(v) = value.as_i64() {
        return Ok(v); // LongLong
    }
    if value.raw_vt() == 0 {
        return Ok(0); // Empty
    }
    let d = as_f64(value)?;
    if !d.is_finite() || d.abs() >= 9.223_372_036_854_775e18 {
        return Err(LibError::overflow("integer overflow"));
    }
    Ok(d.round_ties_even() as i64)
}

pub(crate) fn as_i16(value: &Variant) -> LibResult<i16> {
    let v = as_i64(value)?;
    i16::try_from(v).map_err(|_| LibError::overflow("value does not fit in Integer"))
}

pub(crate) fn as_i32(value: &Variant) -> LibResult<i32> {
    let v = as_i64(value)?;
    i32::try_from(v).map_err(|_| LibError::overflow("value does not fit in Long"))
}

pub(crate) fn as_usize(value: &Variant) -> LibResult<usize> {
    let v = as_i64(value)?;
    usize::try_from(v).map_err(|_| LibError::invalid_call("expected a non-negative count"))
}

/// Read a guest-controlled **allocation** count (`String`/`Space`/… lengths) as a
/// `usize`, bounded to VBA's `Long` range. VBA passes these counts as `Long`, so a
/// value outside `0..=2^31-1` is invalid: a negative is "Invalid procedure call" (5),
/// and an out-of-`Long` magnitude is "Overflow" (6). This prevents a garbage/huge
/// count from driving an unbounded host allocation that would abort the process —
/// guest code must never be able to crash the VM.
pub(crate) fn alloc_count(value: &Variant) -> LibResult<usize> {
    let v = as_i64(value)?;
    if v < 0 {
        return Err(LibError::invalid_call(format!(
            "negative allocation count {v}"
        )));
    }
    if v > i64::from(i32::MAX) {
        return Err(LibError::overflow(format!(
            "allocation count {v} exceeds Long range"
        )));
    }
    Ok(v as usize)
}

pub(crate) fn as_str(value: &Variant) -> LibResult<String> {
    if value.vtype() == VarType::Null {
        return Err(LibError::invalid_use_of_null());
    }
    Ok(variant_to_vba_string(value)?.as_str())
}

pub(crate) fn vstr(text: impl Into<String>) -> Variant {
    Variant::from_string(text.into())
}
pub(crate) fn vf64(value: f64) -> Variant {
    Variant::from_f64(value)
}
pub(crate) fn vi32(value: i32) -> Variant {
    Variant::from_i32(value)
}
pub(crate) fn vbool(value: bool) -> Variant {
    Variant::from_bool(value)
}
/// The empty/void return for statement-form library calls whose result is
/// discarded — a true `Empty` Variant.
pub(crate) fn vunit() -> Variant {
    Variant::empty()
}

/// Validate arguments to a string-typed library alias that rejects Null.
pub fn validate_string_alias_args(id: NativeImplId, args: &[Variant]) -> LibResult<()> {
    if args.iter().any(|arg| arg.vtype() == Vt::Null) {
        // String$ validates its count before rejecting a Null character.
        if id == NativeImplId::StringRepeat
            && let Some(count) = args.first().filter(|arg| arg.vtype() != Vt::Null)
        {
            alloc_count(count)?;
        }
        return Err(LibError::invalid_use_of_null());
    }
    Ok(())
}

/// Whether a `Null` argument makes the built-in's result `Null`. Only the argument that
/// carries the text or date propagates: a `Null` in a numeric or option argument raises
/// "Invalid use of Null" (94) from the coercion. `String` handles a Null character
/// before checking its count. String-typed `$` aliases are validated separately.
fn null_propagates(id: NativeImplId, args: &[Variant]) -> bool {
    use NativeImplId::*;
    let is_null = |i: usize| args.get(i).is_some_and(|a| a.vtype() == Vt::Null);
    match id {
        Len | LenB | Left | LeftB | Right | RightB | Mid | MidB | LCase | UCase | Trim | LTrim
        | RTrim | Hex | Oct | Str | Round | Year | Month | Day | Weekday | Hour | Minute
        | Second => is_null(0),
        StrComp | Like => is_null(0) || is_null(1),
        InStr | InStrB => {
            let base = usize::from(args.len() >= 3);
            is_null(base) || is_null(base + 1)
        }
        DateAdd => is_null(2),
        DateDiff => is_null(1) || is_null(2),
        DatePart => is_null(1),
        _ => false,
    }
}

/// The body of a built-in that only reads its arguments and answers.
pub type PureBody = fn(&[Variant]) -> LibResult<Variant>;

/// The body of `id`, if it calls no host and needs no [`LibContext`]. It does not know the rule
/// that a `Null` text makes the result `Null`, nor a `$` name's refusal of one:
/// [`invoke_context_free`] and [`validate_string_alias_args`] do.
pub const fn pure_body(id: NativeImplId) -> Option<PureBody> {
    use NativeImplId::*;
    let body: PureBody = match id {
        Len => pure::len,
        LenB => pure::len_b,
        Left => pure::left,
        LeftB => pure::left_b,
        AscB => pure::asc_b,
        ChrB => pure::chr_b,
        InStrB => pure::instr_b,
        MidB => pure::mid_b,
        Right => pure::right,
        RightB => pure::right_b,
        Mid => pure::mid,
        InStr => |args| pure::instr(args, false),
        InStrRev => |args| pure::instr(args, true),
        LCase => pure::lcase,
        UCase => pure::ucase,
        Replace => pure::replace,
        Trim => |args| pure::trim(args, true, true),
        LTrim => |args| pure::trim(args, true, false),
        RTrim => |args| pure::trim(args, false, true),
        StrComp => pure::str_comp,
        Chr => pure::chr,
        Asc => pure::asc,
        ChrW => pure::chr_w,
        AscW => pure::asc_w,
        Space => pure::space,
        StringRepeat => pure::string_repeat,
        StrReverse => pure::str_reverse,
        Join => pure::join,
        Format => |args| pure::format(args, calendar::current()),
        Abs => pure::abs,
        Int => pure::int_floor,
        Fix => pure::fix_trunc,
        Sgn => pure::sgn,
        Round => pure::round,
        Sqr => pure::sqr,
        Sin => |args| pure::trig(args, trig::sin),
        Cos => |args| pure::trig(args, trig::cos),
        Log => pure::log,
        Exp => pure::exp,
        Atn => |args| pure::math1(args, math::atan),
        Tan => |args| pure::trig(args, trig::tan),
        TimeSerial => pure::time_serial,
        Weekday => |args| pure::date_part(args, pure::DatePart::Weekday, CalendarMode::Gregorian),
        Hour => |args| pure::date_part(args, pure::DatePart::Hour, CalendarMode::Gregorian),
        Minute => |args| pure::date_part(args, pure::DatePart::Minute, CalendarMode::Gregorian),
        Second => |args| pure::date_part(args, pure::DatePart::Second, CalendarMode::Gregorian),
        Hex => pure::hex,
        Oct => pure::oct,
        CStr => pure::cstr,
        Like => pure::like,
        Val => pure::val,
        CDate => pure::cdate,
        CDbl => pure::cdbl,
        CSng => pure::csng,
        CInt => pure::cint,
        CLng => pure::clng,
        CByte => pure::cbyte,
        CBool => pure::cbool,
        CCur => pure::ccur,
        Fv => pure::fv,
        Pv => pure::pv,
        Pmt => pure::pmt,
        NPer => pure::nper,
        IPmt => pure::ipmt,
        PPmt => pure::ppmt,
        IsNumeric => pure::is_numeric,
        IsObject => |args| pure::is_vtype(args, |t| matches!(t, Vt::Object)),
        IsNull => |args| pure::is_vtype(args, |t| matches!(t, Vt::Null)),
        IsEmpty => |args| pure::is_vtype(args, |t| matches!(t, Vt::Empty)),
        _ => return None,
    };
    Some(body)
}

/// Invoke a built-in that does not access [`LibContext`].
///
/// The exhaustive match is the admission policy: adding a native ID requires an
/// explicit decision here. `Rnd` and `Randomize` return `ContextRequired` before
/// any host or library body is called.
pub fn invoke_context_free(
    id: NativeImplId,
    args: &[Variant],
    host: &dyn HostServices,
) -> Result<Variant, ContextFreeInvokeError> {
    use NativeImplId::*;
    // VBA propagates `Null` through the value-returning unsuffixed string functions: if any
    // argument is `Null`, the result is `Null` (these otherwise reach `as_str` →
    // `variant_to_vba_string`, which raises Type mismatch 13 on `Null`). The string-typed
    // `$` aliases are distinguished by the VM's library import metadata and raise 94 before
    // reaching this shared unsuffixed body.
    if null_propagates(id, args) {
        return Ok(Variant::null());
    }
    let result = match id {
        // ── Bodies that only read their arguments ──
        Len | LenB | Left | LeftB | AscB | ChrB | InStrB | MidB | Right | RightB | Mid | InStr
        | InStrRev | LCase | UCase | Replace | Trim | LTrim | RTrim | StrComp | Chr | Asc
        | ChrW | AscW | Space | StringRepeat | StrReverse | Join | Abs | Int | Fix | Sgn
        | Round | Sqr | Sin | Cos | Log | Exp | Atn | Tan | TimeSerial | Weekday | Hour
        | Minute | Second | Hex | Oct | CStr | Like | Val | CDate | CDbl | CSng | CInt | CLng
        | CByte | CBool | CCur | Fv | Pv | Pmt | NPer | IPmt | PPmt | IsNumeric | IsObject
        | IsNull | IsEmpty => match pure_body(id) {
            Some(body) => body(args),
            None => return Err(ContextFreeInvokeError::ContextRequired),
        },

        // ── Strings ──
        MidStmt => pure::mid_stmt(args),
        MidBStmt => pure::mid_b_stmt(args),
        LSetStmt => pure::lset_stmt(args),
        RSetStmt => pure::rset_stmt(args),
        Split => pure::split(args),
        StrConv => pure::str_conv(args),
        Format => return Err(ContextFreeInvokeError::ContextRequired),
        FormatNumber => pure::format_number(args),
        FormatCurrency => pure::format_currency(args),
        FormatPercent => pure::format_percent(args),
        FormatDateTime => pure::format_date_time(args),
        Filter => pure::filter(args),

        // ── Math ──
        // Abs/Int/Fix preserve the argument's numeric subtype (Abs promotes on
        // overflow); Sgn always returns Integer. The transcendentals below stay
        // `math1` (Double).

        // ── DateTime ──
        Calendar | CalendarLet | UserForms | ErrObjectValue | DateSerial | DateValue | DateAdd
        | DateDiff | Year | Month | Day | DatePart => {
            return Err(ContextFreeInvokeError::ContextRequired);
        }
        Load | Unload => objects::load_unload(args),
        FileInputBytes => host::file_input_bytes(args, host),
        FileReset => host::file_close(&[vi32(0)], host),
        FileWidthFunction => host::file_width(args, host),
        MacID => pure::mac_id(args),
        MacScript => pure::mac_script(args),
        AppleScriptTask => pure::apple_script_task(args),
        GrantAccessToMultipleFiles => pure::grant_access_to_multiple_files(args),
        IMEStatus => Ok(vi32(0)),
        TimeValue => pure::time_value(args),
        MonthName => pure::month_name(args),
        WeekdayName => pure::weekday_name(args),
        DateNow => host::date_now(host),
        // The VBA session has no permission to change the system clock.
        DateLet => Err(LibError::new(70, "Permission denied")),
        TimeNow => host::time_now(host),
        DateNowText => host::date_now_text(host),
        TimeNowText => host::time_now_text(host),
        Now => host::now(host),
        Timer => host::timer(host),

        // ── Conversion ──
        Str => pure::str_fn(args),
        CVDate => pure::cvdate(args),
        CVErr => pure::cverr(args),
        CLngLng | CLngPtr => pure::clnglng(args),
        CDec => pure::cdec(args),
        CVar => pure::cvar(args),

        // ── Random ──
        Rnd | Randomize => return Err(ContextFreeInvokeError::ContextRequired),

        // ── Financial ──
        Npv => pure::npv(args),
        Irr => pure::irr(args),
        Mirr => pure::mirr(args),
        Rate => pure::rate(args),
        Sln => pure::sln(args),
        Syd => pure::syd(args),
        Ddb => pure::ddb(args),

        // ── Information ──
        IsArray => pure::is_vtype(args, |t| matches!(t, Vt::ArrayVariant)),
        VarType
            if args
                .first()
                .and_then(Variant::as_object_ref)
                .is_some_and(|object| objects::is_err(&object)) =>
        {
            Ok(vi32(3))
        }
        VarType => match args
            .first()
            .and_then(Variant::as_object_ref)
            .filter(|object| !object.is_project_instance())
        {
            Some(object) => match calcvba_hal::host_objects::default_value(host, &object) {
                Ok(Some(value)) => pure::var_type(&[value]),
                Ok(None) => pure::var_type(args),
                Err(error) => Err(LibError::from(error)),
            },
            None => pure::var_type(args),
        },
        TypeName => {
            if let [value] = args
                && let Some(object) = value.as_object_ref()
                && (object.is_project_instance() || object.native_collection_snapshot().is_some())
                && let Some(descriptor) = object.try_class_descriptor()
            {
                return Ok(Variant::from_string(descriptor.type_name()));
            }
            if let Some(object) = args.first().and_then(Variant::as_object_ref)
                && !object.is_project_instance()
            {
                match calcvba_hal::host_objects::type_name(host, &object) {
                    Ok(Some(name)) => return Ok(Variant::from_string(name)),
                    Err(error) if error.kind == HalErrorKind::PolicyDenied => {
                        return Err(ContextFreeInvokeError::Library(error.into()));
                    }
                    Ok(None) | Err(_) => {}
                }
            }
            pure::type_name(args)
        }
        IsError => pure::is_vtype(args, |t| matches!(t, Vt::Error)),
        IsDate => pure::is_date(args),
        IsMissing => pure::is_missing(args),
        ErrorText => pure::error_text(args),
        IIf => pure::iif(args),
        Choose => pure::choose(args),
        Switch => pure::switch(args),
        Rgb => pure::rgb(args),
        QbColor => pure::qb_color(args),

        // ── Interaction (pure) ──
        Partition => pure::partition(args),

        // ── File / Console I/O ──
        // `FreeFile` is an `Integer` (a file number is 1-511).
        FreeFile => host::free_file(args, host).map(|number| {
            match number.as_i32().and_then(|n| i16::try_from(n).ok()) {
                Some(n) => Variant::from_i16(n),
                None => number,
            }
        }),
        FileOpen => host::file_open(args, host),
        FileClose => host::file_close(args, host),
        FileKill => host::file_kill(args, host),
        FileMkDir => host::file_mkdir(args, host),
        FileRmDir => host::file_rmdir(args, host),
        FileCurDir => host::file_cur_dir(args, host),
        FileChDir => host::file_ch_dir(args, host),
        FileLen => host::file_len(args, host),
        FileCopy => host::file_copy(args, host),
        FileGetAttr => host::file_get_attr(args, host),
        FileSetAttr => host::file_set_attr(args, host),
        FileChDrive => host::file_ch_drive(args, host),
        FileDateTime => host::file_date_time(args, host),
        FileRead => host::file_read(args, host),
        FileWrite => host::file_write(args, host),
        FilePrint => host::file_print(args, host),
        ConsolePrint => host::console_print(args, host),
        FileInput => host::file_input(args, host),
        FileInputChars => host::file_input_chars(args, host),
        ConsoleInput => host::console_input(args, host),
        FileLineInput => host::file_line_input(args, host),
        ConsoleLineInput => host::console_line_input(host),
        FileEof => host::file_eof(args, host),
        FileLof => host::file_lof(args, host),
        FileSeek => host::file_seek(args, host),
        FileAttr => host::file_attr(args, host),
        FileLoc => host::file_loc(args, host),
        FilePut => host::file_put(args, host),
        FileGetInto => host::file_get_into(args, host),
        FileWidth => host::file_width(args, host),
        FileRename => host::file_rename(args, host),
        FileLock => host::file_lock(args, host),
        FileUnlock => host::file_unlock(args, host),

        // ── Interaction / host ──
        Command => host::command(host),
        GetSetting => host::get_setting(args, host),
        GetAllSettings => host::get_all_settings(args, host),
        SaveSetting => host::save_setting(args, host),
        DeleteSetting => host::delete_setting(args, host),
        MsgBox => host::msg_box(args, host),
        InputBox => host::input_box(args, host),
        Beep => host::beep(host),
        DoEvents => host::do_events(host),
        SendKeys => host::send_keys(args, host),
        AppActivate => host::app_activate(args, host),
        Shell => host::shell(args, host),
        Environ => host::environ(args, host),
        Dir => host::dir(args, host),
        CreateObject => host::create_object(args, host),
        NewComObject => host::new_com_object(args, host),
        GetObject => host::get_object(args, host),
        ComSubscribeEvent => host::com_subscribe_event(args, host),
        ComUnsubscribeEvent => host::com_unsubscribe_event(args, host),
        ComEventCallbackSubscription => host::com_event_callback_subscription(args, host),
        ComEventCallbackArg => host::com_event_callback_arg(args, host),
        ComReleaseEventCallback => host::com_release_event_callback(args, host),
        AppObject => host::app_object(args, host),
        EvaluateForeign => host::evaluate_foreign(args, host),

        // ── Diagnostics ──
        DebugPrint => host::debug_print(args, host),
        DeferredCompileError => Err(LibError::invalid_call(
            "compile failure requires a VBA session",
        )),
    };
    result.map_err(ContextFreeInvokeError::Library)
}

/// Read any host input needed by a contextual call before borrowing its library state.
/// Omitted `Randomize` uses the system timer; explicit `Empty` is the measured zero seed.
pub fn prepare_contextual_args<'a>(
    id: NativeImplId,
    args: &'a [Variant],
    host: &dyn HostServices,
) -> LibResult<std::borrow::Cow<'a, [Variant]>> {
    if id == NativeImplId::Randomize && opt(args, 0).is_none() {
        return Ok(std::borrow::Cow::Owned(vec![host::timer(host)?]));
    }
    Ok(std::borrow::Cow::Borrowed(args))
}

/// Invoke one of the context-dependent built-ins.
///
/// This dispatcher has no host parameter by construction. Passing a context-free
/// ID is an internal routing fault rather than a fallback to host dispatch.
pub fn invoke_contextual(
    id: NativeImplId,
    args: &[Variant],
    ctx: &mut LibContext,
) -> LibResult<Variant> {
    if is_contextual(id) && null_propagates(id, args) {
        return Ok(Variant::null());
    }
    let calendar = calendar::current();
    match id {
        NativeImplId::Format => pure::format(args, calendar),
        NativeImplId::DateSerial => pure::date_serial(args, calendar),
        NativeImplId::DateValue => pure::date_value(args, calendar),
        NativeImplId::DateAdd => pure::date_add(args, calendar),
        NativeImplId::DateDiff => pure::date_diff(args, calendar),
        NativeImplId::Year => pure::date_part(args, pure::DatePart::Year, calendar),
        NativeImplId::Month => pure::date_part(args, pure::DatePart::Month, calendar),
        NativeImplId::Day => pure::date_part(args, pure::DatePart::Day, calendar),
        NativeImplId::DatePart => pure::vba_datepart(args, calendar),
        NativeImplId::ErrObjectValue => {
            Ok(ctx.err_object.get_or_insert_with(objects::new_err).clone())
        }
        NativeImplId::UserForms => {
            let forms = ctx.user_forms.get_or_insert_with(objects::new_user_forms);
            match args {
                [] => Ok(forms.clone()),
                [index] => {
                    let forms = forms.as_object_ref().expect("UserForms object");
                    objects::user_form_item(
                        &forms.native_collection_snapshot().unwrap_or_default(),
                        index,
                    )
                }
                _ => Err(LibError::new(9, "Subscript out of range")),
            }
        }
        NativeImplId::Calendar => Ok(vi32(i32::from(calendar == CalendarMode::Hijri))),
        NativeImplId::CalendarLet => {
            calendar::set_current(match as_i32(need(args, 0)?)? {
                0 => CalendarMode::Gregorian,
                1 => CalendarMode::Hijri,
                _ => return Err(LibError::invalid_call("Invalid Calendar value")),
            });
            ctx.calendar_set = true;
            Ok(vunit())
        }
        NativeImplId::Rnd => pure::rnd(args, ctx),
        NativeImplId::Randomize => pure::randomize(args, ctx),
        _ => Err(LibError::invalid_call(format!(
            "context-free built-in {id:?} reached contextual dispatch"
        ))),
    }
}

#[cfg(test)]
mod dispatch_policy_tests {
    use super::*;
    use calcvba_hal::HostPolicy;
    use calcvba_hal::adapters::null::NullHostServices;

    #[test]
    fn transcendentals_match_recorded_excel_bits() {
        let host = NullHostServices::new(HostPolicy::default());
        for line in include_str!("../../../docs/research/math-shape/MathShape.excel.txt").lines() {
            let mut fields = line.split_whitespace();
            let id = match fields.next() {
                Some("sin") => NativeImplId::Sin,
                Some("cos") => NativeImplId::Cos,
                Some("tan") => NativeImplId::Tan,
                Some("atn") => NativeImplId::Atn,
                Some("exp") => NativeImplId::Exp,
                Some("log") => NativeImplId::Log,
                _ => continue,
            };
            let bits = u64::from_str_radix(fields.next().unwrap(), 16).unwrap();
            let args = [Variant::from_f64(f64::from_bits(bits))];
            let actual = match invoke_context_free(id, &args, &host) {
                Ok(value) => format!("{:016X}", value.as_f64().unwrap().to_bits()),
                Err(ContextFreeInvokeError::Library(error)) => format!("ERR{}", error.code),
                Err(error) => panic!("{line}: {error:?}"),
            };
            assert_eq!(actual, fields.next().unwrap(), "{line}");
        }
    }

    #[test]
    fn odd_trigonometric_functions_preserve_negative_zero() {
        let host = NullHostServices::new(HostPolicy::default());
        let input = -0.0_f64;
        let args = [Variant::from_f64(input)];
        for id in [NativeImplId::Sin, NativeImplId::Tan] {
            let result = invoke_context_free(id, &args, &host).unwrap();
            assert_eq!(
                result.as_f64().unwrap().to_bits(),
                input.to_bits(),
                "{id:?}"
            );
        }
    }

    #[test]
    fn context_free_dispatch_rejects_stateful_entries() {
        let host = NullHostServices::new(HostPolicy::default());

        assert_eq!(
            invoke_context_free(NativeImplId::Rnd, &[], &host),
            Err(ContextFreeInvokeError::ContextRequired)
        );
        assert_eq!(
            invoke_context_free(NativeImplId::Randomize, &[], &host),
            Err(ContextFreeInvokeError::ContextRequired)
        );
        assert!(matches!(
            invoke_context_free(NativeImplId::DoEvents, &[], &host),
            Err(ContextFreeInvokeError::Library(_))
        ));
    }

    #[test]
    fn randomize_reads_timer_before_contextual_dispatch_and_keeps_explicit_empty() {
        let host = NullHostServices::new(HostPolicy::default());
        let args = prepare_contextual_args(NativeImplId::Randomize, &[], &host).unwrap();
        assert_eq!(args[0].as_f32(), Some(45_296.0));
        let mut implicit = LibContext::default();
        let mut explicit = LibContext::default();
        invoke_contextual(NativeImplId::Randomize, &args, &mut implicit).unwrap();
        invoke_contextual(
            NativeImplId::Randomize,
            &[host::timer(&host).unwrap()],
            &mut explicit,
        )
        .unwrap();
        assert_eq!(implicit.rng_state, explicit.rng_state);
        let empty = [Variant::empty()];
        let args = prepare_contextual_args(NativeImplId::Randomize, &empty, &host).unwrap();
        assert_eq!(args[0].vtype(), Vt::Empty);
        invoke_contextual(NativeImplId::Randomize, &args, &mut explicit).unwrap();
        assert_eq!(explicit.rng_state, 0);
    }

    #[test]
    fn complete_catalog_classifies_stateful_entries_as_contextual() {
        let contextual: Vec<_> = NativeImplId::ALL
            .iter()
            .copied()
            .filter(|id| is_contextual(*id))
            .collect();

        assert_eq!(
            contextual,
            vec![
                NativeImplId::Format,
                NativeImplId::Calendar,
                NativeImplId::CalendarLet,
                NativeImplId::DateSerial,
                NativeImplId::DateValue,
                NativeImplId::DateAdd,
                NativeImplId::DateDiff,
                NativeImplId::Year,
                NativeImplId::Month,
                NativeImplId::Day,
                NativeImplId::DatePart,
                NativeImplId::ErrObjectValue,
                NativeImplId::UserForms,
                NativeImplId::Rnd,
                NativeImplId::Randomize
            ]
        );
    }

    #[test]
    fn contextual_dispatch_cannot_reach_host_capable_entries() {
        let mut ctx = LibContext::default();

        assert!(invoke_contextual(NativeImplId::Rnd, &[], &mut ctx).is_ok());
        assert!(matches!(
            invoke_contextual(NativeImplId::DoEvents, &[], &mut ctx),
            Err(LibError { code: 5, .. })
        ));
    }
}
