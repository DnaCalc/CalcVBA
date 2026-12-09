Option Explicit

Private Function Describe(ByVal n As MSXML2.IXMLDOMNode) As String
    Select Case n.nodeType
        Case NODE_ELEMENT: Describe = "element:" & n.nodeName
        Case MSXML2.NODE_TEXT: Describe = "text:" & n.nodeValue
        Case DOMNodeType.NODE_COMMENT: Describe = "comment:" & n.Text
        Case Else: Describe = n.nodeTypeString
    End Select
End Function

Public Sub Main()
    Dim doc As New MSXML2.DOMDocument60, root As IXMLDOMElement, item As MSXML2.IXMLDOMNode
    Dim comment As IXMLDOMComment, list As IXMLDOMNodeList, kind As MSXML2.tagDOMNodeType, out As String
    doc.async = False
    If Not doc.loadXML("<r id='7'><i>a</i><!--b--><i>c</i></r>") Then Debug.Print doc.parseError.reason
    Set root = doc.documentElement
    out = root.getAttribute("id") & "|" & doc.parseError & "|"
    For Each item In root.childNodes
        out = out & Describe(item) & ","
    Next item
    Set list = doc.selectNodes("//i")
    out = out & "|" & list.length & "|" & list(1).Text & "|" & Describe(list.item(0).firstChild)
    Set item = doc.createElement("j")
    item.Text = "d"
    root.appendChild item
    kind = item.nodeType
    out = out & "|" & (kind = NODE_ELEMENT) & "|" & root.lastChild.XML
    out = out & "|" & (TypeOf item Is IXMLDOMElement) & "|" & (TypeOf item Is MSXML2.IXMLDOMNode) _
        & "|" & (TypeOf item Is IXMLDOMText) & "|" & (TypeOf doc Is IXMLDOMNode)
    On Error Resume Next
    Set comment = item
    Debug.Print out & "|" & Err.Number
End Sub
