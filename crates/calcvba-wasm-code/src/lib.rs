//! WebAssembly from Cranelift's IR, for a program that is WebAssembly itself.
//!
//! [`WasmModule`] stands in for `cranelift_jit::JITModule`: functions are defined, finalized and
//! then have an address. Here [`WasmModule::finalize_definitions`] writes one WebAssembly module
//! of the functions defined since the last time, and the page or worker that runs the program
//! ([`Host`]) instantiates it with the program's own memory and function table. A function's
//! address is its place in that table, which is what a function pointer is in WebAssembly, so Rust
//! calls compiled code, and compiled code calls Rust, as they do with machine code.

// `cranelift_module::Module` sets the error type.
#![allow(clippy::result_large_err)]

#[cfg(all(
    feature = "bindgen-host",
    not(feature = "imported-host"),
    target_family = "wasm"
))]
mod bindgen;
mod body;
#[cfg(target_family = "wasm")]
pub mod coroutine;
mod flow;
#[cfg(test)]
mod instructions_test;
mod stack;
mod stored;
pub use stored::{StoredBody, StoredTarget, StoredTypes, patch_address, stack_cell};

pub use body::Body;
pub use stack::bounds as stack_bounds;

use body::{CALL_LENGTH, Patch, Signature, padded};
use cranelift_codegen::ir::{self, LibCall};
use cranelift_codegen::isa::TargetIsa;
use cranelift_codegen::{CodegenError, Context};
use cranelift_module::{
    DataDescription, DataId, FuncId, Linkage, Module, ModuleDeclarations, ModuleError, ModuleReloc,
    ModuleResult,
};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use wasm_encoder::{
    BlockType, BranchHints, CodeSection, ConstExpr, ElementSection, Elements, EntityType,
    FunctionSection, HeapType, ImportSection, MemoryType, RefType, TableType, TypeSection, ValType,
};

/// What only the program around the WebAssembly instance can do.
pub trait Host {
    /// Add places to the program's function table and give the first, or `None`.
    fn grow_table(&self, count: u32) -> Option<u32>;
    /// Compile and instantiate a module at once. It imports the program's memory as `calcvba.memory`
    /// and its function table as `calcvba.table`, and puts its functions into the table itself.
    fn instantiate(&self, module: &[u8]) -> Result<(), String>;
    /// Empty places of the table, whose functions nothing calls any more.
    fn clear_table(&self, first: u32, count: u32);
}

thread_local! {
    static HOST: Cell<Option<&'static dyn Host>> = const { Cell::new(FIRST_HOST) };
    /// Places of the table that are free again, as first place and count.
    static FREE: RefCell<Vec<(u32, u32)>> = const { RefCell::new(Vec::new()) };
}

#[cfg(not(all(
    any(feature = "imported-host", feature = "bindgen-host"),
    target_family = "wasm"
)))]
const FIRST_HOST: Option<&'static dyn Host> = None;
#[cfg(all(
    feature = "bindgen-host",
    not(feature = "imported-host"),
    target_family = "wasm"
))]
const FIRST_HOST: Option<&'static dyn Host> = Some(&bindgen::Bindgen);
#[cfg(all(feature = "imported-host", target_family = "wasm"))]
const FIRST_HOST: Option<&'static dyn Host> = Some(&imported::Imported);

#[cfg(all(feature = "imported-host", target_family = "wasm"))]
mod imported {
    #[link(wasm_import_module = "calcvba_code")]
    unsafe extern "C" {
        /// The first new place, or -1.
        fn grow(count: u32) -> i32;
        /// 0, or the length of the message it wrote.
        fn instantiate(module: *const u8, length: usize, message: *mut u8, room: usize) -> usize;
        fn clear(first: u32, count: u32);
    }

    pub(super) struct Imported;

    impl super::Host for Imported {
        fn grow_table(&self, count: u32) -> Option<u32> {
            // SAFETY: the import takes and returns numbers.
            u32::try_from(unsafe { grow(count) }).ok()
        }

        fn instantiate(&self, module: &[u8]) -> Result<(), String> {
            let mut message = [0u8; 400];
            // SAFETY: the import reads the module and writes at most `message.len()` bytes
            // before it returns.
            let length = unsafe {
                instantiate(
                    module.as_ptr(),
                    module.len(),
                    message.as_mut_ptr(),
                    message.len(),
                )
            };
            match &message[..length.min(message.len())] {
                [] => Ok(()),
                text => Err(String::from_utf8_lossy(text).into_owned()),
            }
        }

        fn clear_table(&self, first: u32, count: u32) {
            // SAFETY: the import takes numbers.
            unsafe { clear(first, count) }
        }
    }
}

/// Say who instantiates modules. Without it no code can be finalized.
pub fn set_host(host: &'static dyn Host) {
    HOST.set(Some(host));
}

/// Whether compiled code can run here.
pub fn has_host() -> bool {
    HOST.get().is_some()
}

fn failed(message: impl Into<String>) -> ModuleError {
    ModuleError::Compilation(CodegenError::Unsupported(message.into()))
}

fn no_host() -> ModuleError {
    failed("nothing here can instantiate WebAssembly")
}

/// The places that the function table grows by, at least.
const GROW: u32 = 256;

/// Take places of the function table.
fn take_places(host: &dyn Host, count: u32) -> Result<u32, ModuleError> {
    let reused = FREE.with_borrow_mut(|free| {
        let at = free.iter().position(|(_, room)| *room >= count)?;
        let (first, room) = &mut free[at];
        let place = *first;
        *first += count;
        *room -= count;
        if *room == 0 {
            free.swap_remove(at);
        }
        Some(place)
    });
    if let Some(place) = reused {
        return Ok(place);
    }
    // Growing takes the engine a while, whatever the number.
    if let Some(first) = (count < GROW).then(|| host.grow_table(GROW)).flatten() {
        give_places(first + count, GROW - count);
        return Ok(first);
    }
    let first = host.grow_table(count);
    first.ok_or_else(|| failed("the function table cannot grow"))
}

/// Give places of the function table back, joined with the free ones next to them.
fn give_places(mut first: u32, mut count: u32) {
    FREE.with_borrow_mut(|free| {
        free.retain(|(other, room)| {
            let next = other + room == first || first + count == *other;
            if next {
                first = first.min(*other);
                count += room;
            }
            !next
        });
        free.push((first, count));
    });
}

/// Collects what a [`WasmModule`] needs, as `cranelift_jit::JITBuilder` does.
pub struct WasmBuilder {
    isa: Arc<dyn TargetIsa>,
    symbols: HashMap<String, u32>,
}

impl WasmBuilder {
    /// `isa` describes a target with 32-bit addresses. No code for it is made, and no library
    /// calls either.
    pub fn with_isa(
        isa: Arc<dyn TargetIsa>,
        _library_calls: Box<dyn Fn(LibCall) -> String + Send + Sync>,
    ) -> Self {
        Self {
            isa,
            symbols: HashMap::new(),
        }
    }

    /// The address of a function that compiled code calls by name.
    pub fn symbol(&mut self, name: impl Into<String>, address: *const u8) -> &mut Self {
        self.symbols.insert(name.into(), address as usize as u32);
        self
    }
}

/// Compiled functions and their places in the program's function table.
pub struct WasmModule {
    isa: Arc<dyn TargetIsa>,
    symbols: HashMap<String, u32>,
    declarations: ModuleDeclarations,
    pending: Vec<(FuncId, Body)>,
    addresses: HashMap<FuncId, u32>,
    /// First place and count of each module's functions.
    places: Vec<(u32, u32)>,
}

/// Translate a function. Cranelift only tidies it: the engine optimizes the WebAssembly itself, and
/// does it better on code that Cranelift has not rearranged.
pub fn compile(isa: &dyn TargetIsa, function: ir::Function) -> Result<Body, CodegenError> {
    compile_with_symbols(isa, function, Some(&[]))
}

/// Resolve function-local symbols (user namespace 2) as compact immediates.
/// With no bindings, retain fixed-width holes for [`Body::relocatable`].
pub fn compile_with_symbols(
    isa: &dyn TargetIsa,
    function: ir::Function,
    bindings: Option<&[usize]>,
) -> Result<Body, CodegenError> {
    let mut context = Context::for_function(function);
    context.verify_if(isa)?;
    context.legalize(isa)?;
    // Flow already visits only reachable blocks and builds its own dominator tree.
    context.func.dfg.resolve_all_aliases();
    body::translate_with_symbols(&context.func, bindings).map_err(CodegenError::Unsupported)
}

impl WasmModule {
    pub fn new(builder: WasmBuilder) -> Self {
        Self {
            isa: builder.isa,
            symbols: builder.symbols,
            declarations: ModuleDeclarations::default(),
            pending: Vec::new(),
            addresses: HashMap::new(),
            places: Vec::new(),
        }
    }

    /// Define a function by what [`compile`] made of it.
    pub fn define_body(&mut self, id: FuncId, body: Body) -> ModuleResult<()> {
        let declared = self.declarations.get_function_decl(id);
        if !declared.linkage.is_definable() {
            let name = declared.linkage_name(id).into_owned();
            return Err(ModuleError::InvalidImportDefinition(name));
        }
        let pending = self.pending.iter().any(|(known, _)| *known == id);
        if pending || self.addresses.contains_key(&id) {
            let name = declared.linkage_name(id).into_owned();
            return Err(ModuleError::DuplicateDefinition(name));
        }
        self.pending.push((id, body));
        Ok(())
    }

    /// Give every function defined since the last call an address.
    pub fn finalize_definitions(&mut self) -> ModuleResult<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let host = HOST.get().ok_or_else(no_host)?;
        let bodies = std::mem::take(&mut self.pending);
        if cfg!(debug_assertions) {
            // The browser would only say that some call has a wrong signature, and only once the
            // call runs.
            let calls: Vec<_> = bodies
                .iter()
                .flat_map(|(_, body)| {
                    let callees = body.constant_callees.iter();
                    callees.map(|(address, kind)| (*address, body.types[*kind].clone()))
                })
                .collect::<HashSet<_>>()
                .into_iter()
                .collect();
            let right = have_signatures(&calls)?;
            if let Some(at) = right.iter().position(|right| !right) {
                return Err(failed(format!(
                    "a call with a wrong signature: {:?}",
                    calls[at]
                )));
            }
        }
        let count = bodies.len() as u32;
        let first = take_places(host, count)?;
        let give_back = |error| {
            give_places(first, count);
            error
        };
        let bytes = self.assemble(&bodies, first).map_err(give_back)?;
        host.instantiate(&bytes)
            .map_err(|why| give_back(failed(why)))?;
        self.places.push((first, count));
        for (index, (id, _)) in bodies.iter().enumerate() {
            self.addresses.insert(*id, first + index as u32);
        }
        Ok(())
    }

    /// The address of a finalized function.
    ///
    /// # Panics
    /// When the function is not finalized.
    pub fn get_finalized_function(&self, id: FuncId) -> *const u8 {
        self.addresses[&id] as usize as *const u8
    }

    /// Give the functions' places back.
    ///
    /// # Safety
    /// No function of the module is running or called afterwards.
    pub unsafe fn free_memory(self) {
        let Some(host) = HOST.get() else {
            return;
        };
        for (first, count) in self.places {
            host.clear_table(first, count);
            give_places(first, count);
        }
    }

    /// The declared imports whose function has another signature than the declaration, which only
    /// a call would show otherwise. For tests.
    pub fn mismatched_imports(&self) -> ModuleResult<Vec<String>> {
        let mut names = Vec::new();
        let mut calls = Vec::new();
        for (id, declared) in self.declarations.get_functions() {
            let name = declared.linkage_name(id).into_owned();
            if let Some(address) = self.symbols.get(&name) {
                calls.push((
                    *address,
                    body::signature(&declared.signature).map_err(failed)?,
                ));
                names.push(name);
            }
        }
        let right = have_signatures(&calls)?;
        let wrong = names.into_iter().zip(right).filter(|(_, right)| !right);
        Ok(wrong.map(|(name, _)| name).collect())
    }

    fn address(&self, id: FuncId) -> ModuleResult<u32> {
        if let Some(address) = self.addresses.get(&id) {
            return Ok(*address);
        }
        let name = self.declarations.get_function_decl(id).linkage_name(id);
        let known = self.symbols.get(&*name).copied();
        known.ok_or_else(|| failed(format!("no address for {name}")))
    }

    /// One module of these functions, which go into the table from `first` on.
    fn assemble(&self, bodies: &[(FuncId, Body)], first: u32) -> ModuleResult<Vec<u8>> {
        let own: HashMap<FuncId, u32> = (0..).zip(bodies).map(|(at, (id, _))| (*id, at)).collect();
        let mut types: Vec<&Signature> = Vec::new();
        let mut numbers: HashMap<&Signature, u32> = HashMap::new();
        let mut functions = FunctionSection::new();
        let mut code = CodeSection::new();
        let mut hints = BranchHints::new();
        for (_, body) in bodies {
            let mut number = |signature| {
                *numbers.entry(signature).or_insert_with(|| {
                    types.push(signature);
                    types.len() as u32 - 1
                })
            };
            functions.function(number(&body.signature));
            let kinds: Vec<u32> = body.types.iter().map(&mut number).collect();
            let mut bytes = body.code.clone();
            for (at, patch) in &body.patches {
                let mut put = |at: usize, part: &[u8]| {
                    bytes[at..at + part.len()].copy_from_slice(part);
                };
                match patch {
                    Patch::Binding(..) | Patch::Stack(_) => {
                        return Err(failed("unresolved symbol in WebAssembly code"));
                    }
                    Patch::Type(kind) => put(*at, &padded(kinds[*kind])),
                    Patch::Address(id) => {
                        let address = match own.get(id) {
                            Some(index) => first + index,
                            None => self.address(*id)?,
                        };
                        put(*at, &padded(address));
                    }
                    Patch::Call(id, kind) => match own.get(id) {
                        Some(index) => {
                            // `call`, then `nop`s.
                            put(*at, &[1; CALL_LENGTH]);
                            put(*at, &[0x10]);
                            put(*at + 1, &padded(*index));
                        }
                        None => {
                            // `i32.const`, then `call_indirect` in table 0.
                            put(*at, &[0x41]);
                            put(*at + 1, &padded(self.address(*id)?));
                            put(*at + 6, &[0x11]);
                            put(*at + 7, &padded(kinds[*kind]));
                            put(*at + 12, &[0]);
                        }
                    },
                }
            }
            let (bytes, branches) = body.encode(bytes);
            if !branches.is_empty() {
                hints.function_hints(code.len(), branches);
            }
            code.raw(&bytes);
        }
        let mut type_section = TypeSection::new();
        for (params, results) in types {
            type_section
                .ty()
                .function(params.iter().copied(), results.iter().copied());
        }
        Ok(module(&type_section, &functions, &hints, &code, first))
    }
}

/// Whether the function at each address has the signature.
fn have_signatures(calls: &[(u32, Signature)]) -> ModuleResult<Vec<bool>> {
    if calls.is_empty() {
        return Ok(Vec::new());
    }
    let mut types = TypeSection::new();
    types.ty().function([ValType::I32], []);
    let mut code = wasm_encoder::Function::new([]);
    for (index, (address, (params, results))) in calls.iter().enumerate() {
        types
            .ty()
            .function(params.iter().copied(), results.iter().copied());
        code.instructions()
            .local_get(0)
            .i32_const(*address as i32)
            .table_size(0)
            .i32_lt_u()
            .if_(BlockType::Result(ValType::I32))
            .i32_const(*address as i32)
            .table_get(0)
            .ref_test_non_null(HeapType::Concrete(index as u32 + 1))
            .else_()
            .i32_const(0)
            .end()
            .i32_store8(body::memory(index as u64));
    }
    code.instructions().end();
    let host = HOST.get().ok_or_else(no_host)?;
    let place = take_places(host, 1)?;
    let mut functions = FunctionSection::new();
    functions.function(0);
    let mut section = CodeSection::new();
    section.function(&code);
    let made = host.instantiate(&module(
        &types,
        &functions,
        &BranchHints::new(),
        &section,
        place,
    ));
    made.map_err(|why| {
        give_places(place, 1);
        failed(why)
    })?;
    let mut right = vec![false; calls.len()];
    // SAFETY: the function was just put there. It writes 0 or 1 for each call.
    unsafe {
        let check: extern "C" fn(*mut bool) = std::mem::transmute(place as usize as *const u8);
        check(right.as_mut_ptr());
    }
    host.clear_table(place, 1);
    give_places(place, 1);
    Ok(right)
}

/// A module of these functions, which puts them into the program's table from `first` on.
fn module(
    types: &impl wasm_encoder::Section,
    functions: &FunctionSection,
    hints: &impl wasm_encoder::Section,
    code: &CodeSection,
    first: u32,
) -> Vec<u8> {
    let mut imports = ImportSection::new();
    let memory = MemoryType {
        minimum: 0,
        maximum: None,
        memory64: false,
        shared: false,
        page_size_log2: None,
    };
    let table = TableType {
        element_type: RefType::FUNCREF,
        table64: false,
        minimum: 0,
        maximum: None,
        shared: false,
    };
    imports.import("calcvba", "memory", EntityType::Memory(memory));
    imports.import("calcvba", "table", EntityType::Table(table));
    let mut elements = ElementSection::new();
    let all: Vec<u32> = (0..functions.len()).collect();
    elements.active(
        None,
        &ConstExpr::i32_const(first as i32),
        Elements::Functions(all.into()),
    );
    let mut module = wasm_encoder::Module::new();
    module
        .section(types)
        .section(&imports)
        .section(functions)
        .section(&elements)
        .section(hints)
        .section(code);
    module.finish()
}

impl Module for WasmModule {
    fn isa(&self) -> &dyn TargetIsa {
        &*self.isa
    }

    fn declarations(&self) -> &ModuleDeclarations {
        &self.declarations
    }

    fn declare_function(
        &mut self,
        name: &str,
        linkage: Linkage,
        signature: &ir::Signature,
    ) -> ModuleResult<FuncId> {
        let declared = self
            .declarations
            .declare_function(name, linkage, signature)?;
        Ok(declared.0)
    }

    fn declare_anonymous_function(&mut self, signature: &ir::Signature) -> ModuleResult<FuncId> {
        self.declarations.declare_anonymous_function(signature)
    }

    fn declare_data(
        &mut self,
        name: &str,
        _linkage: Linkage,
        _writable: bool,
        _tls: bool,
    ) -> ModuleResult<DataId> {
        Err(failed(format!("no data in WebAssembly code: {name}")))
    }

    fn declare_anonymous_data(&mut self, _writable: bool, _tls: bool) -> ModuleResult<DataId> {
        Err(failed("no data in WebAssembly code"))
    }

    fn define_function_with_control_plane(
        &mut self,
        id: FuncId,
        context: &mut Context,
        _control: &mut cranelift_control::ControlPlane,
    ) -> ModuleResult<()> {
        let function = std::mem::replace(&mut context.func, ir::Function::new());
        let body = compile(&*self.isa, function)?;
        self.define_body(id, body)
    }

    fn define_function_bytes(
        &mut self,
        id: FuncId,
        _alignment: u64,
        _bytes: &[u8],
        _relocations: &[ModuleReloc],
    ) -> ModuleResult<()> {
        Err(failed(format!("machine code for function {id}")))
    }

    fn define_data(&mut self, _id: DataId, _data: &DataDescription) -> ModuleResult<()> {
        Err(failed("no data in WebAssembly code"))
    }
}
