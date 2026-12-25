//! Convert the diagnostic spellings to typed bindings at build time.
//! No spelling or JSON parsing on the call path.
use super::*;
use calcvba_ir::ComMethodRef;

#[derive(Serialize, Deserialize)]
pub(super) enum Payload {
    Bits(i64),
    Text(usize),
}

#[derive(Serialize, Deserialize)]
pub(super) enum Symbol {
    Helper(usize),
    KeepingRegisters,
    Stack(bool),
    Program(usize),
    Unit(usize),
    Entry(usize, bool, usize),
    Instruction(usize, usize, usize, usize, Part),
    Member(usize, ComMethodRef),
    Text(usize),
    Cell(Option<usize>),
    Target(usize),
    Temps(Vec<usize>),
    Layout(Option<(usize, [u8; 16])>, Vec<u32>),
    Operands(Vec<(i32, Payload, i32, i32)>),
    Arguments(Vec<(i32, i32, Payload, i32, i32)>),
    Names(Vec<Option<usize>>),
    Site {
        // The instruction distinguishes otherwise identical mutable caches.
        at: (usize, usize, usize, usize),
        name: usize,
        kind: ProjectMemberKind,
        public_only: bool,
        wants_result: bool,
        collection: Option<u8>,
        early: Option<ComMethodRef>,
        expected: Option<(usize, usize)>,
    },
}

#[derive(Serialize, Deserialize)]
pub(super) enum Part {
    Instruction,
    Fields,
    Element,
}

#[derive(Default)]
pub(super) struct Names {
    pub(super) texts: Vec<String>,
    pub(super) projects: Vec<usize>,
    ids: HashMap<String, usize>,
    sites: HashMap<(usize, usize, usize, usize), usize>,
}

fn helpers() -> impl Iterator<Item = Helper> {
    imports().into_iter().chain(symbols::indirect_helpers())
}

fn parse<T: serde::de::DeserializeOwned>(data: &str) -> Result<T> {
    serde_json::from_str(data).map_err(bad)
}

impl Names {
    fn text(&mut self, value: &str) -> usize {
        if let Some(&id) = self.ids.get(value) {
            return id;
        }
        let id = self.texts.len();
        self.texts.push(value.into());
        self.ids.insert(value.into(), id);
        id
    }

    pub(super) fn project(&mut self, name: &str) -> usize {
        let id = self.text(name);
        if !self.projects.contains(&id) {
            self.projects.push(id);
        }
        id
    }

    fn payload(&mut self, value: serde_json::Value) -> Result<Payload> {
        match value {
            serde_json::Value::String(text) => Ok(Payload::Text(self.text(&text))),
            value => Ok(Payload::Bits(value.as_i64().ok_or_else(invalid)?)),
        }
    }

    pub(super) fn intern(
        &mut self,
        symbol: Symbol,
        count: &mut usize,
        bindings: &mut Vec<u8>,
    ) -> Result<usize> {
        if let Symbol::Site { at, .. } = &symbol {
            if let Some(&id) = self.sites.get(at) {
                return Ok(id);
            }
            self.sites.insert(*at, *count);
        }
        record(bindings, &packed::to_bytes(&symbol).map_err(bad)?)?;
        *count += 1;
        Ok(*count - 1)
    }

    pub(super) fn parse(&mut self, name: &str) -> Result<(Symbol, usize)> {
        let (kind, data) = name.split_once(':').ok_or_else(invalid)?;
        let mut add = 0;
        let symbol = match kind {
            "helper" if data == "keeping_registers" => Symbol::KeepingRegisters,
            "helper" => Symbol::Helper(
                helpers()
                    .position(|h| h.name == data)
                    .ok_or_else(|| bad(format!("unknown helper {data}")))?,
            ),
            "stack" => Symbol::Stack(match data {
                "low" => true,
                "pointer" => false,
                _ => return Err(bad("unknown stack cell")),
            }),
            "unit" => Symbol::Unit(self.project(&parse::<String>(data)?)),
            "program" => Symbol::Program(self.project(&parse::<String>(data)?)),
            "entry" => {
                let (unit, form, f): (String, String, usize) = parse(data)?;
                Symbol::Entry(
                    self.project(&unit),
                    match form.as_str() {
                        "frameless" => true,
                        "ordinary" => false,
                        _ => return Err(bad("unknown entry form")),
                    },
                    f,
                )
            }
            "inst" | "element" | "fields" => {
                let (unit, f, b, i): (String, _, _, _) = parse(data)?;
                let part = match kind {
                    "fields" => Part::Fields,
                    "element" => Part::Element,
                    _ => Part::Instruction,
                };
                Symbol::Instruction(self.project(&unit), f, b, i, part)
            }
            "member" => {
                let (unit, method): (String, _) = parse(data)?;
                Symbol::Member(self.project(&unit), method)
            }
            "text" => Symbol::Text(self.text(&parse::<String>(data)?)),
            "cell" => Symbol::Cell(parse::<Option<String>>(data)?.map(|s| self.text(&s))),
            "target" => Symbol::Target(self.text(&parse::<String>(data)?)),
            "temps" => Symbol::Temps(parse(data)?),
            "layout" => {
                let (identity, schema): (Option<(String, _)>, _) = parse(data)?;
                Symbol::Layout(
                    identity.map(|(name, guid)| (self.text(&name), guid)),
                    schema,
                )
            }
            "names" => Symbol::Names(
                parse::<Vec<Option<String>>>(data)?
                    .into_iter()
                    .map(|s| s.map(|s| self.text(&s)))
                    .collect(),
            ),
            "arguments" => {
                let args: Vec<(i32, i32, serde_json::Value, i32, i32)> = parse(data)?;
                Symbol::Arguments(
                    args.into_iter()
                        .map(|(kind, aux, value, area, index)| {
                            Ok((kind, aux, self.payload(value)?, area, index))
                        })
                        .collect::<Result<_>>()?,
                )
            }
            "operands" => {
                let args: Vec<(i32, serde_json::Value, i32, i32)> = parse(data)?;
                Symbol::Operands(
                    args.into_iter()
                        .map(|(kind, value, area, index)| {
                            Ok((kind, self.payload(value)?, area, index))
                        })
                        .collect::<Result<_>>()?,
                )
            }
            "site" => {
                let (
                    unit,
                    f,
                    b,
                    i,
                    name,
                    kind,
                    public_only,
                    wants_result,
                    collection,
                    early,
                    expected,
                    offset,
                ): symbols::SiteName = parse(data)?;
                add = offset;
                let collection = match collection.as_deref() {
                    None => None,
                    Some("Add") => Some(0),
                    Some("Item") => Some(1),
                    Some("Count") => Some(2),
                    Some("Remove") => Some(3),
                    _ => return Err(bad("unknown collection method")),
                };
                Symbol::Site {
                    at: (self.project(&unit), f, b, i),
                    name: self.text(&name),
                    kind,
                    public_only,
                    wants_result,
                    collection,
                    early,
                    expected: expected.map(|(unit, f)| (self.project(&unit), f)),
                }
            }
            _ => return Err(bad(format!("unsupported binding {kind}"))),
        };
        Ok((symbol, add))
    }
}

fn retain<T>(
    list: &RefCell<Vec<Box<[T]>>>,
    data: impl Iterator<Item = Result<T>>,
) -> Result<usize> {
    let data: Box<[T]> = data.collect::<Result<_>>()?;
    let ptr = data.as_ptr() as usize;
    list.borrow_mut().push(data);
    Ok(ptr)
}

impl StoredCode {
    pub(super) fn resolve(
        &self,
        id: usize,
        image: &NativeCode<'_>,
        literals: &Literals,
    ) -> Result<usize> {
        use std::ptr::from_ref;
        let data = &self.bytes[self.symbols.get(id).ok_or_else(invalid)?.clone()];
        let symbol: Symbol = packed::from_bytes(data).map_err(bad)?;
        let programs = &image.later.programs;
        let string = |id| text(&self.bytes, &self.texts, id);
        let program = |id| project(programs, string(id)?);
        let payload = |value| -> Result<i64> {
            Ok(match value {
                Payload::Bits(n) => n,
                Payload::Text(id) => string(id)?.as_ptr() as i64,
            })
        };
        Ok(match symbol {
            #[cfg(not(target_family = "wasm"))]
            Symbol::KeepingRegisters => crate::slices::keeping_registers()?,
            #[cfg(target_family = "wasm")]
            Symbol::KeepingRegisters => {
                return Err(bad("native register helper in WebAssembly code"));
            }
            Symbol::Helper(i) => {
                // Function addresses are common to all the libraries in an image.
                let helpers = image
                    .helpers
                    .get_or_init(|| helpers().map(|h| h.address).collect());
                *helpers.get(i).ok_or_else(invalid)?
            }
            #[cfg(target_family = "wasm")]
            Symbol::Stack(low) => calcvba_wasm_code::stack_cell(low),
            #[cfg(not(target_family = "wasm"))]
            Symbol::Stack(_) => return Err(bad("WebAssembly stack reference in native code")),
            Symbol::Program(id) => program(id)?,
            Symbol::Unit(id) => programs[program(id)?].unit_name.as_ptr() as usize,
            Symbol::Entry(id, frameless, f) => {
                let p = program(id)?;
                if f >= programs[p].funcs.len() {
                    return Err(invalid());
                }
                if frameless {
                    // A stored caller can be the first to need an unstored
                    // callee's frameless form, just like a lowered caller.
                    if image.stored((p, f)).is_none() {
                        image.called.borrow_mut().insert((p, f));
                    }
                    from_ref(&image.frameless_entries[p][f]) as usize
                } else {
                    from_ref(&image.entries[p][f]) as usize
                }
            }
            Symbol::Instruction(id, f, b, i, part) => {
                let inst = programs[program(id)?]
                    .funcs
                    .get(f)
                    .and_then(|func| func.blocks.get(b))
                    .and_then(|block| block.instrs.get(i))
                    .ok_or_else(invalid)?;
                match (part, inst) {
                    (Part::Instruction, _) => from_ref(inst) as usize,
                    (Part::Fields, CalcInst::NewRecord { fields, .. }) => fields.as_ptr() as usize,
                    (
                        Part::Element,
                        CalcInst::ArrayRedim { element, .. } | CalcInst::ArrayErase { element, .. },
                    ) => from_ref(element) as usize,
                    _ => return Err(invalid()),
                }
            }
            Symbol::Member(id, method) => from_ref(
                programs[program(id)?]
                    .com_method(method)
                    .ok_or_else(invalid)?,
            ) as usize,
            Symbol::Text(id) => string(id)?.as_ptr() as usize,
            Symbol::Cell(id) => literals.cell(id.map(string).transpose()?) as usize,
            Symbol::Temps(list) => literals.list(&list) as usize,
            Symbol::Target(id) => {
                let target = Box::new(SetTarget::new(string(id)?));
                let ptr = from_ref(&*target) as usize;
                literals.targets.borrow_mut().push(target);
                ptr
            }
            Symbol::Layout(identity, schema) => {
                let (&len, words) = schema.split_first().ok_or_else(invalid)?;
                if len as usize != words.len() {
                    return Err(invalid());
                }
                let mut layout = VbaRecordLayout::from_boundary_schema(words).map_err(bad)?;
                if let Some((name, bytes)) = identity {
                    let guid = calcvba_automation::com::Guid::from_le_bytes(bytes);
                    layout =
                        Arc::new(Arc::unwrap_or_clone(layout).with_identity(string(name)?, guid));
                }
                let ptr = Arc::as_ptr(&layout) as usize;
                literals.layouts.borrow_mut().push(layout);
                ptr
            }
            Symbol::Operands(items) => retain(
                &literals.operands,
                items.into_iter().map(|(kind, value, area, index)| {
                    Ok(JitVariantOperandDesc {
                        kind,
                        _pad: 0,
                        value: payload(value)?,
                        area,
                        index,
                    })
                }),
            )?,
            Symbol::Arguments(items) => retain(
                &literals.arguments,
                items.into_iter().map(|(kind, aux, value, area, index)| {
                    Ok(JitCallArgDesc {
                        kind,
                        aux,
                        value: payload(value)?,
                        area,
                        index,
                    })
                }),
            )?,
            Symbol::Names(items) => retain(
                &literals.names,
                items.into_iter().map(|id| {
                    let (ptr, len) = match id {
                        Some(id) => {
                            let s = string(id)?;
                            (s.as_ptr() as i64, s.len() as i32)
                        }
                        None => (0, -1),
                    };
                    Ok(JitCallArgNameDesc { ptr, len, _pad: 0 })
                }),
            )?,
            Symbol::Site {
                at,
                name,
                kind,
                public_only,
                wants_result,
                collection,
                early,
                expected,
            } => {
                let early = match early {
                    Some(method) => from_ref(
                        programs[program(at.0)?]
                            .com_method(method)
                            .ok_or_else(invalid)?,
                    ),
                    None => std::ptr::null(),
                };
                let expected = match expected {
                    Some((id, f)) => {
                        let p = program(id)?;
                        if f >= programs[p].funcs.len() {
                            return Err(invalid());
                        }
                        Some((p, f))
                    }
                    None => None,
                };
                let collection = match collection {
                    None => None,
                    Some(0) => Some(CollectionMethod::Add),
                    Some(1) => Some(CollectionMethod::Item),
                    Some(2) => Some(CollectionMethod::Count),
                    Some(3) => Some(CollectionMethod::Remove),
                    _ => return Err(invalid()),
                };
                literals
                    .site(plain::MemberSite {
                        name: string(name)?.into(),
                        kind,
                        public_only,
                        wants_result,
                        collection,
                        early,
                        expected,
                        found: Cell::default(),
                        shape: Cell::default(),
                    })
                    .ptr as usize
            }
        })
    }
}
