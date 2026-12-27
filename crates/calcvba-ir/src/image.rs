//! `OxImage` — the linkable set of `OxProgram`s for one VBA *project closure*, and the vm3
//! runtime artifact (`.oxi`).
//!
//! A whole VBA project is exactly one [`OxProgram`]; cross-project references add more, with the
//! entry (the COM-server / startup project) LAST — the same ordering [`crate`]'s consumer
//! `calcvba_vm3::Vm3::link` uses. This is the vm3 runtime artifact: a build emits it (by
//! elaborating each project's `CoreProgram`) for the in-process COM server to load and link.
//! `OxProgram` is fully serde-serializable, so the image round-trips through JSON.

use crate::program::CalcProgram;
use serde::{Deserialize, Serialize};

/// On-disk format tag for an `OxImage` artifact (rejects a stale/foreign blob via its header).
pub const OX_IMAGE_FORMAT: &str = "oxvba.ox-image";
/// On-disk schema version.
pub const OX_IMAGE_VERSION: u32 = 5;

/// Largest `.oxi` blob [`OxImage::from_bytes`] decodes. Decoded size is proportional to the
/// input, so this bounds the allocation made for untrusted package metadata.
pub const MAX_OX_IMAGE_BYTES: usize = 256 * 1024 * 1024;
/// Most programs (projects in one closure) an image may carry.
pub const MAX_OX_IMAGE_PROGRAMS: usize = 4096;

/// A linkable image: the elaborated programs of a project closure plus the entry index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalcImage {
    pub format: String,
    pub version: u32,
    /// Index into `programs` of the entry project (whose `Main`/exported classes the host
    /// drives). The cross-project entry is LAST, matching `Vm3::link`.
    pub entry: usize,
    pub programs: Vec<CalcProgram>,
}

/// Errors building or loading an [`OxImage`].
#[derive(Debug)]
pub enum CalcImageError {
    Serialize(serde_json::Error),
    Deserialize(serde_json::Error),
    UnknownFormat {
        format: String,
    },
    UnsupportedVersion {
        version: u32,
    },
    Empty,
    /// The blob is larger than [`MAX_OX_IMAGE_BYTES`]; nothing was decoded.
    TooLarge {
        len: usize,
        max: usize,
    },
    /// More programs than [`MAX_OX_IMAGE_PROGRAMS`].
    TooManyPrograms {
        count: usize,
        max: usize,
    },
    /// A local, temp or global type names a record layout the program does not carry.
    BadRecordLayout {
        program: usize,
        layout: usize,
        layouts: usize,
    },
    EntryOutOfRange {
        entry: usize,
        count: usize,
    },
    /// A contained program failed structural verification (e.g. an out-of-range
    /// entry/func/block reference in a corrupt or foreign `.oxi`).
    VerificationFailed {
        program: usize,
        errors: Vec<crate::verify::VerifyError>,
    },
}

impl std::fmt::Display for CalcImageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CalcImageError::Serialize(e) => write!(f, "OxImage serialize: {e}"),
            CalcImageError::Deserialize(e) => write!(f, "OxImage deserialize: {e}"),
            CalcImageError::UnknownFormat { format } => {
                write!(f, "not an OxImage artifact: format `{format}`")
            }
            CalcImageError::UnsupportedVersion { version } => {
                write!(f, "unsupported OxImage version {version}")
            }
            CalcImageError::Empty => write!(f, "OxImage has no programs"),
            CalcImageError::TooLarge { len, max } => {
                write!(f, "OxImage of {len} bytes exceeds the {max}-byte limit")
            }
            CalcImageError::TooManyPrograms { count, max } => {
                write!(f, "OxImage has {count} programs (limit {max})")
            }
            CalcImageError::BadRecordLayout {
                program,
                layout,
                layouts,
            } => write!(
                f,
                "OxImage program {program} names record layout {layout} of {layouts}"
            ),
            CalcImageError::EntryOutOfRange { entry, count } => {
                write!(f, "OxImage entry {entry} out of range ({count} programs)")
            }
            CalcImageError::VerificationFailed { program, errors } => {
                write!(f, "OxImage program {program} failed verification:")?;
                for e in errors {
                    write!(f, " {e};")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for CalcImageError {}

impl CalcImage {
    /// Build an image from the elaborated programs of a closure, with the entry as the LAST
    /// program (the closure ordering the build and `Vm3::link` use). An empty `programs` yields
    /// `entry = 0`, which [`validate`](Self::validate) then rejects.
    pub fn new(programs: Vec<CalcProgram>) -> Self {
        let entry = programs.len().saturating_sub(1);
        CalcImage {
            format: OX_IMAGE_FORMAT.to_string(),
            version: OX_IMAGE_VERSION,
            entry,
            programs,
        }
    }

    /// Serialize to the `.oxi` byte form (pretty JSON).
    pub fn to_bytes(&self) -> Result<Vec<u8>, CalcImageError> {
        serde_json::to_vec_pretty(self).map_err(CalcImageError::Serialize)
    }

    /// Deserialize + validate + structurally verify an `.oxi` blob. Verification
    /// is a trust boundary: a corrupt or foreign `.oxi` with a valid header but
    /// out-of-range entry/func/block references would otherwise panic the host
    /// (an OOB index) when a frame is built, so every contained program is run
    /// through [`verify_program`](crate::verify::verify_program) here.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, CalcImageError> {
        Self::from_bytes_within(bytes, MAX_OX_IMAGE_BYTES)
    }

    fn from_bytes_within(bytes: &[u8], max: usize) -> Result<Self, CalcImageError> {
        if bytes.len() > max {
            return Err(CalcImageError::TooLarge {
                len: bytes.len(),
                max,
            });
        }
        // serde_json refuses nesting deeper than its recursion limit, so a recursive or
        // malicious type/record graph fails here deterministically instead of on the stack.
        let image: Self = serde_json::from_slice(bytes).map_err(CalcImageError::Deserialize)?;
        image.verify()?;
        Ok(image)
    }

    /// [`Self::validate`], and the structure of every program.
    pub fn verify(&self) -> Result<(), CalcImageError> {
        self.validate()?;
        for (index, program) in self.programs.iter().enumerate() {
            check_record_layout_refs(index, program)?;
            crate::verify::verify_program(program).map_err(|errors| {
                CalcImageError::VerificationFailed {
                    program: index,
                    errors,
                }
            })?;
        }
        Ok(())
    }

    /// Reject a stale/foreign blob, an empty image, or an out-of-range entry.
    pub fn validate(&self) -> Result<(), CalcImageError> {
        if self.format != OX_IMAGE_FORMAT {
            return Err(CalcImageError::UnknownFormat {
                format: self.format.clone(),
            });
        }
        if self.version != OX_IMAGE_VERSION {
            return Err(CalcImageError::UnsupportedVersion {
                version: self.version,
            });
        }
        if self.programs.is_empty() {
            return Err(CalcImageError::Empty);
        }
        if self.programs.len() > MAX_OX_IMAGE_PROGRAMS {
            return Err(CalcImageError::TooManyPrograms {
                count: self.programs.len(),
                max: MAX_OX_IMAGE_PROGRAMS,
            });
        }
        if self.entry >= self.programs.len() {
            return Err(CalcImageError::EntryOutOfRange {
                entry: self.entry,
                count: self.programs.len(),
            });
        }
        Ok(())
    }

    /// The program references in link order (entry last), for `Vm3::link`.
    pub fn program_refs(&self) -> Vec<&CalcProgram> {
        self.programs.iter().collect()
    }
}

/// Every `Record` type of a program's locals, temps, globals and class fields names one of its layouts.
fn check_record_layout_refs(index: usize, program: &CalcProgram) -> Result<(), CalcImageError> {
    fn layout_of(ty: &crate::ty::CalcTy) -> Option<usize> {
        match ty {
            crate::ty::CalcTy::Record(id) => Some(id.0),
            crate::ty::CalcTy::Array(element, _) => layout_of(element),
            _ => None,
        }
    }
    let layouts = program.record_layouts.len();
    let types = program
        .globals
        .iter()
        .map(|global| &global.ty)
        .chain(program.funcs.iter().flat_map(|func| {
            func.locals
                .iter()
                .map(|local| &local.ty)
                .chain(func.temps.iter())
                .chain(func.blocks.iter().flat_map(|block| {
                    block.instrs.iter().filter_map(|inst| match inst {
                        crate::inst::CalcInst::Box { from: ty, .. }
                        | crate::inst::CalcInst::Unbox { to: ty, .. } => Some(ty),
                        _ => None,
                    })
                }))
        }))
        .chain(
            program
                .classes
                .iter()
                .flat_map(|class| class.fields.iter().map(|field| &field.ty)),
        );
    for ty in types {
        if let Some(layout) = layout_of(ty).filter(|layout| *layout >= layouts) {
            return Err(CalcImageError::BadRecordLayout {
                program: index,
                layout,
                layouts,
            });
        }
    }
    Ok(())
}

#[doc(hidden)]
pub use self::{CalcImage as OxImage, CalcImageError as OxImageError};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_decoding_rejects_oversized_truncated_and_nested_blobs() {
        let bytes = CalcImage::new(vec![CalcProgram::default()])
            .to_bytes()
            .expect("serialize");
        assert!(matches!(
            CalcImage::from_bytes_within(&bytes, bytes.len() - 1),
            Err(CalcImageError::TooLarge { len, max }) if len == bytes.len() && max == len - 1
        ));
        assert!(CalcImage::from_bytes_within(&bytes, bytes.len()).is_ok());
        assert!(matches!(
            CalcImage::from_bytes(&bytes[..bytes.len() / 2]),
            Err(CalcImageError::Deserialize(_))
        ));
        // A deeply nested blob fails in the decoder, not on the stack.
        let nested = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
        assert!(matches!(
            CalcImage::from_bytes(nested.as_bytes()),
            Err(CalcImageError::Deserialize(_))
        ));
    }

    #[test]
    fn bounded_decoding_rejects_too_many_programs() {
        let image = CalcImage::new(vec![CalcProgram::default(); MAX_OX_IMAGE_PROGRAMS + 1]);
        let bytes = image.to_bytes().expect("serialize");
        assert!(matches!(
            CalcImage::from_bytes(&bytes),
            Err(CalcImageError::TooManyPrograms { count, max })
                if count == MAX_OX_IMAGE_PROGRAMS + 1 && max == MAX_OX_IMAGE_PROGRAMS
        ));
    }

    #[test]
    fn bounded_decoding_rejects_a_record_type_without_its_layout() {
        let mut program = CalcProgram::default();
        program.globals.push(crate::program::CalcGlobal {
            name: "g".into(),
            ty: crate::ty::CalcTy::Array(
                Box::new(crate::ty::CalcTy::Record(crate::ty::RecordLayoutId(2))),
                crate::ty::ArrayShape::Dynamic,
            ),
            array_element: None,
        });
        program.record_layouts.push(Vec::new());
        let bytes = CalcImage::new(vec![program]).to_bytes().expect("serialize");
        assert!(matches!(
            CalcImage::from_bytes(&bytes),
            Err(CalcImageError::BadRecordLayout {
                program: 0,
                layout: 2,
                layouts: 1
            })
        ));
    }

    fn func_with_block(inst: Option<crate::inst::CalcInst>) -> crate::program::CalcFunc {
        let mut block = crate::inst::CalcBlock::new(
            crate::ids::BlockId(0),
            crate::inst::CalcTerminator::Return,
        );
        block.fault_target = Some(crate::ids::BlockId(0));
        block.instrs.extend(inst);
        crate::program::CalcFunc {
            lines: Default::default(),
            name: "f".into(),
            kind: calcvba_bundle::ProcedureKind::Sub,
            locals: Vec::new(),
            temps: Vec::new(),
            param_count: 0,
            return_local: None,
            blocks: vec![block],
            entry: crate::ids::BlockId(0),
        }
    }

    fn rejected(program: CalcProgram) -> bool {
        let bytes = CalcImage::new(vec![program]).to_bytes().expect("serialize");
        matches!(
            CalcImage::from_bytes(&bytes),
            Err(CalcImageError::VerificationFailed { .. } | CalcImageError::BadRecordLayout { .. })
        )
    }

    #[test]
    fn decoding_rejects_a_named_by_ref_place_out_of_range() {
        let mut program = CalcProgram::default();
        program
            .funcs
            .push(func_with_block(Some(crate::inst::CalcInst::CallNative {
                dst: None,
                callee: crate::value::CalcNativeCallee::Builtin(calcvba_bundle::NativeImplId::Len),
                args: vec![crate::value::CalcCallArg::Named {
                    name: "x".into(),
                    value: crate::value::CalcOperand::Const(crate::value::CalcConst::Empty),
                    by_ref: Some(crate::value::CalcPlace::Local(crate::ids::LocalId(999))),
                }],
            })));
        assert!(rejected(program));
    }

    #[test]
    fn decoding_rejects_an_export_target_out_of_range() {
        for target in [
            calcvba_bundle::ExportTarget::Proc(999),
            calcvba_bundle::ExportTarget::Class(999),
        ] {
            let mut program = CalcProgram::default();
            program.exports.push(calcvba_bundle::BundleExport {
                token: calcvba_bundle::ExportToken::ModuleFunc {
                    module: "M".into(),
                    member: "F".into(),
                    kind: calcvba_bundle::ProjectMemberKind::Method,
                },
                target,
            });
            assert!(rejected(program), "{target:?}");
        }
    }

    #[test]
    fn decoding_rejects_a_class_field_record_without_its_layout() {
        let mut program = CalcProgram::default();
        program.classes.push(crate::program::CalcClass {
            name: "C".into(),
            runtime_type_name: None,
            predeclared: false,
            initialize: None,
            terminate: None,
            fields: vec![crate::program::CalcClassField {
                externally_visible: false,
                name: "f".into(),
                token: 1,
                ty: crate::ty::CalcTy::Record(crate::ty::RecordLayoutId(7)),
                array_element: None,
                dispid: None,
                get_vtable_slot: None,
                put_vtable_slot: None,
                putref_vtable_slot: None,
            }],
            methods: Vec::new(),
            events: Vec::new(),
            as_new_fields: Vec::new(),
            implements: Vec::new(),
        });
        assert!(rejected(program));
    }

    #[test]
    fn round_trips_through_bytes() {
        let image = CalcImage::new(vec![CalcProgram::default(), CalcProgram::default()]);
        assert_eq!(image.entry, 1, "entry is the last program");
        let bytes = image.to_bytes().expect("serialize");
        let back = CalcImage::from_bytes(&bytes).expect("deserialize");
        assert_eq!(image, back);
        assert_eq!(back.program_refs().len(), 2);
    }

    #[test]
    fn from_bytes_rejects_out_of_range_program_entry() {
        // A .oxi with a valid header but a program whose `entry` FuncId is out of
        // range used to pass load (only header/count/entry were checked) and then
        // panic when a frame was built. It must now be rejected at load.
        let program = CalcProgram {
            entry: Some(crate::FuncId(5)), // no funcs -> out of range
            ..CalcProgram::default()
        };
        let bytes = CalcImage::new(vec![program]).to_bytes().expect("serialize");
        assert!(
            matches!(
                CalcImage::from_bytes(&bytes),
                Err(CalcImageError::VerificationFailed { program: 0, .. })
            ),
            "a corrupt program.entry must be rejected at load, not reach the runtime"
        );
    }

    #[test]
    fn rejects_empty_and_bad_header() {
        assert!(matches!(
            CalcImage::new(Vec::new()).validate(),
            Err(CalcImageError::Empty)
        ));
        let mut bad = CalcImage::new(vec![CalcProgram::default()]);
        bad.format = "nope".into();
        assert!(matches!(
            CalcImage::from_bytes(&serde_json::to_vec(&bad).unwrap()),
            Err(CalcImageError::UnknownFormat { .. })
        ));
    }
}
