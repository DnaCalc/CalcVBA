//! MSXML's document classes (msxml6.dll 6.30.26100.9818). Versions 3.0 and 6.0 have one library
//! id; the classes a project creates are named for the version.

use super::{Access::*, Class, Enumeration, Library, class};

const MSXML: &str = "F5078F18-C551-11D3-89B9-0000F81FE221";

pub(super) const MSXML_6: Library = Library {
    name: "MSXML2",
    ids: &[(MSXML, Some(6))],
    classes: &[
        &[class("DOMDocument60", &[])
            .base("IXMLDOMDocument3")
            .creates("MSXML2.DOMDocument.6.0")],
        DOM,
    ],
    enumerations: &[NODE_TYPES],
    engine_types: &[],
    refused_types: REFUSED,
    refused_members: REFUSED_MEMBERS,
};

pub(super) const MSXML_3: Library = Library {
    name: "MSXML2",
    ids: &[(MSXML, Some(3))],
    classes: &[
        &[
            class("DOMDocument", &[])
                .base("IXMLDOMDocument3")
                .creates("MSXML2.DOMDocument"),
            class("DOMDocument30", &[])
                .base("IXMLDOMDocument3")
                .creates("MSXML2.DOMDocument.3.0"),
        ],
        DOM,
    ],
    ..MSXML_6
};

const DOM: &[Class] = &[
    class(
        "IXMLDOMNode",
        &[
            ("nodeName", ReadOnly),
            ("nodeValue", ReadWrite),
            ("nodeType", ReadOnly),
            ("parentNode", ReadOnly),
            ("childNodes", ReadOnly),
            ("firstChild", ReadOnly),
            ("lastChild", ReadOnly),
            ("previousSibling", ReadOnly),
            ("nextSibling", ReadOnly),
            ("attributes", ReadOnly),
            ("insertBefore", Method),
            ("replaceChild", Method),
            ("removeChild", Method),
            ("appendChild", Method),
            ("hasChildNodes", Method),
            ("ownerDocument", ReadOnly),
            ("cloneNode", Method),
            ("nodeTypeString", ReadOnly),
            ("text", ReadWrite),
            ("specified", ReadOnly),
            ("definition", ReadOnly),
            ("nodeTypedValue", ReadWrite),
            ("dataType", ReadWrite),
            ("xml", ReadOnly),
            ("transformNode", Method),
            ("selectNodes", Method),
            ("selectSingleNode", Method),
            ("parsed", ReadOnly),
            ("namespaceURI", ReadOnly),
            ("prefix", ReadOnly),
            ("baseName", ReadOnly),
            ("transformNodeToObject", Method),
        ],
    ),
    class(
        "IXMLDOMNodeList",
        &[
            ("item", ReadOnly),
            ("length", ReadOnly),
            ("nextNode", Method),
            ("reset", Method),
        ],
    )
    .default("item"),
    class(
        "IXMLDOMSelection",
        &[
            ("expr", ReadWrite),
            ("context", ReadSet),
            ("peekNode", Method),
            ("matches", Method),
            ("removeNext", Method),
            ("removeAll", Method),
            ("clone", Method),
            ("getProperty", Method),
            ("setProperty", Method),
        ],
    )
    .base("IXMLDOMNodeList"),
    class(
        "IXMLDOMNamedNodeMap",
        &[
            ("getNamedItem", Method),
            ("setNamedItem", Method),
            ("removeNamedItem", Method),
            ("item", ReadOnly),
            ("length", ReadOnly),
            ("getQualifiedItem", Method),
            ("removeQualifiedItem", Method),
            ("nextNode", Method),
            ("reset", Method),
        ],
    )
    .default("item"),
    class(
        "IXMLDOMDocument",
        &[
            ("doctype", ReadOnly),
            ("implementation", ReadOnly),
            ("documentElement", ReadSet),
            ("createElement", Method),
            ("createDocumentFragment", Method),
            ("createTextNode", Method),
            ("createComment", Method),
            ("createCDATASection", Method),
            ("createProcessingInstruction", Method),
            ("createAttribute", Method),
            ("createEntityReference", Method),
            ("getElementsByTagName", Method),
            ("createNode", Method),
            ("nodeFromID", Method),
            ("load", Method),
            ("readyState", ReadOnly),
            ("parseError", ReadOnly),
            ("url", ReadOnly),
            ("async", ReadWrite),
            ("abort", Method),
            ("loadXML", Method),
            ("save", Method),
            ("validateOnParse", ReadWrite),
            ("resolveExternals", ReadWrite),
            ("preserveWhiteSpace", ReadWrite),
            ("onreadystatechange", ReadWrite),
            ("ondataavailable", ReadWrite),
            ("ontransformnode", ReadWrite),
        ],
    )
    .base("IXMLDOMNode"),
    class(
        "IXMLDOMDocument2",
        &[
            ("namespaces", ReadOnly),
            ("schemas", ReadSet),
            ("validate", Method),
            ("setProperty", Method),
            ("getProperty", Method),
        ],
    )
    .base("IXMLDOMDocument"),
    class(
        "IXMLDOMDocument3",
        &[("validateNode", Method), ("importNode", Method)],
    )
    .base("IXMLDOMDocument2"),
    class(
        "IXMLDOMDocumentType",
        &[
            ("name", ReadOnly),
            ("entities", ReadOnly),
            ("notations", ReadOnly),
        ],
    )
    .base("IXMLDOMNode"),
    class(
        "IXMLDOMElement",
        &[
            ("tagName", ReadOnly),
            ("getAttribute", Method),
            ("setAttribute", Method),
            ("removeAttribute", Method),
            ("getAttributeNode", Method),
            ("setAttributeNode", Method),
            ("removeAttributeNode", Method),
            ("getElementsByTagName", Method),
            ("normalize", Method),
        ],
    )
    .base("IXMLDOMNode"),
    class(
        "IXMLDOMAttribute",
        &[("name", ReadOnly), ("value", ReadWrite)],
    )
    .base("IXMLDOMNode"),
    class("IXMLDOMDocumentFragment", &[]).base("IXMLDOMNode"),
    class(
        "IXMLDOMCharacterData",
        &[
            ("data", ReadWrite),
            ("length", ReadOnly),
            ("substringData", Method),
            ("appendData", Method),
            ("insertData", Method),
            ("deleteData", Method),
            ("replaceData", Method),
        ],
    )
    .base("IXMLDOMNode"),
    class("IXMLDOMText", &[("splitText", Method)]).base("IXMLDOMCharacterData"),
    class("IXMLDOMComment", &[]).base("IXMLDOMCharacterData"),
    class("IXMLDOMCDATASection", &[]).base("IXMLDOMText"),
    class(
        "IXMLDOMProcessingInstruction",
        &[("target", ReadOnly), ("data", ReadWrite)],
    )
    .base("IXMLDOMNode"),
    class(
        "IXMLDOMParseError",
        &[
            ("errorCode", ReadOnly),
            ("url", ReadOnly),
            ("reason", ReadOnly),
            ("srcText", ReadOnly),
            ("line", ReadOnly),
            ("linepos", ReadOnly),
            ("filepos", ReadOnly),
        ],
    )
    .default("errorCode"),
    class(
        "IXMLDOMParseError2",
        &[
            ("errorXPath", ReadOnly),
            ("allErrors", ReadOnly),
            ("errorParameters", Method),
            ("errorParametersCount", ReadOnly),
        ],
    )
    .base("IXMLDOMParseError"),
];

const NODE_TYPES: &[Enumeration] = &[("DOMNodeType", NODE_TYPE), ("tagDOMNodeType", NODE_TYPE)];

const NODE_TYPE: &[(&str, i32)] = &[
    ("NODE_INVALID", 0),
    ("NODE_ELEMENT", 1),
    ("NODE_ATTRIBUTE", 2),
    ("NODE_TEXT", 3),
    ("NODE_CDATA_SECTION", 4),
    ("NODE_ENTITY_REFERENCE", 5),
    ("NODE_ENTITY", 6),
    ("NODE_PROCESSING_INSTRUCTION", 7),
    ("NODE_COMMENT", 8),
    ("NODE_DOCUMENT", 9),
    ("NODE_DOCUMENT_TYPE", 10),
    ("NODE_DOCUMENT_FRAGMENT", 11),
    ("NODE_NOTATION", 12),
];

/// Style sheets, and the document's events.
const REFUSED_MEMBERS: &[&str] = &[
    "transformNode",
    "transformNodeToObject",
    "onreadystatechange",
    "ondataavailable",
    "ontransformnode",
];

/// Requests over the network, style sheets, schemas, the SAX reader and writer, and the
/// free-threaded documents that style sheets take.
const REFUSED: &[&str] = &[
    "DOMDocument26",
    "DOMDocument40",
    "DOMDocument50",
    "FreeThreadedDOMDocument",
    "FreeThreadedDOMDocument26",
    "FreeThreadedDOMDocument30",
    "FreeThreadedDOMDocument40",
    "FreeThreadedDOMDocument60",
    "XMLHTTP",
    "XMLHTTP26",
    "XMLHTTP30",
    "XMLHTTP40",
    "XMLHTTP60",
    "ServerXMLHTTP",
    "ServerXMLHTTP30",
    "ServerXMLHTTP40",
    "ServerXMLHTTP60",
    "XMLSchemaCache",
    "XMLSchemaCache26",
    "XMLSchemaCache30",
    "XMLSchemaCache40",
    "XMLSchemaCache60",
    "XSLTemplate",
    "XSLTemplate26",
    "XSLTemplate30",
    "XSLTemplate40",
    "XSLTemplate60",
    "SAXXMLReader",
    "SAXXMLReader30",
    "SAXXMLReader40",
    "SAXXMLReader60",
    "MXXMLWriter",
    "MXXMLWriter30",
    "MXXMLWriter40",
    "MXXMLWriter60",
    "MXHTMLWriter",
    "MXHTMLWriter30",
    "MXHTMLWriter40",
    "MXHTMLWriter60",
    "SAXAttributes",
    "SAXAttributes30",
    "SAXAttributes40",
    "SAXAttributes60",
    "MXNamespaceManager",
    "MXNamespaceManager40",
    "MXNamespaceManager60",
    "IMXAttributes",
    "IMXNamespaceManager",
    "IMXNamespacePrefixes",
    "IMXReaderControl",
    "IMXSchemaDeclHandler",
    "IMXWriter",
    "IMXXMLFilter",
    "ISAXAttributes",
    "ISAXContentHandler",
    "ISAXDTDHandler",
    "ISAXDeclHandler",
    "ISAXEntityResolver",
    "ISAXErrorHandler",
    "ISAXLexicalHandler",
    "ISAXLocator",
    "ISAXXMLFilter",
    "ISAXXMLReader",
    "ISchema",
    "ISchemaAny",
    "ISchemaAttribute",
    "ISchemaAttributeGroup",
    "ISchemaComplexType",
    "ISchemaElement",
    "ISchemaIdentityConstraint",
    "ISchemaItem",
    "ISchemaItemCollection",
    "ISchemaModelGroup",
    "ISchemaNotation",
    "ISchemaParticle",
    "ISchemaStringCollection",
    "ISchemaType",
    "IServerXMLHTTPRequest",
    "IServerXMLHTTPRequest2",
    "IVBMXNamespaceManager",
    "IVBSAXAttributes",
    "IVBSAXContentHandler",
    "IVBSAXDTDHandler",
    "IVBSAXDeclHandler",
    "IVBSAXEntityResolver",
    "IVBSAXErrorHandler",
    "IVBSAXLexicalHandler",
    "IVBSAXLocator",
    "IVBSAXXMLFilter",
    "IVBSAXXMLReader",
    "IXMLDOMEntity",
    "IXMLDOMEntityReference",
    "IXMLDOMImplementation",
    "IXMLDOMNotation",
    "IXMLDOMParseErrorCollection",
    "IXMLDOMSchemaCollection",
    "IXMLDOMSchemaCollection2",
    "IXMLHTTPRequest",
    "IXMLHTTPRequest2",
    "IXMLHTTPRequest2Callback",
    "IXSLProcessor",
    "IXSLTemplate",
    "IXTLRuntime",
];
