//! Owning physical storage and exact continuation position for typed execution.
//! Global storage is the session's canonical Variant store; there is no mirror.
use super::{INLINE_TYPED_SLOTS, ScalarBits, ScalarLayout, ScalarType};
use calcvba_host_api::{HostObject, Slot, Value, ValueSlot};
use calcvba_runtime::Variant;
use std::{
    ops::{Deref, DerefMut},
    rc::Rc,
};

pub const SUSPENDED: i32 = -2;
/// Return to the shared activation-stack driver for a call/error-state operation.
pub const CONTROL: i32 = -3;
pub const FINISHED_PC: u32 = u32::MAX;
const SCRATCH_CAPACITY: usize = 16;
/// Private generated-code ABI. Every nonnull object slot owns one reference.
/// Local slots `0..INLINE_TYPED_SLOTS` stay inline (allocation-free for common
/// procedures); larger procedures up to `MAX_TYPED_SLOTS` allocate only the
/// overflow tail on the heap.
#[repr(C)]
pub struct RawActivation {
    pub slots: [ScalarBits; INLINE_TYPED_SLOTS],
    pub overflow_slots: *mut ScalarBits,
    pub overflow_len: usize,
    pub pc: u32,
    pub global_base: usize,
    pub remaining_operations: u64,
    aliases: FrameAliases,
    globals: *mut Variant,
    global_len: usize,
    pub(crate) layout: *const ScalarLayout,
    variants: *mut Variant,
    variant_len: usize,
    scratch: [Scratch; SCRATCH_CAPACITY],
    scratch_len: usize,
    pub(super) iterators: std::collections::HashMap<usize, calcvba_host_api::HostEnumerator>,
    pub(super) param_arrays: std::collections::HashMap<usize, Vec<Option<Alias>>>,
}
impl RawActivation {
    #[inline]
    pub(super) unsafe fn slot_ptr(raw: *mut Self, index: usize) -> Result<*mut ScalarBits, i32> {
        if index < INLINE_TYPED_SLOTS {
            // SAFETY: raw points to a live RawActivation; index < INLINE_TYPED_SLOTS.
            return Ok(unsafe {
                std::ptr::addr_of_mut!((*raw).slots)
                    .cast::<ScalarBits>()
                    .add(index)
            });
        }
        let offset = index - INLINE_TYPED_SLOTS;
        // SAFETY: raw points to a live RawActivation.
        let (overflow, len) = unsafe { ((*raw).overflow_slots, (*raw).overflow_len) };
        if offset >= len || overflow.is_null() {
            return Err(5);
        }
        // SAFETY: offset < len and overflow owns an initialized slice of that length.
        Ok(unsafe { overflow.add(offset) })
    }
    #[inline]
    pub(super) unsafe fn slot(&self, index: usize) -> Result<ScalarBits, i32> {
        if index < INLINE_TYPED_SLOTS {
            return Ok(self.slots[index]);
        }
        let offset = index - INLINE_TYPED_SLOTS;
        if offset >= self.overflow_len || self.overflow_slots.is_null() {
            return Err(5);
        }
        // SAFETY: offset < overflow_len and overflow_slots owns an initialized slice.
        Ok(unsafe { *self.overflow_slots.add(offset) })
    }
}
/// A ByRef parameter's storage elsewhere: a slot of an ancestor frame, or (for a
/// root parameter) the host's own cell. At most one of the two is set.
#[derive(Clone, Copy)]
pub(super) struct Alias {
    pub(super) frame: *mut RawActivation,
    pub(super) index: usize,
    pub(super) host: *mut Value,
}
impl Alias {
    const NONE: Self = Self {
        frame: std::ptr::null_mut(),
        index: 0,
        host: std::ptr::null_mut(),
    };
}

enum FrameAliases {
    Inline([Alias; calcvba_host_api::MAX_TYPED_ARGS]),
    Extended(Box<[Alias]>),
}
impl FrameAliases {
    fn new(count: usize) -> Self {
        if count <= calcvba_host_api::MAX_TYPED_ARGS {
            Self::Inline([Alias::NONE; calcvba_host_api::MAX_TYPED_ARGS])
        } else {
            Self::Extended(vec![Alias::NONE; count].into_boxed_slice())
        }
    }
}
impl Deref for FrameAliases {
    type Target = [Alias];

    fn deref(&self) -> &[Alias] {
        match self {
            Self::Inline(aliases) => aliases,
            Self::Extended(aliases) => aliases,
        }
    }
}
impl DerefMut for FrameAliases {
    fn deref_mut(&mut self) -> &mut [Alias] {
        match self {
            Self::Inline(aliases) => aliases,
            Self::Extended(aliases) => aliases,
        }
    }
}

/// The carrier bits a host cell holds, borrowed as a frame slot would hold them:
/// primitives by value, a String as its BSTR, a Variant as the address of the cell's
/// Variant, aggregates and objects as their owned pointers.
///
/// # Safety
/// host is a live host cell admitted by Activation::alias_host.
unsafe fn host_bits(host: *const Value) -> Result<ScalarBits, i32> {
    // SAFETY: brief shared read; no reference to the cell survives this call.
    unsafe { &*host }
        .borrow_slot()
        .map(ValueSlot::bits)
        .ok_or(13)
}
pub struct Activation<'a> {
    raw: RawActivation,
    layout: FrameLayout<'a>,
}
enum FrameLayout<'a> {
    Borrowed(&'a ScalarLayout),
    Owned(Rc<ScalarLayout>),
}
impl Deref for FrameLayout<'_> {
    type Target = ScalarLayout;
    fn deref(&self) -> &ScalarLayout {
        match self {
            Self::Borrowed(layout) => layout,
            Self::Owned(layout) => layout,
        }
    }
}
#[derive(Clone, Copy)]
struct Scratch {
    ty: ScalarType,
    bits: ScalarBits,
}
impl Scratch {
    const EMPTY: Self = Self {
        ty: ScalarType::Void,
        bits: ScalarBits::ZERO,
    };
}
impl<'a> Activation<'a> {
    /// # Safety
    /// globals names global_len initialized canonical session cells. The owner
    /// must keep them stable and live until this activation drops; reset and
    /// competing execution must be excluded. No Rust reference spans a callback.
    /// layout must retain the checked admission facts, unmodified, for the
    /// function that will execute this frame (including parameter/slot kinds).
    pub unsafe fn new(
        layout: &ScalarLayout,
        args: &[Slot<'_>],
        globals: *mut Variant,
        global_len: usize,
        entry_pc: u32,
    ) -> Result<Self, i32> {
        // SAFETY: forwards the complete retained-storage contract.
        unsafe {
            Self::build(
                std::borrow::Cow::Owned(layout.clone()),
                args,
                globals,
                global_len,
                entry_pc,
                true,
            )
        }
    }
    /// # Safety
    /// Same contract as new; layout additionally spans the returned frame.
    pub unsafe fn borrowed(
        layout: &'a ScalarLayout,
        args: &[Slot<'_>],
        globals: *mut Variant,
        global_len: usize,
        entry_pc: u32,
    ) -> Result<Self, i32> {
        // SAFETY: forwards the complete retained-storage contract.
        unsafe {
            Self::build(
                std::borrow::Cow::Borrowed(layout),
                args,
                globals,
                global_len,
                entry_pc,
                true,
            )
        }
    }
    /// # Safety
    /// Same contract as borrowed. This internal exact-carrier adapter permits
    /// nonfinite numeric payloads already present in the universal VBA carrier;
    /// it must not be used to bypass typed host argument preparation.
    pub unsafe fn borrowed_exact(
        layout: &'a ScalarLayout,
        args: &[Slot<'_>],
        entry_pc: u32,
    ) -> Result<Self, i32> {
        // SAFETY: this route admits no global storage and retains any arguments.
        unsafe {
            Self::build(
                std::borrow::Cow::Borrowed(layout),
                args,
                std::ptr::null_mut(),
                0,
                entry_pc,
                false,
            )
        }
    }
    /// # Safety
    /// Same retained canonical-store contract as new, with extended typed values.
    pub unsafe fn new_values(
        layout: &Rc<ScalarLayout>,
        args: &[ValueSlot<'_>],
        globals: *mut Variant,
        global_len: usize,
        entry_pc: u32,
    ) -> Result<Activation<'static>, i32> {
        // SAFETY: forwards the complete owning frame contract.
        unsafe {
            Activation::build_shared(
                FrameLayout::Owned(Rc::clone(layout)),
                args,
                globals,
                global_len,
                entry_pc,
                true,
            )
        }
    }
    unsafe fn build(
        layout: std::borrow::Cow<'a, ScalarLayout>,
        args: &[Slot<'_>],
        globals: *mut Variant,
        global_len: usize,
        entry_pc: u32,
        finite_inputs: bool,
    ) -> Result<Self, i32> {
        if args.len() > calcvba_host_api::MAX_TYPED_ARGS {
            return Err(13);
        }
        let mut values = [ValueSlot::Long(0); calcvba_host_api::MAX_TYPED_ARGS];
        for (i, arg) in args.iter().enumerate() {
            values[i] = (*arg).into();
        }
        // SAFETY: converted slots borrow the same retained caller arguments.
        unsafe {
            Self::build_values(
                layout,
                &values[..args.len()],
                globals,
                global_len,
                entry_pc,
                finite_inputs,
            )
        }
    }
    unsafe fn build_values(
        layout: std::borrow::Cow<'a, ScalarLayout>,
        args: &[ValueSlot<'_>],
        globals: *mut Variant,
        global_len: usize,
        entry_pc: u32,
        finite_inputs: bool,
    ) -> Result<Self, i32> {
        let layout = match layout {
            std::borrow::Cow::Borrowed(layout) => FrameLayout::Borrowed(layout),
            std::borrow::Cow::Owned(layout) => FrameLayout::Owned(Rc::new(layout)),
        };
        // SAFETY: forwards the caller's complete frame contract.
        unsafe { Self::build_shared(layout, args, globals, global_len, entry_pc, finite_inputs) }
    }
    unsafe fn build_shared(
        layout: FrameLayout<'a>,
        args: &[ValueSlot<'_>],
        globals: *mut Variant,
        global_len: usize,
        entry_pc: u32,
        finite_inputs: bool,
    ) -> Result<Self, i32> {
        if args.len() != layout.parameters.len()
            || args
                .iter()
                .zip(&layout.parameters)
                .any(|(a, t)| a.ty() != *t)
        {
            return Err(13);
        }
        for &(index, carrier) in &layout.boxed_event_parameters {
            let ValueSlot::Variant(value) = args[index] else {
                return Err(13);
            };
            if !matches!(
                (carrier, value.vtype()),
                (ScalarType::Integer, calcvba_runtime::VarType::Integer)
                    | (ScalarType::Single, calcvba_runtime::VarType::Single)
            ) {
                return Err(13);
            }
        }
        if finite_inputs && args.iter().any(|a| !a.is_valid()) {
            return Err(6);
        }
        for (arg, iid) in args.iter().zip(&layout.parameter_iids) {
            if let Some(iid) = iid {
                let pointer = arg.bits().as_object();
                // SAFETY: checked object carrier; the input borrow owns a live
                // factory table, or is Nothing. Reject before retaining/entry.
                // SAFETY: input is an exact retained runtime IUnknown carrier.
                let owner = unsafe {
                    calcvba_host_api::value::retain_bits(ScalarType::HostObject, arg.bits())
                }?;
                if !pointer.is_null() && !owner.has_interface(*iid) {
                    return Err(13);
                }
            }
        }
        for (index, arg) in args.iter().enumerate() {
            if let Some(required) = &layout.parameter_classes[index] {
                // SAFETY: checked exact object input, retained through validation.
                let value = unsafe {
                    calcvba_host_api::value::retain_bits(ScalarType::HostObject, arg.bits())
                }?;
                match value {
                    Value::Object(None) => {}
                    Value::RuntimeObject(object) if super::class_matches(&object, required) => {}
                    _ => return Err(13),
                }
            }
            if let ValueSlot::Record(record) = arg
                && layout
                    .record_slots
                    .get(&index)
                    .is_none_or(|expected| expected.as_ref() != record.layout().as_ref())
            {
                return Err(13);
            }
        }
        if layout.slots.len() - layout.global_base > global_len {
            return Err(5);
        }
        let (overflow_slots, overflow_len) = if layout.global_base > INLINE_TYPED_SLOTS {
            let cells =
                vec![ScalarBits::ZERO; layout.global_base - INLINE_TYPED_SLOTS].into_boxed_slice();
            let len = cells.len();
            (Box::into_raw(cells).cast::<ScalarBits>(), len)
        } else {
            (std::ptr::null_mut(), 0)
        };
        let (variants, variant_len) = if layout.local_variant_cells > 0 {
            let cells = (0..layout.local_variant_cells + SCRATCH_CAPACITY)
                .map(|_| Variant::empty())
                .collect::<Vec<_>>()
                .into_boxed_slice();
            let len = cells.len();
            (Box::into_raw(cells).cast::<Variant>(), len)
        } else {
            (std::ptr::null_mut(), 0)
        };
        let layout_pointer: *const ScalarLayout = &*layout;
        let mut frame = Self {
            raw: RawActivation {
                slots: [ScalarBits::ZERO; INLINE_TYPED_SLOTS],
                overflow_slots,
                overflow_len,
                pc: entry_pc,
                global_base: layout.global_base,
                remaining_operations: 0,
                aliases: FrameAliases::new(layout.parameters.len()),
                globals,
                global_len,
                layout: layout_pointer,
                variants,
                variant_len,
                scratch: [Scratch::EMPTY; SCRATCH_CAPACITY],
                scratch_len: 0,
                param_arrays: Default::default(),
                iterators: Default::default(),
            },
            layout,
        };
        let mut variant_index = 0;
        for i in 0..frame.layout.global_base {
            if frame.layout.slots[i] == ScalarType::Variant {
                // SAFETY: the frame owns initialized stable cells for every index.
                unsafe {
                    let ptr = RawActivation::slot_ptr(&mut frame.raw, i)?;
                    *ptr = ScalarBits::object(variants.add(variant_index).cast());
                }
                variant_index += 1;
            }
        }
        let zero = |target| {
            calcvba_eval::arith::coerce_numeric(&Variant::from_i16(0), target).map_err(|e| e.code)
        };
        let result = frame
            .layout
            .boxed_numeric_result
            .map(|target| (frame.layout.return_slot, target));
        for (index, target) in frame.layout.boxed_locals.clone().into_iter().chain(result) {
            // SAFETY: the layout assigns each boxed local an initialized, frame-owned Variant.
            unsafe {
                write_owned(
                    &mut frame.raw,
                    index,
                    ScalarType::Variant,
                    Value::Variant(zero(target)?),
                )?;
            }
        }
        for (i, arg) in args.iter().enumerate() {
            if let Some(&(_, target)) = frame.layout.boxed_parameters.iter().find(|(p, _)| *p == i)
            {
                // A ByVal argument converts to the declared type, as VBA converts it at the
                // call; a ByRef argument is the caller's cell of that type, aliased later.
                let ValueSlot::Variant(value) = arg else {
                    return Err(13);
                };
                let value = calcvba_eval::arith::coerce_numeric(value, target)
                    .map_err(|error| error.code)?;
                // SAFETY: the parameter slot is an initialized, frame-owned Variant.
                unsafe {
                    write_owned(
                        &mut frame.raw,
                        i,
                        ScalarType::Variant,
                        Value::Variant(value),
                    )?;
                }
                continue;
            }
            let bits = arg.bits();
            // SAFETY: args retain all object borrows and this frame owns storage.
            unsafe {
                write_slot(&mut frame.raw, i, arg.ty(), &bits)?;
            }
        }
        for (&index, record_layout) in &frame.layout.record_slots {
            if index < frame.layout.global_base && index >= args.len() {
                let record =
                    calcvba_runtime::vba_record::VbaRecord::new_default(record_layout.clone())
                        .map_err(|_| 7)?;
                // SAFETY: index < global_base.
                unsafe {
                    let ptr = RawActivation::slot_ptr(&mut frame.raw, index)?;
                    *ptr = Value::Record(record).into_owned_bits().map_err(|_| 13)?;
                }
            }
        }
        Ok(frame)
    }
    pub fn layout(&self) -> &ScalarLayout {
        &self.layout
    }
    pub fn raw(&self) -> &RawActivation {
        &self.raw
    }
    pub fn slot_bits(&self, index: usize) -> Result<ScalarBits, i32> {
        // SAFETY: Activation uniquely owns its initialized slot allocation of length slot_len.
        unsafe { self.raw.slot(index) }
    }
    /// # Safety
    /// Preserve slot types and exactly one retained reference per object slot;
    /// globals and scratch must continue to satisfy the activation lease.
    pub unsafe fn raw_mut(&mut self) -> &mut RawActivation {
        &mut self.raw
    }
    pub fn pc(&self) -> u32 {
        self.raw.pc
    }
    pub fn set_pc(&mut self, pc: u32) {
        self.raw.pc = pc;
    }
    pub fn result(&self) -> Value {
        if !self.layout.has_result {
            return Value::Empty;
        }
        // SAFETY: return_slot < global_base == slot_len.
        let bits = unsafe { self.raw.slot(self.layout.return_slot) }.expect("admitted result");
        // SAFETY: this admitted result cell retains the exact carrier.
        unsafe { calcvba_host_api::value::retain_bits(self.layout.result, bits) }
            .expect("admitted result")
    }
    pub fn take_result(&mut self) -> Value {
        if !self.layout.has_result {
            return Value::Empty;
        }
        let index = self.layout.return_slot;
        let ty = self.layout.result;
        if ty == ScalarType::Variant {
            // SAFETY: return_slot < global_base == slot_len.
            let cell = unsafe { self.raw.slot(index) }
                .expect("admitted result")
                .as_object()
                .cast_mut()
                .cast::<Variant>();
            // SAFETY: this exact initialized cell belongs to the returning frame.
            return Value::Variant(unsafe { cell.replace(Variant::empty()) });
        }
        // SAFETY: return_slot < global_base.
        let mut bits = unsafe {
            let ptr = RawActivation::slot_ptr(&mut self.raw, index).expect("admitted result");
            std::ptr::replace(ptr, ScalarBits::ZERO)
        };
        // SAFETY: the result slot transfers its exact owned native carrier.
        unsafe { calcvba_host_api::value::take_result(ty, &mut bits) }.expect("admitted result")
    }
    pub fn read(
        &mut self,
        operand: &calcvba_ir::CalcOperand,
        to: ScalarType,
    ) -> Result<ScalarBits, i32> {
        // SAFETY: this method uniquely owns the admitted frame during the read.
        unsafe { super::value::read_operand(&mut self.raw, &self.layout, operand, to) }
    }
    pub fn write_value(&mut self, dst: calcvba_ir::CalcPlace, value: &Value) -> Result<(), i32> {
        let index = self.layout.slot(dst).map_err(|_| 5)?;
        if self.layout.slots[index] != value.ty() {
            return Err(13);
        }
        let bits = value.borrow_slot().ok_or(13)?.bits();
        // SAFETY: the owned input value retains the exact admitted carrier.
        unsafe { write_slot(&mut self.raw, index, self.layout.slots[index], &bits) }
    }
    pub fn write_owned_value(
        &mut self,
        dst: calcvba_ir::CalcPlace,
        value: Value,
    ) -> Result<(), i32> {
        let index = self.layout.slot(dst).map_err(|_| 5)?;
        // SAFETY: the owned value spans this exact admitted destination transfer.
        unsafe { write_owned(&mut self.raw, index, self.layout.slots[index], value) }
    }
    /// # Safety
    /// value has the admitted destination carrier; object pointers are null or
    /// live factory tables retained through this synchronous assignment.
    pub unsafe fn write(
        &mut self,
        dst: calcvba_ir::CalcPlace,
        value: ScalarBits,
    ) -> Result<(), i32> {
        let index = self.layout.slot(dst).expect("admitted destination");
        let ty = self.layout.slots[index];
        // SAFETY: the checked instruction proves the exact physical carrier.
        unsafe { write_slot(&mut self.raw, index, ty, &value) }
    }
    pub fn clear_scratch(&mut self) {
        // SAFETY: raw owns every retained scratch reference and is not running.
        unsafe {
            clear_scratch(&mut self.raw);
        }
    }
    /// Release this frame's own locals without writing through caller aliases.
    /// The result remains retained while Class_Terminate callbacks run.
    pub fn release_locals_except_result(&mut self) {
        self.clear_scratch();
        self.raw.aliases.fill(Alias::NONE);
        self.raw.param_arrays.clear();
        self.raw.iterators.clear();
        for index in 0..self.layout.global_base {
            if self.layout.has_result && index == self.layout.return_slot {
                continue;
            }
            if self.layout.slots[index] == ScalarType::Record {
                // SAFETY: index < global_base.
                let bits = unsafe {
                    let ptr = RawActivation::slot_ptr(&mut self.raw, index).expect("local slot");
                    std::ptr::replace(ptr, ScalarBits::ZERO)
                };
                // SAFETY: this exact physical record slot transfers its owned box.
                unsafe {
                    calcvba_host_api::value::release_owned_bits(ScalarType::Record, bits);
                }
            } else {
                // SAFETY: aliases are detached; these are only this frame's owned cells.
                unsafe {
                    clear_slot(&mut self.raw, index, self.layout.slots[index])
                        .expect("retained local");
                }
            }
        }
    }
    /// Make ByRef parameter `index` the host's own cell: reads and writes of the
    /// parameter, from this frame and from descendants it passes it to, go to `cell`
    /// as they happen. The private copy made by construction is released first.
    ///
    /// # Safety
    /// cell is a live Value of this parameter's exact carrier that outlives this
    /// activation. While this frame or a descendant runs, nothing else holds a Rust
    /// reference to it or replaces it; brief shared reads between VBA operations are
    /// allowed. Only the frame-owning thread uses it.
    pub unsafe fn alias_host(&mut self, index: usize, cell: *mut Value) -> Result<(), i32> {
        let ty = *self.layout.parameters.get(index).ok_or(13)?;
        if cell.is_null()
            || !self.layout.by_ref_parameters.get(index).copied().unwrap_or(false)
            // SAFETY: the caller supplies a live cell; brief shared read.
            || unsafe { &*cell }.ty() != ty
        {
            return Err(13);
        }
        // SAFETY: exact initialized parameter carrier owned by this frame.
        unsafe { clear_slot(&mut self.raw, index, ty) }?;
        self.raw.aliases[index] = Alias {
            frame: std::ptr::null_mut(),
            index: 0,
            host: cell,
        };
        Ok(())
    }
    pub fn clear_temps(&mut self, from: usize) {
        for i in self.layout.local_count + from..self.layout.global_base {
            // SAFETY: initialized admitted local slots, with no overlapping entry.
            unsafe {
                clear_slot(&mut self.raw, i, self.layout.slots[i]).expect("frame slot");
            }
        }
    }
    /// # Safety
    /// parent has a stable address and outlives this child and all descendants.
    /// The caller keeps the entire stack exclusively running on this thread.
    pub unsafe fn child(
        parent: &mut Activation<'_>,
        layout: &Rc<ScalarLayout>,
        args: &[calcvba_ir::CalcArg],
        entry_pc: u32,
    ) -> Result<Activation<'static>, i32> {
        // SAFETY: share the parent's leased unit store for an internal call.
        unsafe {
            Self::child_with_globals(
                parent,
                layout,
                args,
                entry_pc,
                parent.raw.globals,
                parent.raw.global_len,
            )
        }
    }
    /// # Safety
    /// Parent and canonical target unit store stay leased through all descendants.
    /// The boxed parent remains stable and uniquely runs under the stack guards.
    pub unsafe fn child_with_globals(
        parent: &mut Activation<'_>,
        layout: &Rc<ScalarLayout>,
        args: &[calcvba_ir::CalcArg],
        entry_pc: u32,
        globals: *mut Variant,
        global_len: usize,
    ) -> Result<Activation<'static>, i32> {
        use calcvba_ir::{CalcArg, CalcOperand};
        if args.len() > layout.parameters.len() {
            return Err(13);
        }
        let mut owners = Vec::with_capacity(args.len());
        for (i, ty) in layout.parameters.iter().enumerate() {
            let arg = args.get(i).unwrap_or(&CalcArg::Omitted);
            if matches!(arg, CalcArg::Omitted)
                && layout.optional_parameters[i]
                && *ty == ScalarType::Variant
            {
                owners.push(Value::Variant(Variant::from_error_code(
                    0x8002_0004u32 as i32,
                )));
                continue;
            }
            let operand = match arg {
                CalcArg::ByVal(op) => op.clone(),
                CalcArg::ByRef(p) => CalcOperand::Use(*p),
                _ => return Err(13),
            };
            let source_type = parent.layout.operand_type(&operand).map_err(|_| 13)?;
            let bits = parent.read(&operand, source_type)?;
            // SAFETY: the parent retains every exact source carrier through cloning.
            let value = unsafe { calcvba_host_api::value::retain_bits(source_type, bits) }?;
            let by_value = !matches!(arg, CalcArg::ByRef(_));
            let mut value = if *ty == ScalarType::Variant && source_type != *ty {
                if matches!(arg, CalcArg::ByRef(_)) {
                    return Err(13);
                }
                Value::Variant(super::value::to_variant(value))
            } else {
                value
            };
            if by_value && *ty == ScalarType::HostObject {
                if source_type == ScalarType::Variant {
                    value = super::value::from_variant(*ty, super::value::to_variant(value))?;
                }
                if let Some(iid) = layout.parameter_iids[i] {
                    let host = match &value {
                        Value::Object(Some(host)) => Some(host.clone()),
                        Value::RuntimeObject(reference) => {
                            Some(super::member::host_view(reference).ok_or(13)?)
                        }
                        Value::Object(None) => None,
                        _ => return Err(13),
                    };
                    if let Some(host) = host {
                        value = Value::Object(Some(host.resolve_interface(iid)?));
                    }
                }
            }
            owners.push(value);
        }
        let slots = owners
            .iter()
            .map(|value| value.borrow_slot().ok_or(13))
            .collect::<Result<Vec<_>, _>>()?;
        // SAFETY: the child shares the parent's retained canonical-store lease.
        let mut child =
            unsafe { Activation::new_values(layout, &slots, globals, global_len, entry_pc) }?;
        parent.clear_scratch();
        // Mint one ancestor authority after the last mutable parent method.
        // Multiple aliases must reuse it rather than retagging the ancestor.
        let parent_raw = std::ptr::addr_of_mut!(parent.raw);
        for (i, arg) in args.iter().enumerate() {
            if let CalcArg::ByVal(CalcOperand::Use(place)) = arg {
                let index = parent.layout.slot(*place).map_err(|_| 5)?;
                // SAFETY: all recorded aliases refer to retained ancestors.
                if let Some(aliases) = unsafe { array_aliases(parent_raw, index) } {
                    child.raw.param_arrays.insert(i, aliases);
                }
            }
            if let CalcArg::ByRef(place) = arg {
                if !layout.by_ref_parameters[i] {
                    return Err(13);
                }
                // Release the private copy before replacing it with a nonowning alias.
                // SAFETY: exact initialized parameter carrier.
                unsafe { clear_slot(&mut child.raw, i, layout.parameters[i]) }?;
                let index = parent.layout.slot(*place).map_err(|_| 5)?;
                child.raw.aliases[i] = Alias {
                    frame: parent_raw,
                    index,
                    host: std::ptr::null_mut(),
                };
            }
        }
        Ok(child)
    }
}
impl Drop for Activation<'_> {
    fn drop(&mut self) {
        self.clear_scratch();
        for i in 0..self.layout.global_base {
            // SAFETY: i < global_base.
            let bits = unsafe { self.raw.slot(i) }.expect("local slot");
            match self.layout.slots[i] {
                ScalarType::Record | ScalarType::Array => {
                    // SAFETY: transfer this slot's exact aggregate owner.
                    unsafe {
                        calcvba_host_api::value::release_owned_bits(self.layout.slots[i], bits)
                    };
                }
                ScalarType::HostObject => {
                    // SAFETY: transfer this slot's one retained reference.
                    unsafe {
                        calcvba_host_api::value::release_owned_bits(ScalarType::HostObject, bits);
                    }
                }
                ScalarType::String => {
                    // SAFETY: transfer this slot's one owned raw BSTR.
                    drop(unsafe {
                        calcvba_host_api::BStr::from_raw_bstr(bits.as_object().cast_mut().cast())
                    });
                }
                _ => {}
            }
        }
        if !self.raw.variants.is_null() {
            let slice = std::ptr::slice_from_raw_parts_mut(self.raw.variants, self.raw.variant_len);
            // SAFETY: consume the exact boxed initialized Variant-cell allocation.
            drop(unsafe { Box::from_raw(slice) });
        }
        if !self.raw.overflow_slots.is_null() {
            let slice =
                std::ptr::slice_from_raw_parts_mut(self.raw.overflow_slots, self.raw.overflow_len);
            // SAFETY: consume the exact boxed initialized overflow-slot allocation.
            drop(unsafe { Box::from_raw(slice) });
        }
    }
}
/// # Safety
/// raw is the unique retained frame; value transfers an exact typed carrier.
pub(super) unsafe fn pin_value(raw: *mut RawActivation, value: Value) -> Result<ScalarBits, i32> {
    let ty = value.ty();
    let bits = match value {
        Value::Long(v) => return Ok(ScalarBits::long(v)),
        Value::Double(v) => return Ok(ScalarBits::double(v)),
        Value::Boolean(v) => return Ok(ScalarBits::long(if v { -1 } else { 0 })),
        Value::Empty => return Ok(ScalarBits::ZERO),
        value => {
            // SAFETY: short field access; no borrow spans a host callback.
            let index = unsafe { (*raw).scratch_len };
            if index >= SCRATCH_CAPACITY {
                return Err(5);
            }
            match value {
                value @ (Value::Record(_) | Value::Array(_) | Value::RuntimeObject(_)) => {
                    value.into_owned_bits().map_err(|_| 13)?
                }
                Value::Object(value) => {
                    ScalarBits::object(value.map_or(std::ptr::null(), HostObject::into_header))
                }
                Value::String(value) => ScalarBits::object(value.into_raw_bstr().cast()),
                Value::Variant(value) => {
                    // Literal Empty/Null arguments can require Variant scratch
                    // even when the caller declares no Variant physical slots.
                    // Allocate only when such a value actually needs pinning;
                    // existing physical Variant cells are never moved.
                    // SAFETY: this uniquely executing frame owns these fields.
                    let mut cells = unsafe { (*raw).variants };
                    if cells.is_null() {
                        let storage = (0..SCRATCH_CAPACITY)
                            .map(|_| Variant::empty())
                            .collect::<Vec<_>>()
                            .into_boxed_slice();
                        cells = Box::into_raw(storage).cast::<Variant>();
                        // SAFETY: publish one initialized allocation to its owner.
                        unsafe {
                            (*raw).variants = cells;
                            (*raw).variant_len = SCRATCH_CAPACITY;
                        }
                    }
                    // SAFETY: fixed scratch index is inside the retained allocation.
                    let cell = unsafe { cells.add((*raw).variant_len - SCRATCH_CAPACITY + index) };
                    // SAFETY: install before dropping the previous owner.
                    drop(unsafe { cell.replace(value) });
                    ScalarBits::object(cell.cast())
                }
                _ => unreachable!(),
            }
        }
    };
    // SAFETY: unique frame and checked initialized scratch extent.
    unsafe {
        (*raw).scratch[(*raw).scratch_len] = Scratch { ty, bits };
        (*raw).scratch_len += 1;
    }
    Ok(bits)
}
/// # Safety
/// raw follows Activation::new's lease and exclusive running contract.
pub unsafe fn clear_scratch(raw: *mut RawActivation) {
    loop {
        // SAFETY: brief access ends before releasing any removed owner.
        let entry = unsafe {
            if (*raw).scratch_len == 0 {
                break;
            }
            (*raw).scratch_len -= 1;
            std::ptr::replace(
                std::ptr::addr_of_mut!((*raw).scratch[(*raw).scratch_len]),
                Scratch::EMPTY,
            )
        };
        match entry.ty {
            ScalarType::Record | ScalarType::Array => {
                // SAFETY: transfer one removed exact aggregate scratch owner.
                unsafe { calcvba_host_api::value::release_owned_bits(entry.ty, entry.bits) };
            }
            ScalarType::HostObject => {
                // SAFETY: transfer one removed scratch reference.
                unsafe {
                    calcvba_host_api::value::release_owned_bits(ScalarType::HostObject, entry.bits);
                }
            }
            ScalarType::String => {
                // SAFETY: transfer one removed scratch BSTR.
                drop(unsafe {
                    calcvba_host_api::BStr::from_raw_bstr(entry.bits.as_object().cast_mut().cast())
                });
            }
            ScalarType::Variant => {
                let cell = entry.bits.as_object().cast_mut().cast::<Variant>();
                // SAFETY: clear the initialized owned inline scratch cell.
                drop(unsafe { cell.replace(Variant::empty()) });
            }
            _ => {}
        }
    }
}
/// # Safety
/// raw follows Activation::new; ty is the declared type at global index.
pub unsafe fn read_global(
    raw: *mut RawActivation,
    index: usize,
    ty: ScalarType,
) -> Result<ScalarBits, i32> {
    // SAFETY: read-only pointers under the retained canonical-store lease.
    let (globals, len) = unsafe { ((*raw).globals, (*raw).global_len) };
    if index >= len || globals.is_null() {
        return Err(5);
    }
    let value = {
        // SAFETY: no reference into canonical storage survives this scope.
        let value = unsafe { &*globals.add(index) };
        match ty {
            ScalarType::Long => return value.as_i32().map(ScalarBits::long).ok_or(13),
            ScalarType::Double => return value.as_f64().map(ScalarBits::double).ok_or(13),
            ScalarType::Boolean => {
                return value
                    .as_bool()
                    .map(|v| ScalarBits::long(if v { -1 } else { 0 }))
                    .ok_or(13);
            }
            ScalarType::String => Value::String(value.as_bstr().ok_or(13)?),
            ScalarType::Variant => Value::Variant(value.clone()),
            ScalarType::Record => Value::Record(value.as_vba_record().ok_or(13)?),
            ScalarType::Array => {
                if value.vtype() != calcvba_runtime::VarType::ArrayVariant {
                    return Err(13);
                }
                Value::Array(value.as_safearray())
            }
            ScalarType::HostObject => {
                let object = value.as_object_ref();
                if object.is_none() && value.vtype() != calcvba_runtime::VarType::Object {
                    return Err(13);
                }
                super::value::from_variant(ScalarType::HostObject, value.clone())?
            }
            _ => return Err(13),
        }
    };
    // SAFETY: move the snapshot into stable frame scratch before any callback.
    unsafe { pin_value(raw, value) }
}
/// # Safety
/// raw follows the retained activation lease; index is an admitted slot. The
/// returned address is an identity only and grants no dereference authority.
pub(super) unsafe fn slot_identity(raw: *mut RawActivation, index: usize) -> Result<usize, i32> {
    // SAFETY: brief read of the admitted frame; aliases retain live ancestors.
    let frame = unsafe { &*raw };
    if let Some(alias) = frame.aliases.get(index) {
        if !alias.frame.is_null() {
            // SAFETY: boxed ancestor activations outlive descendants.
            return unsafe { slot_identity(alias.frame, alias.index) };
        }
        if !alias.host.is_null() {
            return Ok(alias.host.addr());
        }
    }
    if index >= frame.global_base {
        let index = index - frame.global_base;
        if index >= frame.global_len || frame.globals.is_null() {
            return Err(5);
        }
        // SAFETY: in-bounds canonical storage, used only for identity comparison.
        return Ok(unsafe { frame.globals.add(index) }.addr());
    }
    // SAFETY: checked slot address, used only for identity comparison.
    Ok(unsafe { RawActivation::slot_ptr(raw, index)? }.addr())
}

/// Stores a value in the leased canonical project cell for `index`.
unsafe fn store_global(raw: *mut RawActivation, index: usize, value: Variant) -> Result<(), i32> {
    // SAFETY: short frame reads under the retained canonical-store lease.
    let (base, globals, len, layout) = unsafe {
        (
            (*raw).global_base,
            (*raw).globals,
            (*raw).global_len,
            (*raw).layout,
        )
    };
    let offset = index.checked_sub(base).ok_or(5)?;
    if offset >= len || globals.is_null() {
        return Err(5);
    }
    // A ByRef Variant assignment still writes the numeric global's declared type.
    // SAFETY: admission metadata remains live for the frame's lifetime.
    let target = unsafe { &*layout }
        .boxed_global_numbers
        .get(&index)
        .copied();
    let value = match target {
        Some(target) => calcvba_eval::arith::coerce_numeric(&value, target).map_err(|e| e.code)?,
        None => value,
    };
    // SAFETY: the initialized canonical cell is live and in bounds.
    drop(unsafe { globals.add(offset).replace(value) });
    Ok(())
}

/// # Safety
/// raw follows Activation::new; index/ty are checked physical layout facts;
/// bits contains that carrier, with any object borrowed through the operation.
pub unsafe fn write_slot(
    raw: *mut RawActivation,
    index: usize,
    ty: ScalarType,
    bits: *const ScalarBits,
) -> Result<(), i32> {
    // SAFETY: aliases point only to live, stable ancestor frames and carry the
    // same admitted type. No Rust reference into an ancestor spans recursion.
    let alias = unsafe { (&*raw).aliases.get(index).copied() }.unwrap_or(Alias::NONE);
    if !alias.frame.is_null() {
        // SAFETY: the stack owner retains the ancestor until this frame drops.
        return unsafe { write_slot(alias.frame, alias.index, ty, bits) };
    }
    // SAFETY: caller provides one initialized readable physical carrier.
    let bits = unsafe { *bits };
    if !alias.host.is_null() {
        // Retain the borrowed input (it may be the cell's own value) before the store.
        // SAFETY: the input owner spans this retaining copy.
        let value = unsafe { calcvba_host_api::value::retain_bits(ty, bits) }?;
        // SAFETY: write_owned validates against this frame's layout and installs
        // into the host cell before releasing the old value.
        return unsafe { write_owned(raw, index, ty, value) };
    }
    if matches!(ty, ScalarType::HostObject | ScalarType::Array)
        || (ty == ScalarType::Record && !bits.as_object().is_null())
    {
        // SAFETY: retain the exact borrowed aggregate before validation/store.
        let value = unsafe { calcvba_host_api::value::retain_bits(ty, bits) }?;
        // SAFETY: write_owned validates the target source layout before mutation.
        return unsafe { write_owned(raw, index, ty, value) };
    }
    // SAFETY: the leased frame retains its checked global base.
    if index >= unsafe { (*raw).global_base } {
        let value = match ty {
            ScalarType::Long => Variant::from_i32(bits.as_long()),
            ScalarType::Double => Variant::from_f64(bits.as_double()),
            ScalarType::Boolean => Variant::from_bool(bits.as_long() != 0),
            ScalarType::String | ScalarType::Variant | ScalarType::Record => {
                // SAFETY: the input owner spans this retaining store.
                super::value::to_variant(unsafe { calcvba_host_api::value::retain_bits(ty, bits) }?)
            }
            _ => return Err(13),
        };
        // SAFETY: the global slot is leased by this frame.
        unsafe { store_global(raw, index, value) }?;
    } else {
        // SAFETY: checked initialized frame slot pointer; borrow ends before any release.
        let slot_ptr = unsafe { RawActivation::slot_ptr(raw, index)? };
        if ty == ScalarType::Variant {
            // SAFETY: every Variant physical slot points into initialized owned storage.
            let cell = unsafe { *slot_ptr }
                .as_object()
                .cast_mut()
                .cast::<Variant>();
            if cell.is_null() {
                return Err(5);
            }
            // SAFETY: clone before replacing, including self-assignment.
            let Value::Variant(value) = unsafe { calcvba_host_api::value::retain_bits(ty, bits) }?
            else {
                return Err(13);
            };
            // SAFETY: cell belongs to this frame and retains its initialized extent.
            drop(unsafe { cell.replace(value) });
            return Ok(());
        }
        let next = if matches!(ty, ScalarType::Record | ScalarType::Array)
            && !bits.as_object().is_null()
        {
            // SAFETY: clone the exact aggregate before releasing the old slot.
            unsafe { calcvba_host_api::value::retain_bits(ty, bits) }?
                .into_owned_bits()
                .map_err(|_| 13)?
        } else if ty == ScalarType::String {
            // SAFETY: clone the exact borrowed BSTR before releasing the old cell.
            let clone = unsafe {
                calcvba_host_api::BStr::clone_from_raw_bstr(bits.as_object().cast_mut().cast())
            }
            .map_err(|_| 7)?;
            ScalarBits::object(clone.into_raw_bstr().cast())
        } else if ty == ScalarType::HostObject && !bits.as_object().is_null() {
            // SAFETY: retain before releasing the destination, including self-assignment.
            unsafe { calcvba_host_api::value::retain_bits(ScalarType::HostObject, bits) }?
                .into_owned_bits()
                .map_err(|_| 13)?
        } else {
            bits
        };
        // SAFETY: checked initialized frame cell; install before release.
        let old = unsafe { std::ptr::replace(slot_ptr, next) };
        if ty == ScalarType::String {
            // SAFETY: the previous String cell transfers its raw BSTR allocation.
            drop(unsafe {
                calcvba_host_api::BStr::from_raw_bstr(old.as_object().cast_mut().cast())
            });
        }
        if ty == ScalarType::HostObject {
            // SAFETY: the previous cell transfers its one retained reference.
            unsafe {
                calcvba_host_api::value::release_owned_bits(ScalarType::HostObject, old);
            }
        }
        if matches!(ty, ScalarType::Record | ScalarType::Array) {
            // SAFETY: old transfers this slot's previous exact aggregate owner.
            unsafe { calcvba_host_api::value::release_owned_bits(ty, old) };
        }
    }
    Ok(())
}

/// # Safety
/// Same canonical-store/stable-alias contract as write_slot. value transfers its
/// exact carrier; install occurs before releasing the destination's old owner.
pub unsafe fn write_owned(
    raw: *mut RawActivation,
    index: usize,
    ty: ScalarType,
    value: Value,
) -> Result<(), i32> {
    if value.ty() != ty {
        return Err(13);
    }
    // SAFETY: aliases name retained stable ancestors with the same checked type.
    let alias = unsafe { (&*raw).aliases.get(index).copied() }.unwrap_or(Alias::NONE);
    if !alias.frame.is_null() {
        // SAFETY: the complete ancestor chain is retained.
        return unsafe { write_owned(alias.frame, alias.index, ty, value) };
    }
    // Validate aggregates against retained source metadata before touching the
    // canonical destination, including internal calls and host ByRef copies.
    // SAFETY: immutable admission facts are leased by this activation.
    let layout = unsafe { &*(*raw).layout };
    let value = if let Some(&iid) = layout.slot_iids.get(&index) {
        match value {
            Value::Object(Some(object)) => Value::Object(Some(object.resolve_interface(iid)?)),
            // A document module is its host object's own coclass: `Set ws = Sheet1`.
            Value::RuntimeObject(reference) => Value::Object(Some(
                super::member::host_view(&reference)
                    .ok_or(13)?
                    .resolve_interface(iid)?,
            )),
            Value::Object(None) => Value::Object(None),
            _ => return Err(13),
        }
    } else {
        value
    };
    match &value {
        Value::Record(record)
            if layout
                .record_slots
                .get(&index)
                .is_none_or(|expected| expected.as_ref() != record.layout().as_ref()) =>
        {
            return Err(13);
        }
        Value::Array(Some(array))
            if layout.array_slots.get(&index) != Some(&array.element_vartype()) =>
        {
            return Err(13);
        }
        _ => {}
    }
    if !alias.host.is_null() {
        let host = alias.host;
        if let Value::Variant(value) = value {
            // SAFETY: alias_host admitted a Variant cell; its type never changes while
            // lent. The mutable borrow ends before the old value is released.
            let cell = match unsafe { &mut *host } {
                Value::Variant(cell) => std::ptr::from_mut(cell),
                _ => return Err(13),
            };
            // SAFETY: the cell's Variant stays at this address; install, then release.
            drop(unsafe { cell.replace(value) });
        } else {
            // SAFETY: same carrier (checked above); install, then release the old owner.
            drop(unsafe { host.replace(value) });
        }
        return Ok(());
    }
    // SAFETY: the leased frame retains its checked global base.
    if index >= unsafe { (*raw).global_base } {
        let value = if matches!(value, Value::Array(None)) {
            Variant::unallocated_array(*layout.array_slots.get(&index).ok_or(5)?)
        } else {
            super::value::to_variant(value)
        };
        // SAFETY: the global slot is leased by this frame.
        return unsafe { store_global(raw, index, value) };
    }
    // SAFETY: checked initialized frame slot pointer.
    let slot_ptr = unsafe { RawActivation::slot_ptr(raw, index)? };
    if let Value::Variant(value) = value {
        // SAFETY: each Variant slot points into initialized frame-owned storage.
        let cell = unsafe { *slot_ptr }
            .as_object()
            .cast_mut()
            .cast::<Variant>();
        if cell.is_null() {
            return Err(5);
        }
        // SAFETY: cell is the checked, initialized destination owned by this frame.
        drop(unsafe { cell.replace(value) });
        return Ok(());
    }
    let bits = value.into_owned_bits().map_err(|_| 13)?;
    // SAFETY: exact initialized physical slot; retain moved owner before release.
    let old = unsafe { std::ptr::replace(slot_ptr, bits) };
    match ty {
        ScalarType::Record | ScalarType::Array => {
            // SAFETY: transfer one replaced exact aggregate owner.
            unsafe { calcvba_host_api::value::release_owned_bits(ty, old) };
        }
        ScalarType::HostObject => {
            // SAFETY: transfer one replaced factory owner.
            unsafe {
                calcvba_host_api::value::release_owned_bits(ScalarType::HostObject, old);
            }
        }
        ScalarType::String => {
            // SAFETY: transfer one replaced raw BSTR owner.
            drop(unsafe {
                calcvba_host_api::BStr::from_raw_bstr(old.as_object().cast_mut().cast())
            });
        }
        _ => {}
    }
    Ok(())
}

/// # Safety
/// Same stable stack/slot contract as write_slot. Aliases refer to ancestors only.
pub unsafe fn read_slot(
    raw: *mut RawActivation,
    index: usize,
    ty: ScalarType,
) -> Result<ScalarBits, i32> {
    let mut target = raw;
    let mut index = index;
    loop {
        // SAFETY: each alias moves strictly toward a retained stable ancestor.
        let (base, alias) = unsafe {
            (
                (*target).global_base,
                (&*target)
                    .aliases
                    .get(index)
                    .copied()
                    .unwrap_or(Alias::NONE),
            )
        };
        if !alias.frame.is_null() {
            target = alias.frame;
            index = alias.index;
            continue;
        }
        if !alias.host.is_null() {
            // SAFETY: an admitted live host cell, read in place.
            return unsafe { host_bits(alias.host) };
        }
        return if index >= base {
            // The alias may cross source units. Read the target unit's store,
            // retaining scratch on the requesting frame rather than its parked
            // ancestor. No reference into either store spans the snapshot.
            // SAFETY: alias resolution retains the target canonical store.
            let value = unsafe {
                let offset = index - base;
                if offset >= (*target).global_len || (*target).globals.is_null() {
                    return Err(5);
                }
                (*(*target).globals.add(offset)).clone()
            };
            let value = super::value::from_variant(ty, value)?;
            // SAFETY: snapshot transfers into this executing frame's scratch.
            unsafe { pin_value(raw, value) }
        } else {
            // SAFETY: initialized ancestor slot with its admitted carrier.
            unsafe { (*target).slot(index) }
        };
    }
}

// SAFETY CONTRACT: aliases name this stack's boxed, leased ancestor frames.
pub(super) unsafe fn resolve_alias(
    mut raw: *mut RawActivation,
    mut index: usize,
) -> (*mut RawActivation, usize) {
    loop {
        // SAFETY: each step follows an admitted retained ancestor authority.
        let alias = unsafe { (&*raw).aliases.get(index).copied() }.unwrap_or(Alias::NONE);
        if alias.frame.is_null() {
            return (raw, index);
        }
        raw = alias.frame;
        index = alias.index;
    }
}
pub(super) unsafe fn array_aliases(
    raw: *mut RawActivation,
    index: usize,
) -> Option<Vec<Option<Alias>>> {
    // SAFETY: forwarded stable ancestor contract; clone only inert authorities.
    let (raw, index) = unsafe { resolve_alias(raw, index) };
    // SAFETY: brief metadata borrow, ending before any carrier operation.
    unsafe { (&*raw).param_arrays.get(&index).cloned() }
}
pub(super) unsafe fn alias_value(alias: Alias) -> Result<Variant, i32> {
    // SAFETY: inherited ancestor lease; no borrowed storage leaves this helper.
    unsafe {
        let (raw, index) = resolve_alias(alias.frame, alias.index);
        let layout = &*(*raw).layout;
        let ty = *layout.slots.get(index).ok_or(5)?;
        if index >= (*raw).global_base {
            let offset = index - (*raw).global_base;
            if offset >= (*raw).global_len || (*raw).globals.is_null() {
                return Err(5);
            }
            Ok((*(*raw).globals.add(offset)).clone())
        } else {
            let host = (&*raw)
                .aliases
                .get(index)
                .map_or(std::ptr::null_mut(), |a| a.host);
            let bits = if host.is_null() {
                (*raw).slot(index)?
            } else {
                host_bits(host)?
            };
            if ty == ScalarType::Array && bits.as_object().is_null() {
                return Ok(Variant::unallocated_array(
                    *layout.array_slots.get(&index).ok_or(5)?,
                ));
            }
            Ok(super::value::to_variant(
                calcvba_host_api::value::retain_bits(ty, bits)?,
            ))
        }
    }
}
pub(super) unsafe fn write_alias(alias: Alias, value: Variant) -> Result<(), i32> {
    // SAFETY: short metadata reads and an exact owned write through this stack's
    // retained ancestor authority; no frame/global borrow spans a release.
    unsafe {
        let (raw, index) = resolve_alias(alias.frame, alias.index);
        let ty = *(&*(*raw).layout).slots.get(index).ok_or(5)?;
        write_owned(raw, index, ty, super::value::from_variant(ty, value)?)
    }
}

/// # Safety
/// Generated caller supplies a leased stable frame and exact slot kind/output.
pub unsafe extern "C" fn slot_read(
    raw: *mut RawActivation,
    index: usize,
    kind: u32,
    out: *mut ScalarBits,
) -> i32 {
    crate::with_status(|| {
        let Some(ty) = decode_kind(kind) else {
            return 5;
        };
        // SAFETY: inherited checked native-entry contract.
        match unsafe { read_slot(raw, index, ty) } {
            Ok(bits) => {
                // SAFETY: caller supplies one aligned writable output cell.
                unsafe {
                    out.write(bits);
                }
                0
            }
            Err(error) => error,
        }
    })
}

/// # Safety
/// Same lease/slot/output contracts as read_global. This is a native typed helper.
pub unsafe extern "C" fn global_read(
    raw: *mut RawActivation,
    index: usize,
    kind: u32,
    out: *mut ScalarBits,
) -> i32 {
    crate::with_status(|| {
        let Some(ty) = decode_kind(kind) else {
            return 5;
        };
        // SAFETY: inherited generated entry contract.
        match unsafe { read_global(raw, index, ty) } {
            Ok(bits) => {
                // SAFETY: generated entry supplies one aligned writable output cell.
                unsafe {
                    out.write(bits);
                }
                0
            }
            Err(error) => error,
        }
    })
}
/// # Safety
/// Same lease/slot/input contracts as write_slot. No panic may cross this entry.
pub unsafe extern "C" fn slot_write(
    raw: *mut RawActivation,
    index: usize,
    kind: u32,
    value: *const ScalarBits,
) -> i32 {
    crate::with_status(|| {
        let Some(ty) = decode_kind(kind) else {
            return 5;
        };
        // SAFETY: inherited generated entry contract.
        unsafe { write_slot(raw, index, ty, value) }.map_or_else(|e| e, |()| 0)
    })
}
/// # Safety
/// raw is a live unique activation outside an instruction's callback.
pub unsafe extern "C" fn scratch_clear(raw: *mut RawActivation) {
    // SAFETY: inherited generated entry contract.
    unsafe {
        clear_scratch(raw);
    }
}
/// # Safety
/// raw/index name a live initialized slot of this exact physical carrier.
unsafe fn clear_slot(raw: *mut RawActivation, index: usize, ty: ScalarType) -> Result<(), i32> {
    // SAFETY: remove only this frame's retained iterator, after detaching its owner.
    drop(unsafe { (*raw).iterators.remove(&index) });
    if ty == ScalarType::Variant {
        // SAFETY: retain the actual cell's pointer while replacing its owned value.
        unsafe { write_owned(raw, index, ty, Value::Variant(Variant::empty())) }
    } else {
        // SAFETY: zero is the empty/null primitive, BSTR or object carrier.
        unsafe { write_slot(raw, index, ty, &ScalarBits::ZERO) }
    }
}
/// # Safety
/// raw/index name a retained initialized actual Variant slot; no entry overlaps.
pub unsafe extern "C" fn clear_variant(raw: *mut RawActivation, index: usize) -> i32 {
    crate::with_status(|| {
        // SAFETY: generated caller supplies the checked slot's exact carrier.
        unsafe { clear_slot(raw, index, ScalarType::Variant) }.map_or_else(|e| e, |()| 0)
    })
}
pub fn kind(ty: ScalarType) -> u32 {
    match ty {
        ScalarType::Long => 1,
        ScalarType::Double => 2,
        ScalarType::HostObject => 3,
        ScalarType::Boolean => 4,
        ScalarType::String => 5,
        ScalarType::Variant => 6,
        ScalarType::Void => 7,
        ScalarType::Interface(_) => 3,
        ScalarType::Record => 8,
        ScalarType::Array => 9,
        // Native numeric entries use their direct cells. They are deliberately
        // not admitted to the retained activation ABI yet (zero is invalid).
        ScalarType::Byte
        | ScalarType::Integer
        | ScalarType::LongLong
        | ScalarType::Single
        | ScalarType::Currency
        | ScalarType::Date => 0,
    }
}
fn decode_kind(kind: u32) -> Option<ScalarType> {
    match kind {
        1 => Some(ScalarType::Long),
        2 => Some(ScalarType::Double),
        3 => Some(ScalarType::HostObject),
        4 => Some(ScalarType::Boolean),
        5 => Some(ScalarType::String),
        6 => Some(ScalarType::Variant),
        7 => Some(ScalarType::Void),
        8 => Some(ScalarType::Record),
        9 => Some(ScalarType::Array),
        _ => None,
    }
}

/// # Safety
/// Generated caller transfers a successful typed native result at output. Its
/// exact extent is determined by kind; raw/index are an admitted destination.
pub unsafe extern "C" fn result_write(
    raw: *mut RawActivation,
    index: usize,
    kind: u32,
    output: *mut ScalarBits,
) -> i32 {
    crate::with_status(|| {
        let Some(ty) = decode_kind(kind) else {
            return 5;
        };
        // SAFETY: success initialized the advertised native output carrier.
        let value = match unsafe { calcvba_host_api::value::take_result(ty, output) } {
            Ok(value) => value,
            Err(e) => return e,
        };
        if ty == ScalarType::Void {
            return 0;
        }
        // SAFETY: the successful exact result transfers into this admitted slot.
        unsafe { write_owned(raw, index, ty, value) }.map_or_else(|e| e, |()| 0)
    })
}
/// # Safety
/// Same result-transfer contract as result_write; the IID words are a checked
/// nominal return constraint (all zero means no constraint). Failure still
/// consumes and releases the successful native result exactly once.
pub unsafe extern "C" fn result_write_checked(
    raw: *mut RawActivation,
    index: usize,
    kind: u32,
    output: *mut ScalarBits,
    iid_low: u64,
    iid_high: u64,
) -> i32 {
    crate::with_status(|| {
        let Some(ty) = decode_kind(kind) else {
            return 5;
        };
        // SAFETY: generated success initialized this exact output carrier.
        let value = match unsafe { calcvba_host_api::value::take_result(ty, output) } {
            Ok(value) => value,
            Err(e) => return e,
        };
        if iid_low != 0 || iid_high != 0 {
            let mut iid = [0u8; 16];
            iid[..8].copy_from_slice(&iid_low.to_le_bytes());
            iid[8..].copy_from_slice(&iid_high.to_le_bytes());
            if !value.has_interface(iid) {
                return 13;
            }
        }
        if ty == ScalarType::Void {
            return 0;
        }
        // SAFETY: this exact checked result transfers into the admitted destination.
        unsafe { write_owned(raw, index, ty, value) }.map_or_else(|e| e, |()| 0)
    })
}

/// Release an owned native slot result when VBA ignores a Function's value.
/// # Safety
/// output transfers one initialized owner of the exact successful result kind.
pub unsafe extern "C" fn result_drop(kind: u32, output: *mut ScalarBits) -> i32 {
    crate::with_status(|| {
        let Some(ty) = decode_kind(kind) else {
            return 5;
        };
        // SAFETY: the generated caller transfers the successful slot result once.
        match unsafe { calcvba_host_api::value::take_result(ty, output) } {
            Ok(value) => {
                drop(value);
                0
            }
            Err(error) => error,
        }
    })
}

/// # Safety
/// raw is a retained unique frame; bytes is a live UTF-8 literal and output is
/// one aligned writable carrier. The original OxFunc retains the literal.
pub unsafe extern "C" fn literal_string(
    raw: *mut RawActivation,
    bytes: *const u8,
    length: usize,
    output: *mut ScalarBits,
) -> i32 {
    crate::with_status(|| {
        // SAFETY: generated caller retains the complete original literal allocation.
        let text = match std::str::from_utf8(unsafe { std::slice::from_raw_parts(bytes, length) }) {
            Ok(text) => text,
            Err(_) => return 5,
        };
        // SAFETY: frame owns the new BSTR until the instruction completes.
        match unsafe { pin_value(raw, Value::String(text.into())) } {
            Ok(bits) => {
                // SAFETY: checked output extent.
                unsafe {
                    output.write(bits);
                }
                0
            }
            Err(e) => e,
        }
    })
}
/// # Safety
/// raw retains Variant scratch storage; output is one aligned writable carrier.
pub unsafe extern "C" fn constant_variant(
    raw: *mut RawActivation,
    null: u32,
    output: *mut ScalarBits,
) -> i32 {
    crate::with_status(|| {
        // 0 Empty, 1 Null, 2 Missing (DISP_E_PARAMNOTFOUND).
        let value = match null {
            0 => Variant::empty(),
            2 => crate::ox_const_variant(&calcvba_ir::CalcConst::Missing),
            _ => Variant::null(),
        };
        // SAFETY: frame owns the actual inline Variant until instruction completion.
        match unsafe { pin_value(raw, Value::Variant(value)) } {
            Ok(bits) => {
                // SAFETY: checked output extent.
                unsafe {
                    output.write(bits);
                }
                0
            }
            Err(e) => e,
        }
    })
}

/// # Safety
/// pointer is null or a retained canonical object carrier on its owning thread.
/// IID halves contain the exact little-endian descriptor identity.
pub unsafe extern "C" fn check_object_interface(
    pointer: *const calcvba_host_api::object::ObjectHeader,
    low: u64,
    high: u64,
) -> i32 {
    crate::with_status(|| {
        let mut iid = [0; 16];
        iid[..8].copy_from_slice(&low.to_le_bytes());
        iid[8..].copy_from_slice(&high.to_le_bytes());
        // SAFETY: inherited canonical IUnknown carrier contract; header inspection
        // happens only after the factory vtable proof in retain_bits.
        match unsafe {
            calcvba_host_api::value::retain_bits(
                ScalarType::HostObject,
                ScalarBits::object(pointer),
            )
        } {
            Ok(value) if value.has_interface(iid) => 0,
            _ => 13,
        }
    })
}
