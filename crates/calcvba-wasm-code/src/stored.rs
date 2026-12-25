//! A library numbers its types once. Any subset of its bodies can use the
//! same type section verbatim. Only table places and addresses depend on a run.
use super::*;
use wasm_encoder::{CustomSection, Encode, Section};

#[derive(Default)]
pub struct StoredTypes {
    numbers: HashMap<Signature, u32>,
    types: TypeSection,
}

/// A reference whose value is supplied when the body is linked.
pub enum StoredTarget {
    Function(FuncId),
    Stack(bool),
    Binding(u32),
}

pub struct StoredBody {
    pub signature: u32,
    pub hints: Vec<u8>,
    pub bytes: Vec<u8>,
    pub addresses: Vec<(usize, StoredTarget)>,
}

impl StoredTypes {
    fn number(&mut self, sig: &Signature) -> u32 {
        *self.numbers.entry(sig.clone()).or_insert_with(|| {
            let number = self.types.len();
            self.types
                .ty()
                .function(sig.0.iter().copied(), sig.1.iter().copied());
            number
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        self.types.encode(&mut bytes);
        bytes
    }

    pub fn freeze(&mut self, mut body: Body) -> StoredBody {
        let signature = self.number(&body.signature);
        let kinds: Vec<_> = body.types.iter().map(|s| self.number(s)).collect();
        let code = std::mem::take(&mut body.code);
        let length = code.len();
        let (mut bytes, hints) = body.encode(code);
        let prefix = bytes.len() - length;
        let mut addresses = Vec::new();
        for (at, patch) in body.patches {
            let at = prefix + at;
            let (at, kind) = match patch {
                Patch::Type(kind) => (at, kind),
                Patch::Call(id, kind) => {
                    // Calls out of this body go through the program's table.
                    bytes[at] = 0x41;
                    bytes[at + 6] = 0x11;
                    addresses.push((at + 1, StoredTarget::Function(id)));
                    (at + 7, kind)
                }
                Patch::Address(id) => {
                    addresses.push((at, StoredTarget::Function(id)));
                    continue;
                }
                Patch::Stack(low) => {
                    addresses.push((at, StoredTarget::Stack(low)));
                    continue;
                }
                Patch::Binding(index, _) => {
                    addresses.push((at, StoredTarget::Binding(index)));
                    continue;
                }
            };
            let mut number = padded(kinds[kind]);
            number[4] &= 15; // type numbers are unsigned
            bytes[at..at + 5].copy_from_slice(&number);
        }
        let mut encoded = Vec::new();
        if !hints.is_empty() {
            hints.len().encode(&mut encoded);
            for hint in hints {
                hint.branch_func_offset.encode(&mut encoded);
                1u32.encode(&mut encoded);
                hint.branch_hint_value.encode(&mut encoded);
            }
        }
        StoredBody {
            signature,
            hints: encoded,
            bytes,
            addresses,
        }
    }
}

pub fn stack_cell(low: bool) -> usize {
    if low {
        stack::low_cell()
    } else {
        stack::pointer_cell()
    }
}

/// The opcode preceding the hole says whether to zero-extend the address.
pub fn patch_address(bytes: &mut [u8], at: usize, address: u32) -> Option<()> {
    let wide = match bytes.get(at.checked_sub(1)?)? {
        0x41 => false,
        0x42 => true,
        _ => return None,
    };
    let mut value = padded(address);
    if wide {
        value[4] &= 15;
    }
    bytes.get_mut(at..)?.get_mut(..5)?.copy_from_slice(&value);
    Some(())
}

struct Types<'a>(&'a [u8]);
impl Encode for Types<'_> {
    fn encode(&self, sink: &mut Vec<u8>) {
        sink.extend(self.0);
    }
}
impl Section for Types<'_> {
    fn id(&self) -> u8 {
        wasm_encoder::SectionId::Type.into()
    }
}

impl WasmModule {
    /// Instantiate already linked bodies, returning their first table place.
    pub fn instantiate_stored(
        &mut self,
        types: &[u8],
        bodies: &[(u32, &[u8], Vec<u8>)],
    ) -> ModuleResult<u32> {
        let host = HOST.get().ok_or_else(no_host)?;
        let mut functions = FunctionSection::new();
        let mut code = CodeSection::new();
        let mut data = Vec::new();
        bodies
            .iter()
            .filter(|(_, h, _)| !h.is_empty())
            .count()
            .encode(&mut data);
        for (signature, hints, body) in bodies {
            if !hints.is_empty() {
                code.len().encode(&mut data);
                data.extend_from_slice(hints);
            }
            functions.function(*signature);
            code.raw(body);
        }
        let hints = CustomSection {
            name: "metadata.code.branch_hint".into(),
            data: data.into(),
        };
        let count = functions.len();
        let first = take_places(host, count)?;
        let bytes = module(&Types(types), &functions, &hints, &code, first);
        host.instantiate(&bytes).map_err(|why| {
            give_places(first, count);
            failed(why)
        })?;
        self.places.push((first, count));
        Ok(first)
    }
}
