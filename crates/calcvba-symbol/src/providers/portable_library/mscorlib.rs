//! The .NET Framework's base library (mscorlib.tlb 2.4): the classes of it that VBA code creates.
//! Their interfaces declare no members, so every member is found by name at run time.

use super::{Class, Library, class};

pub(super) const MSCORLIB: Library = Library {
    name: "mscorlib",
    ids: &[("BED7F4EA-1A96-11D2-8F08-00A0C9A6186D", None)],
    classes: &[CLASSES],
    enumerations: &[],
    engine_types: &[],
    refused_types: &[
        "Hashtable",
        "Queue",
        "SortedList",
        "Stack",
        "UTF7Encoding",
        "IList",
        "ICollection",
        "IEnumerable",
        "ICloneable",
        "ICryptoTransform",
        "IDisposable",
    ],
    refused_members: &[],
};

const fn created(name: &'static str, prog_id: &'static str) -> Class {
    class(name, &[]).creates(prog_id).extensible()
}

const CLASSES: &[Class] = &[
    created("ArrayList", "System.Collections.ArrayList"),
    created("StringBuilder", "System.Text.StringBuilder"),
    created("ASCIIEncoding", "System.Text.ASCIIEncoding"),
    created("UnicodeEncoding", "System.Text.UnicodeEncoding"),
    created("UTF8Encoding", "System.Text.UTF8Encoding"),
    created(
        "MD5CryptoServiceProvider",
        "System.Security.Cryptography.MD5CryptoServiceProvider",
    ),
    created(
        "SHA1CryptoServiceProvider",
        "System.Security.Cryptography.SHA1CryptoServiceProvider",
    ),
    created("SHA1Managed", "System.Security.Cryptography.SHA1Managed"),
    created(
        "SHA256Managed",
        "System.Security.Cryptography.SHA256Managed",
    ),
    created(
        "SHA384Managed",
        "System.Security.Cryptography.SHA384Managed",
    ),
    created(
        "SHA512Managed",
        "System.Security.Cryptography.SHA512Managed",
    ),
    created("HMACMD5", "System.Security.Cryptography.HMACMD5"),
    created("HMACSHA1", "System.Security.Cryptography.HMACSHA1"),
    created("HMACSHA256", "System.Security.Cryptography.HMACSHA256"),
    created("HMACSHA384", "System.Security.Cryptography.HMACSHA384"),
    created("HMACSHA512", "System.Security.Cryptography.HMACSHA512"),
];
