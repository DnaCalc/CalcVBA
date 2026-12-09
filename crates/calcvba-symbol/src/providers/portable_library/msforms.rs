//! MSForms's DataObject, by the members Microsoft's reference gives it. The host that shows
//! UserForms supplies the rest of the library.

use super::{Access::Method, Library, class};
use calcvba_com::platform::portable::DATA_OBJECT_MONIKER;

pub(super) const MSFORMS: Library = Library {
    name: "MSForms",
    ids: &[
        ("0D452EE1-E08F-101A-852E-02608C4D0BB4", None),
        ("92C78480-A79F-11D0-8ADF-00A0C91110EB", None),
    ],
    classes: &[&[class(
        "DataObject",
        &[
            ("Clear", Method),
            ("GetFormat", Method),
            ("GetFromClipboard", Method),
            ("GetText", Method),
            ("PutInClipboard", Method),
            ("SetText", Method),
            ("StartDrag", Method),
        ],
    )
    .creates(DATA_OBJECT_MONIKER)]],
    enumerations: &[],
    engine_types: &[],
    refused_types: &["UserForm", "Control", "Controls"],
    refused_members: &[],
};
