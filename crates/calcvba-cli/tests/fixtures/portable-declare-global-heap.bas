Attribute VB_Name = "Probe"
Option Explicit
Private Declare PtrSafe Function GlobalAlloc Lib "kernel32" (ByVal wFlags As Long, ByVal dwBytes As LongPtr) As LongPtr
Private Declare PtrSafe Function GlobalLock Lib "kernel32" (ByVal hMem As LongPtr) As LongPtr
Private Declare PtrSafe Function GlobalUnlock Lib "kernel32" (ByVal hMem As LongPtr) As Long
Private Declare PtrSafe Function GlobalSize Lib "kernel32" (ByVal hMem As LongPtr) As LongPtr
Private Declare PtrSafe Function GlobalFree Lib "kernel32" (ByVal hMem As LongPtr) As LongPtr
Private Declare PtrSafe Sub CopyMemory Lib "kernel32" Alias "RtlMoveMemory" (ByVal dest As LongPtr, ByVal src As LongPtr, ByVal bytes As LongPtr)
Private Declare PtrSafe Function lstrlenW Lib "kernel32" (ByVal text As LongPtr) As Long
Private Const GMEM_MOVEABLE As Long = &H2
Private Const GHND As Long = &H42
Private Const GPTR As Long = &H40

Public Sub Main()
    Dim h As LongPtr, p As LongPtr, q As LongPtr, f As LongPtr
    Dim s As String, t As String, r As Long, e As Long
    ' The clipboard idiom's memory: a movable, zeroed object holding a string and its NUL.
    s = "Hello"
    h = GlobalAlloc(GHND, LenB(s) + 2)
    p = GlobalLock(h)
    CopyMemory p, StrPtr(s), LenB(s)
    Debug.Print (h <> 0) & "|" & (p <> 0) & "|" & (p <> h) & "|" & CLng(GlobalSize(h)) & "|" & lstrlenW(p)
    ' A second lock gives the same address; the object is unlocked when both are undone.
    q = GlobalLock(h)
    r = GlobalUnlock(h)
    Debug.Print (q = p) & "|" & r & "|";
    r = GlobalUnlock(h): e = Err.LastDllError
    Debug.Print r & "|" & e & "|";
    r = GlobalUnlock(h): e = Err.LastDllError
    Debug.Print r & "|" & e
    ' A fixed object is its own address and has no lock count.
    f = GlobalAlloc(GPTR, 8)
    p = GlobalLock(f)
    r = GlobalUnlock(f)
    Debug.Print (p = f) & "|" & r & "|" & CLng(GlobalSize(f)) & "|" & (GlobalFree(f) = 0)
    ' The text is read back through the address, and the object is freed.
    p = GlobalLock(h)
    t = String$(lstrlenW(p), vbNullChar)
    CopyMemory StrPtr(t), p, LenB(t)
    r = GlobalUnlock(h)
    Debug.Print t & "|" & r & "|" & (GlobalFree(h) = 0)
    ' A movable object of no bytes is discarded: it has a handle and no address.
    h = GlobalAlloc(GMEM_MOVEABLE, 0)
    p = GlobalLock(h): e = Err.LastDllError
    Debug.Print (h <> 0) & "|" & (p = 0) & "|" & e & "|" & CLng(GlobalSize(h)) & "|" & (GlobalFree(h) = 0)
End Sub
