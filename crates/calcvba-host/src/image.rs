//! A compiled module as bytes ([`Module::to_image`]).

use super::{DocumentModule, Error, Module, Procedure};
use calcvba_hal::adapters::builder::HostBuilder;
use calcvba_ir::{CalcImage, image::MAX_OX_IMAGE_BYTES, packed};
use serde::{Deserialize, Serialize};

/// What the bytes start with: this file's form, and its version.
const START: &[u8] = b"CalcVBA module 1\n";

#[derive(Serialize, Deserialize)]
struct ModuleImage {
    /// The projects it refers to, and its own last.
    code: CalcImage,
    procedures: Vec<Procedure>,
    standard_procedure_count: usize,
    documents: Vec<DocumentModule>,
    codepage: Option<u16>,
}

pub(crate) fn write(module: &Module) -> Result<Vec<u8>, Error> {
    let image = ModuleImage {
        code: CalcImage::new(module.programs().into_iter().cloned().collect()),
        procedures: module.procedures.clone(),
        standard_procedure_count: module.standard_procedure_count,
        documents: module.documents.clone(),
        codepage: module.codepage,
    };
    let mut bytes = START.to_vec();
    bytes.extend(packed::to_bytes(&image).map_err(|e| Error::Compile(e.to_string()))?);
    Ok(bytes)
}

pub(crate) fn read(bytes: &[u8]) -> Result<Module, Error> {
    let unreadable = |reason: String| Error::Compile(format!("not a compiled module: {reason}"));
    if bytes.len() > MAX_OX_IMAGE_BYTES {
        return Err(unreadable("it is too large".into()));
    }
    let packed = bytes
        .strip_prefix(START)
        .ok_or_else(|| unreadable("another form or version".into()))?;
    #[cfg(feature = "jit")]
    let (image, programs) = packed::from_bytes_with_structs::<ModuleImage>(packed, "CalcProgram")
        .map_err(|error| unreadable(error.to_string()))?;
    #[cfg(feature = "jit")]
    if programs.len() != image.code.programs.len() {
        return Err(unreadable("program count differs from packed image".into()));
    }
    #[cfg(feature = "jit")]
    let image_hashes = programs
        .into_iter()
        .map(calcvba_jit::StoredCode::image_hash)
        .collect();
    #[cfg(not(feature = "jit"))]
    let image: ModuleImage =
        packed::from_bytes(packed).map_err(|error| unreadable(error.to_string()))?;
    image
        .code
        .verify()
        .map_err(|error| unreadable(error.to_string()))?;
    let mut programs = image.code.programs;
    let program = programs.pop().expect("a verified image has a program");
    let class = |class: usize| class < program.classes.len();
    let sound = image.code.entry == programs.len()
        && image.standard_procedure_count <= image.procedures.len()
        && image.documents.iter().all(|document| class(document.class))
        && image.procedures.iter().all(|procedure| {
            procedure.id.0 < program.funcs.len() && procedure.document_class.is_none_or(class)
        });
    if !sound {
        return Err(unreadable("its parts don't belong together".into()));
    }
    Ok(Module {
        program,
        reference_programs: programs,
        #[cfg(feature = "jit")]
        stored: vec![],
        #[cfg(feature = "jit")]
        image_hashes,
        reference_debug: vec![],
        procedures: image.procedures,
        standard_procedure_count: image.standard_procedure_count,
        host: HostBuilder::new().build(),
        documents: image.documents,
        codepage: image.codepage,
        source_map: None,
        debug_source: None,
    })
}
