Private doc As Object

Private Function Load(ByVal progId As String, ByVal xml As String) As Object
    Set doc = CreateObject(progId)
    doc.async = False
    If Not doc.loadXML(xml) Then Debug.Print "load failed: " & doc.parseError.reason
    Set Load = doc
End Function

Private Function Names(ByVal list As Object) As String
    Dim n As Object
    For Each n In list
        Names = Names & n.nodeName & "=" & n.Text & ";"
    Next
End Function

Private Function Orphan() As Object
    Dim d As Object
    Set d = CreateObject("MSXML2.DOMDocument.6.0")
    d.loadXML "<top><kid/></top>"
    Set Orphan = d.documentElement.firstChild
End Function

Sub Main()
    Dim d As Object, n As Object, m As Object, i As Long, s As String
    ' Namespaces.
    Set d = Load("MSXML2.DOMDocument.6.0", "<r xmlns='u' xmlns:p='v'><a>1</a><p:a>2</p:a></r>")
    Debug.Print d.selectNodes("//a").Length & "";
    d.setProperty "SelectionNamespaces", "xmlns:x='u' xmlns:y='v'"
    Debug.Print "|" & Names(d.selectNodes("//x:a | //y:a")) & "|" & d.documentElement.namespaceURI
    Set n = d.selectSingleNode("//y:a")
    Debug.Print n.prefix & "|" & n.baseName & "|" & n.xml
    d.documentElement.appendChild d.createElement("b")
    d.documentElement.appendChild d.createNode(1, "c", "u")
    Debug.Print d.documentElement.xml
    ' XPath.
    Set d = Load("MSXML2.DOMDocument.6.0", "<r><i k='1'>x</i><i k='2'>y</i><j><i k='3'>z</i></j><i/></r>")
    Debug.Print Names(d.selectNodes("//i[@k>1]")) & "|" & Names(d.selectNodes("/r/i[last()]/preceding-sibling::i[1]")) _
        & "|" & Names(d.selectNodes("//i[contains(., 'x') or @k='3']")) & "|" & Names(d.selectNodes("//i[1]")) _
        & "|" & Names(d.selectNodes("(//i)[2]")) & "|" & Names(d.selectNodes("//i[position()=2]/@k")) _
        & "|" & Names(d.selectNodes("//text()[not(parent::i/@k='1')]")) & "|" & Names(d.selectNodes("//j/ancestor-or-self::*"))
    Debug.Print d.selectNodes("//i[not(@k)]").Length & "|" & d.selectNodes("/r/i[count(../j)=1][2]").Item(0).Text _
        & "|" & d.documentElement.selectNodes("./j//i").Length
    ' XSLPattern until SelectionLanguage says otherwise.
    Set d = Load("MSXML2.DOMDocument", "<r><i>x</i><i>y</i><i>z</i></r>")
    Debug.Print Names(d.selectNodes("/r/i[0]")) & Names(d.selectNodes("/r/i[end()]")) & Names(d.selectNodes("/r/i[-2]")) _
        & Names(d.selectNodes("/r/i[. $eq$ 'x' $or$ . = 'y']"));
    d.setProperty "SelectionLanguage", "XPath"
    Debug.Print "|" & Names(d.selectNodes("/r/i[1]"))
    ' Default members.
    Debug.Print d.documentElement.childNodes(1).Text & "|" & d.getElementsByTagName("i")(2).Text & "|" & (d.parseError = 0)
    Set n = Load("Microsoft.XMLDOM", "<r a='1' b='2'/>").documentElement
    Debug.Print n.Attributes(1).Name & n.Attributes.getNamedItem("a").Value & "|" & TypeName(n.ownerDocument)
    ' A node keeps its document, also when the document has loaded something else.
    Set n = Orphan()
    Debug.Print n.parentNode.nodeName & "|" & n.ownerDocument.documentElement.nodeName
    Set d = Load("MSXML2.DOMDocument.6.0", "<old><kid/></old>")
    Set n = d.documentElement
    d.loadXML "<new/>"
    Debug.Print n.xml & "|" & (n.parentNode Is Nothing) & "|" & d.xml;
    ' Into another document: the node itself moves, with what is in it.
    Set m = n.firstChild
    d.documentElement.appendChild n
    Debug.Print d.documentElement.xml & "|" & (m.ownerDocument Is d)
    Set d = CreateObject("MSXML2.DOMDocument.6.0")
    d.appendChild n
    Debug.Print d.xml & doc.xml & (m.ownerDocument Is d) & "|" & (n Is d.documentElement) & "|" & (m Is n.firstChild)
    ' childNodes follows the tree.
    Set m = n.childNodes
    n.appendChild d.createElement("two")
    Debug.Print m.Length & "|" & m(1).nodeName
    ' A save to a stream, and what an error says.
    Set n = CreateObject("ADODB.Stream")
    n.Type = 1
    n.Open
    d.Save n
    Debug.Print n.Size & "";
    n.Position = 0
    d.Load n
    Debug.Print "|" & d.documentElement.nodeName & "|" & d.documentElement.childNodes.Length
    On Error Resume Next
    d.appendChild d.createElement("more")
    Debug.Print Err.Number & "|" & (Right$(Err.Description, 2) = vbCrLf)
    Err.Clear
    Debug.Print d.loadXML("<a b='<'/>") & "|" & (d.documentElement Is Nothing);
    i = d.parseError.errorCode
    Debug.Print "|" & Err.Number
End Sub
