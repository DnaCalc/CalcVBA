Option Explicit
' dc-8svfs.7 (fb1): the global heap as Excel VBA sees it through GlobalAlloc, GlobalLock,
' GlobalUnlock, GlobalSize and GlobalFree. It allocates a few small memory objects and frees
' each of them; it touches no file, no setting and not the clipboard. No handle is used after
' it is freed and no handle is made up.
Private Declare PtrSafe Function GlobalAlloc Lib "kernel32" (ByVal wFlags As Long, ByVal dwBytes As LongPtr) As LongPtr
Private Declare PtrSafe Function GlobalLock Lib "kernel32" (ByVal hMem As LongPtr) As LongPtr
Private Declare PtrSafe Function GlobalUnlock Lib "kernel32" (ByVal hMem As LongPtr) As Long
Private Declare PtrSafe Function GlobalSize Lib "kernel32" (ByVal hMem As LongPtr) As LongPtr
Private Declare PtrSafe Function GlobalFree Lib "kernel32" (ByVal hMem As LongPtr) As LongPtr
Private Declare PtrSafe Sub CopyMemory Lib "kernel32" Alias "RtlMoveMemory" (ByVal dest As LongPtr, ByVal src As LongPtr, ByVal bytes As LongPtr)
Private Declare PtrSafe Function lstrlenW Lib "kernel32" (ByVal text As LongPtr) As Long
Private Declare PtrSafe Sub SetLastError Lib "kernel32" (ByVal code As Long)

' One byte of an object, as two hexadecimal digits.
Private Function ByteAt(ByVal address As LongPtr, ByVal offset As Long) As String
    Dim b As Byte
    CopyMemory VarPtr(b), address + offset, 1
    ByteAt = Right$("0" & Hex$(b), 2)
End Function

' GlobalAlloc with these flags: whether it gave a handle and LastDllError, and for a handle
' whether it is its own address; or E and the error number.
Private Function TryAlloc(ByVal flags As Long, ByVal bytes As LongPtr) As String
    Dim h As LongPtr, e As Long, r As Long
    On Error GoTo failed
    SetLastError 5
    h = GlobalAlloc(flags, bytes): e = Err.LastDllError
    TryAlloc = (h <> 0) & ":" & e
    If h <> 0 Then
        TryAlloc = TryAlloc & ":" & (GlobalLock(h) = h)
        r = GlobalUnlock(h)
        h = GlobalFree(h)
    End If
    Exit Function
failed:
    TryAlloc = "E" & Err.Number
End Function

Public Function Main() As String
    Dim out As String, h As LongPtr, p As LongPtr, q As LongPtr, r As Long, e As Long, n As Long
    Dim s As String, t As String, sizes As Variant, i As Long
    out = "heap1"
    ' GHND: handle and address, its size, zeroed bytes, the string stored and read back.
    s = "Hello"
    SetLastError 5
    h = GlobalAlloc(&H42, LenB(s) + 2): e = Err.LastDllError
    out = out & ",alloc=" & (h <> 0) & ":" & e
    SetLastError 5
    n = CLng(GlobalSize(h)): e = Err.LastDllError
    out = out & ",size=" & n & ":" & e
    SetLastError 5
    p = GlobalLock(h): e = Err.LastDllError
    out = out & ",lock=" & (p <> 0) & ":" & (p <> h) & ":" & e & ":" & ByteAt(p, 0) & ByteAt(p, 11)
    CopyMemory p, StrPtr(s), LenB(s)
    out = out & ",text=" & lstrlenW(p)
    q = GlobalLock(h)
    out = out & ",lockAgain=" & (q = p)
    SetLastError 5
    r = GlobalUnlock(h): e = Err.LastDllError
    out = out & ",unlockOne=" & r & ":" & e
    SetLastError 5
    r = GlobalUnlock(h): e = Err.LastDllError
    out = out & ",unlockLast=" & r & ":" & e
    SetLastError 5
    r = GlobalUnlock(h): e = Err.LastDllError
    out = out & ",unlockNone=" & r & ":" & e
    p = GlobalLock(h)
    t = String$(lstrlenW(p), vbNullChar)
    CopyMemory StrPtr(t), p, LenB(t)
    r = GlobalUnlock(h)
    out = out & ",readBack=" & t & ":" & r
    SetLastError 5
    q = GlobalFree(h): e = Err.LastDllError
    out = out & ",free=" & (q = 0) & ":" & e
    ' GPTR: a fixed object is its own address; unlocking it.
    h = GlobalAlloc(&H40, 8)
    p = GlobalLock(h)
    SetLastError 5
    r = GlobalUnlock(h): e = Err.LastDllError
    out = out & ",fixed=" & (p = h) & ":" & r & ":" & e & ":" & CLng(GlobalSize(h))
    SetLastError 5
    r = GlobalUnlock(h): e = Err.LastDllError
    out = out & ":" & r & ":" & e & ":" & (GlobalFree(h) = 0)
    ' The size GlobalSize reports for sizes asked for, fixed and movable.
    sizes = Array(0, 1, 2, 7, 8, 9, 15, 16, 17, 31, 100, 1000, 4096, 65537)
    out = out & ",fixedSizes="
    For i = LBound(sizes) To UBound(sizes)
        h = GlobalAlloc(&H40, sizes(i))
        out = out & CLng(GlobalSize(h)) & IIf(h <> 0, "", "!") & "/"
        If h <> 0 Then h = GlobalFree(h)
    Next
    out = out & ",movableSizes="
    For i = LBound(sizes) To UBound(sizes)
        h = GlobalAlloc(&H42, sizes(i))
        out = out & CLng(GlobalSize(h)) & IIf(h <> 0, "", "!") & "/"
        If h <> 0 Then h = GlobalFree(h)
    Next
    ' A movable object of no bytes: its handle, its lock, its size.
    h = GlobalAlloc(&H2, 0)
    SetLastError 5
    p = GlobalLock(h): e = Err.LastDllError
    out = out & ",discarded=" & (h <> 0) & ":" & (p = 0) & ":" & e
    SetLastError 5
    n = CLng(GlobalSize(h)): e = Err.LastDllError
    out = out & ":" & n & ":" & e
    If p <> 0 Then r = GlobalUnlock(h)
    If h <> 0 Then out = out & ":" & (GlobalFree(h) = 0)
    ' A fixed object of no bytes.
    h = GlobalAlloc(0, 0)
    out = out & ",fixedEmpty=" & (h <> 0)
    If h <> 0 Then out = out & ":" & (GlobalLock(h) = h) & ":" & (GlobalFree(h) = 0)
    ' Flags: GMEM_FIXED without zeroing, an ignored 16-bit flag alone and with GMEM_MOVEABLE,
    ' and two flags the reference does not define.
    For i = 0 To 4
        n = Choose(i + 1, &H0, &H2000, &H2002, &H1, &H8000&)
        out = out & ",flags" & Hex$(n) & "=" & TryAlloc(n, 4)
    Next
    ' More bytes than there are.
    out = out & ",huge=" & TryAlloc(&H40, CLngPtr(2) ^ 46)
    Main = out
End Function
