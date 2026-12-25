//! Trusted build output. The directory is in program order. Texts, bindings and
//! bodies are length-prefixed records in the shared allocation. Their contents
//! are read only on demand. An ordinary body and its optional frameless body
//! are linked together.
mod names;
use super::*;
use calcvba_ir::packed;
use serde::{Deserialize, Serialize};
use std::hash::BuildHasher;
use std::ops::Range;
use std::sync::Arc;

const MAGIC: &[u8] = b"CalcVBA stored code 1\n";
type Result<T> = std::result::Result<T, JitError>;

fn bad(reason: impl std::fmt::Display) -> JitError {
    JitError::Compile(format!("stored code: {reason}"))
}
fn invalid() -> JitError {
    bad("invalid length, offset or index")
}

fn hash(data: &[u8]) -> u64 {
    foldhash::fast::FixedState::default().hash_one(data)
}

fn layouts() -> u64 {
    use calcvba_automation::{abi, safe_array::layout};
    use calcvba_rt_abi::{EXEC_STEPS_OFFSET, StepBudget};
    use std::mem::{align_of, offset_of, size_of};
    let object = calcvba_runtime::object_ref::project_object_layout();
    // Ordinary and frameless lowering only. Typed entries and AOT use
    // separate frames and are never installed from this file.
    let fields = [
        size_of::<usize>(),
        size_of::<Variant>(),
        align_of::<Variant>(),
        abi::POINTER_SLOT_SIZE,
        abi::PAYLOAD_OFFSET,
        abi::RECINFO_OFFSET,
        VbaRecord::START_OFFSET,
        EXEC_STEPS_OFFSET,
        StepBudget::REMAINING_OFFSET,
        object.class,
        object.program,
        object.cells,
        object.cell_count,
        layout::DIMENSIONS,
        layout::BOUND_SIZE,
        layout::LOWER_BOUND,
        layout::COUNT,
        layout::DATA,
        offset_of!(JitRun, current.locals),
        offset_of!(JitRun, current.temps),
        offset_of!(JitRun, current.globals),
        offset_of!(JitRun, current.pending),
        offset_of!(JitRun, current.native_low),
        offset_of!(JitRun, current.stack_used),
        offset_of!(JitRun, current.gave_up_at),
        offset_of!(JitRun, current.site),
        offset_of!(JitRun, current.answer.status),
        offset_of!(JitRun, current.answer.steps),
        offset_of!(JitRun, current.answer.kept),
        size_of::<JitEnterArg>(),
        offset_of!(JitEnterArg, cell),
        offset_of!(JitEnterArg, param),
        offset_of!(JitEnterArg, area),
        offset_of!(JitEnterArg, index),
        offset_of!(JitEnterArg, how),
        offset_of!(plain::MemberSite, shape),
        size_of::<plain::MemberArg>(),
        offset_of!(plain::MemberArg, cell),
        offset_of!(plain::MemberArg, area),
        offset_of!(plain::MemberArg, index),
        size_of::<plain::MemberEntry>(),
        offset_of!(plain::MemberEntry, entry),
        offset_of!(plain::MemberEntry, proc),
        JIT_CALL_ARG_DESC_SIZE as usize,
        JIT_CALL_ARG_AUX_OFFSET as usize,
        JIT_CALL_ARG_VALUE_OFFSET as usize,
        JIT_CALL_ARG_AREA_OFFSET as usize,
        JIT_CALL_ARG_INDEX_OFFSET as usize,
        JIT_CALL_ARG_NAME_DESC_SIZE as usize,
        JIT_SLOT_ALIAS_DESC_SIZE as usize,
        JIT_SLOT_ALIAS_INDEX_OFFSET as usize,
        JIT_I32_STACK_ELEM_SIZE as usize,
        size_of::<JitCallArgDesc>(),
        size_of::<JitCallArgNameDesc>(),
        size_of::<JitVariantOperandDesc>(),
        size_of::<JitSlotAliasDesc>(),
    ];
    foldhash::fast::FixedState::default().hash_one(fields)
}

fn configuration() -> Result<JitConfiguration> {
    Ok(JitConfiguration {
        isa: make_isa("speed", "backtracking", true)?,
    })
}

fn project(programs: &[&CalcProgram], name: &str) -> Result<usize> {
    let mut found = programs
        .iter()
        .enumerate()
        .filter(|(_, p)| p.unit_name.eq_ignore_ascii_case(name));
    match (found.next(), found.next()) {
        (Some((p, _)), None) => Ok(p),
        (None, _) => Err(bad(format!("missing project {name:?}"))),
        _ => Err(bad(format!("ambiguous project {name:?}"))),
    }
}

fn image_hash(program: &CalcProgram) -> Result<u64> {
    Ok(hash(&packed::to_bytes(program).map_err(bad)?))
}

#[derive(Serialize, Deserialize)]
struct Header {
    target: String,
    revision: String,
    configuration: String,
    layouts: u64,
    // Text indices and hashes. The library is first, followed by the
    // programs whose indices or metadata the emitted code uses.
    projects: Vec<(usize, u64)>,
    texts: usize,
    symbols: usize,
}

#[derive(Serialize, Deserialize)]
struct BodyInfo {
    // Native alignment or WebAssembly signature number.
    kind: u32,
    // Position in code, binding number, byte offset from that binding.
    patches: Vec<(usize, usize, usize)>,
}

fn record(output: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
    output.extend(u32::try_from(bytes.len()).map_err(bad)?.to_le_bytes());
    output.extend(bytes);
    Ok(())
}

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        self.0.split_off(..n).ok_or_else(invalid)
    }
    fn record(&mut self) -> Result<&'a [u8]> {
        let n = u32::from_le_bytes(self.take(4)?.try_into().map_err(bad)?);
        self.take(n as usize)
    }
    fn index(&mut self, length: usize, count: usize) -> Result<Vec<Range<usize>>> {
        if count > self.0.len() / 4 {
            return Err(invalid());
        }
        (0..count)
            .map(|_| {
                let size = self.record()?.len();
                let end = length - self.0.len();
                Ok(end - size..end)
            })
            .collect()
    }
}

pub struct StoredCode {
    bytes: Arc<[u8]>,
    project: String,
    texts: Vec<Range<usize>>,
    symbols: Vec<Range<usize>>,
    #[cfg(target_family = "wasm")]
    types: Range<usize>,
    #[cfg(target_family = "wasm")]
    filtered: bool,
    bodies: Vec<Range<usize>>,
    checksum: u64,
}

impl StoredCode {
    /// Fingerprint one packed CalcProgram from an image.
    pub fn image_hash(bytes: &[u8]) -> u64 {
        hash(bytes)
    }

    pub fn name(&self) -> &str {
        &self.project
    }
    pub fn checksum(&self) -> u64 {
        self.checksum
    }
    pub(crate) fn project(&self, programs: &[&CalcProgram]) -> Result<usize> {
        project(programs, &self.project)
    }
    pub(in crate::code) fn has_frameless(&self, f: usize) -> bool {
        !self.bodies[f * 2 + 1].is_empty()
    }
    pub(crate) fn contains(&self, f: usize) -> bool {
        self.bodies.get(f * 2).is_some_and(|r| !r.is_empty())
    }

    /// Only for a trusted library produced by this build. The checksum
    /// detects damage in transit, it does not authenticate machine code.
    pub fn read(bytes: Arc<[u8]>, programs: &[&CalcProgram], hashes: &[u64]) -> Result<Self> {
        let mut input = Reader(
            bytes
                .strip_prefix(MAGIC)
                .ok_or_else(|| bad("wrong format or version"))?,
        );
        let checksum = u64::from_le_bytes(input.take(8)?.try_into().map_err(bad)?);
        let data = input.0;
        let header: Header = packed::from_bytes(input.record()?).map_err(bad)?;
        if header.target != env!("CALCVBA_CODE_TARGET") {
            return Err(bad(format!("wrong target {}", header.target)));
        }
        if header.revision != env!("CALCVBA_CODE_ID") {
            return Err(bad("different CalcVBA revision"));
        }
        static IDENTITY: OnceLock<String> = OnceLock::new();
        let identity = match IDENTITY.get() {
            Some(identity) => identity,
            None => {
                let config = configuration()?;
                IDENTITY.get_or_init(|| config.identity())
            }
        };
        if &header.configuration != identity {
            return Err(bad("different JIT configuration or processor features"));
        }
        if header.layouts != layouts() {
            return Err(bad("different runtime layouts"));
        }
        if hash(data) != checksum {
            return Err(bad("truncated or damaged file"));
        }
        let texts = input.index(bytes.len(), header.texts)?;
        let mut library = None;
        for (id, expected) in header.projects {
            let name = text(&bytes, &texts, id)?;
            let index = project(programs, name)?;
            let program = programs[index];
            let actual = match hashes.get(index) {
                Some(hash) => *hash,
                None => image_hash(program)?,
            };
            if actual != expected {
                return Err(bad(format!("different image for {name}")));
            }
            library.get_or_insert(program);
        }
        let library = library.ok_or_else(invalid)?;
        let symbols = input.index(bytes.len(), header.symbols)?;
        let types = input.index(bytes.len(), 1)?;
        let bodies = input.index(bytes.len(), 2 * library.funcs.len())?;
        if !input.0.is_empty()
            || bodies
                .as_chunks::<2>()
                .0
                .iter()
                .any(|pair| pair[0].is_empty() && !pair[1].is_empty())
        {
            return Err(invalid());
        }
        #[cfg(not(target_family = "wasm"))]
        if !types[0].is_empty() {
            return Err(bad("unexpected WebAssembly type section"));
        }
        Ok(Self {
            bytes,
            project: library.unit_name.clone(),
            texts,
            symbols,
            #[cfg(target_family = "wasm")]
            filtered: bodies.iter().step_by(2).any(Range::is_empty),
            bodies,
            checksum,
            #[cfg(target_family = "wasm")]
            types: types[0].clone(),
        })
    }
}

fn text<'a>(bytes: &'a [u8], texts: &[Range<usize>], id: usize) -> Result<&'a str> {
    std::str::from_utf8(&bytes[texts.get(id).ok_or_else(invalid)?.clone()]).map_err(bad)
}

#[derive(Default)]
struct Writer {
    names: names::Names,
    #[cfg(target_family = "wasm")]
    types: calcvba_wasm_code::StoredTypes,
    bodies: Vec<u8>,
}

impl JitEngine {
    pub fn stored_code(
        &self,
        programs: &[&CalcProgram],
        library: &str,
        keep: &dyn Fn(&CalcProgram, usize) -> bool,
    ) -> Result<Vec<u8>> {
        let p = project(programs, library)?;
        let keep: Vec<_> = (0..programs[p].funcs.len())
            .map(|i| keep(programs[p], i))
            .collect();
        let configuration = configuration()?;
        let compiler = Compiler::prepare(
            programs,
            &configuration,
            Some(&mut Vec::new()),
            Preparation::Store(p, &keep),
        )?;
        let code = compiler.into_code(&configuration);
        let result = Writer::default().write(&code, p, &keep);
        code.release();
        result
    }
}

impl Writer {
    fn write(mut self, code: &NativeCode<'_>, p: usize, keep: &[bool]) -> Result<Vec<u8>> {
        let programs = &code.later.programs;
        self.names.project(&programs[p].unit_name);
        for (f, keep) in keep.iter().enumerate() {
            if !keep {
                self.bodies.extend([0; 8]);
                continue;
            }
            let at = (p, f);
            let Some(Waiting::Lowered(body)) = code.waiting.borrow_mut().remove(&at) else {
                return Err(code.no_code(at, false, &"missing lowered body"));
            };
            self.form(code, at, false, body.id, body.function)?;
            if let Some((id, func)) = code.take_frameless(at)? {
                self.form(code, at, true, id, *func)?;
            } else {
                record(&mut self.bodies, &[])?;
            }
        }
        let projects = self
            .names
            .projects
            .iter()
            .map(|&id| {
                let program = programs[project(programs, &self.names.texts[id])?];
                Ok((id, image_hash(program)?))
            })
            .collect::<Result<_>>()?;
        let header = Header {
            target: env!("CALCVBA_CODE_TARGET").into(),
            revision: env!("CALCVBA_CODE_ID").into(),
            configuration: code.later.configuration.identity(),
            layouts: layouts(),
            projects,
            texts: self.names.texts.len(),
            symbols: self.names.count(),
        };
        let mut output = MAGIC.to_vec();
        output.extend([0; 8]);
        record(&mut output, &packed::to_bytes(&header).map_err(bad)?)?;
        for text in self.names.texts {
            record(&mut output, text.as_bytes())?;
        }
        output.extend(self.names.bindings);
        #[cfg(target_family = "wasm")]
        record(&mut output, &self.types.encode())?;
        #[cfg(not(target_family = "wasm"))]
        record(&mut output, &[])?;
        output.extend(self.bodies);
        let checksum = hash(&output[MAGIC.len() + 8..]);
        output[MAGIC.len()..][..8].copy_from_slice(&checksum.to_le_bytes());
        Ok(output)
    }

    fn form(
        &mut self,
        image: &NativeCode<'_>,
        at: Place,
        frameless: bool,
        id: ClifFuncId,
        mut function: NamedFunction,
    ) -> Result<()> {
        let symbols = function.names.take().expect("export bindings");
        let code = compile(&*image.later.configuration.isa, id, function, true)
            .map_err(|why| image.no_code(at, frameless, &why))?;
        let (kind, hints, bytes, patches) = image.with_module(|module| {
            let callee = |id| module.declarations().get_function_decl(id).linkage_name(id);
            #[cfg(target_family = "wasm")]
            {
                use calcvba_wasm_code::StoredTarget;
                let body = self.types.freeze(code.body);
                let mut patches = Vec::with_capacity(body.addresses.len());
                for (offset, target) in body.addresses {
                    let (id, add) = match target {
                        StoredTarget::Binding(i) => self.names.binding(&symbols[i as usize])?,
                        StoredTarget::Function(id) => self.names.helper(&callee(id))?,
                        StoredTarget::Stack(low) => {
                            (self.names.intern(names::Symbol::Stack(low))?, 0)
                        }
                    };
                    patches.push((offset, id, add));
                }
                Ok((body.signature, body.hints, body.bytes, patches))
            }
            #[cfg(not(target_family = "wasm"))]
            {
                use cranelift_codegen::binemit::Reloc;
                use cranelift_module::ModuleRelocTarget;
                let mut bytes = code.bytes;
                let mut patches = Vec::with_capacity(code.relocs.len());
                for reloc in code.relocs {
                    let (id, add) = match (&reloc.kind, &reloc.name, reloc.addend) {
                        (
                            Reloc::Abs8,
                            ModuleRelocTarget::User {
                                namespace: symbols::BINDING,
                                index,
                            },
                            0,
                        ) => self.names.binding(&symbols[*index as usize])?,
                        (
                            Reloc::Abs8,
                            ModuleRelocTarget::User {
                                namespace: 0,
                                index,
                            },
                            0,
                        ) => self.names.helper(&callee(ClifFuncId::from_u32(*index)))?,
                        _ => {
                            return Err(image.no_code(
                                at,
                                frameless,
                                &format!(
                                    "unsupported stored relocation {:?} {:?} + {}",
                                    reloc.kind, reloc.name, reloc.addend
                                ),
                            ));
                        }
                    };
                    let offset = reloc.offset as usize;
                    bytes[offset..offset + 8].fill(0);
                    patches.push((offset, id, add));
                }
                Ok((code.align as u32, Vec::new(), bytes, patches))
            }
        })?;
        let mut body = Vec::new();
        record(
            &mut body,
            &packed::to_bytes(&BodyInfo { kind, patches }).map_err(bad)?,
        )?;
        record(&mut body, &hints)?;
        body.extend(bytes);
        record(&mut self.bodies, &body)
    }
}

impl NativeCode<'_> {
    pub(in crate::code) fn stored(&self, (p, f): Place) -> Option<&StoredCode> {
        self.later.stored[p]
            .as_deref()
            .filter(|file| file.contains(f))
    }

    // A filtered library is already a selection of what to use together.
    // Pay the engine's instantiation cost just once, on first use. With a
    // complete library keep jit_made useful for making that selection: take
    // the direct call graph, without speculating about object dispatch.
    #[cfg(target_family = "wasm")]
    fn batch(&self, file: &StoredCode, asked: Place) -> Vec<Place> {
        let p = asked.0;
        let entries = &self.entries[p];
        if file.filtered {
            return (0..entries.len())
                .filter(|&f| file.contains(f))
                .map(|f| (p, f))
                .collect();
        }
        let mut seen = HashSet::from([asked.1]);
        let mut places = vec![asked];
        let mut next = 0;
        while let Some(&(_, f)) = places.get(next) {
            next += 1;
            let func = &self.later.programs[p].funcs[f];
            for to in crate::frameless::callees(func) {
                if entries[to].get().is_none() && seen.insert(to) {
                    places.push((p, to));
                }
            }
        }
        places
    }

    pub(super) fn link(&self, file: &StoredCode, asked: Place) -> Result<()> {
        let (p, _) = asked;
        #[cfg(not(target_family = "wasm"))]
        let places = vec![asked];
        #[cfg(target_family = "wasm")]
        let places = self.batch(file, asked);
        let mut keys = Vec::new();
        let mut bodies = Vec::new();
        let mut bindings = self.bindings.borrow_mut();
        let values = bindings
            .entry(p)
            .or_insert_with(|| vec![None; file.symbols.len()]);
        let literals = Literals::default();
        // Keep the literals even on a later failure: their addresses may
        // already be shared with a subsequent binding.
        let linked = (|| {
            for &(_, f) in &places {
                for frameless in [false, true] {
                    let range = &file.bodies[2 * f + usize::from(frameless)];
                    if range.is_empty() {
                        continue;
                    }
                    let mut input = Reader(&file.bytes[range.clone()]);
                    let info: BodyInfo = packed::from_bytes(input.record()?).map_err(bad)?;
                    let hints = input.record()?;
                    let mut bytes = input.0.to_vec();
                    for (offset, id, add) in info.patches {
                        let slot = values.get_mut(id).ok_or_else(invalid)?;
                        let value = match *slot {
                            Some(value) => value,
                            None => {
                                let value = file.resolve(id, self, &literals)?;
                                *slot = Some(value);
                                value
                            }
                        };
                        let address = value.checked_add(add).ok_or_else(invalid)?;
                        #[cfg(target_family = "wasm")]
                        calcvba_wasm_code::patch_address(&mut bytes, offset, address as u32)
                            .ok_or_else(invalid)?;
                        #[cfg(not(target_family = "wasm"))]
                        bytes
                            .get_mut(offset..)
                            .and_then(|rest| rest.get_mut(..8))
                            .ok_or_else(invalid)?
                            .copy_from_slice(&(address as u64).to_ne_bytes());
                    }
                    keys.push((f, frameless));
                    bodies.push((info.kind, hints, bytes));
                }
            }
            Ok::<_, JitError>(())
        })();
        drop(bindings);
        self.keep(literals);
        linked?;
        #[cfg(target_family = "wasm")]
        let pointers = self.with_module(|module| {
            let first = module
                .instantiate_stored(&file.bytes[file.types.clone()], &bodies)
                .map_err(module_err)?;
            Ok((first..).map(|n| n as usize as *const u8))
        })?;
        #[cfg(not(target_family = "wasm"))]
        let pointers = self.with_module(|module| {
            // These anonymous ids only own the executable allocations.
            // Every call goes through the actual entry tables.
            let signature = entry_signature(module);
            let mut ids = Vec::new();
            for (align, _, bytes) in &bodies {
                if !align.is_power_of_two() || *align > 4096 {
                    return Err(bad("invalid code alignment"));
                }
                let id = module
                    .declare_anonymous_function(&signature)
                    .map_err(module_err)?;
                module
                    .define_function_bytes(id, u64::from(*align), bytes, &[])
                    .map_err(module_err)?;
                ids.push(id);
            }
            module.finalize_definitions().map_err(module_err)?;
            Ok(ids
                .into_iter()
                .map(|id| module.get_finalized_function(id))
                .collect::<Vec<_>>())
        })?;
        for ((f, frameless), ptr) in keys.into_iter().zip(pointers) {
            if frameless {
                self.frameless_entries[p][f].set(ptr as usize);
            } else {
                // SAFETY: only ordinary bodies have this signature. The
                // image owns the executable code, tables and all bindings.
                let entry = unsafe { std::mem::transmute::<*const u8, JitEntryFn>(ptr) };
                self.entries[p][f].set(Some(entry));
            }
        }
        Ok(())
    }
}

impl CompiledImage<'_> {
    /// Program, procedure, frameless, stored, in image order.
    pub fn made(&self) -> Vec<(usize, usize, bool, bool)> {
        let mut made = Vec::new();
        for (p, entries) in self.code.entries.iter().enumerate() {
            for (f, slot) in entries.iter().enumerate() {
                let stored = self.code.stored((p, f)).is_some();
                if slot.get().is_some() {
                    made.push((p, f, false, stored));
                }
                if self.code.frameless_entries[p][f].get() != 0 {
                    made.push((p, f, true, stored));
                }
            }
        }
        made
    }
}
