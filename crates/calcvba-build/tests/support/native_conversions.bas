Attribute VB_Name = "Code"
Private Sub T(ByVal v As Variant, ByVal what As String)
    Dim i As Integer, n As Long, b As Byte, d As Double, s As Single, c As Currency, t As Date, f As Boolean, q As LongLong, x As String
    On Error Resume Next
    i = v: Debug.Print what; " Integer "; i; Err.Number: Err.Clear
    n = v: Debug.Print what; " Long "; n; Err.Number: Err.Clear
    b = v: Debug.Print what; " Byte "; b; Err.Number: Err.Clear
    d = v: Debug.Print what; " Double "; d; Err.Number: Err.Clear
    s = v: Debug.Print what; " Single "; s; Err.Number: Err.Clear
    c = v: Debug.Print what; " Currency "; c; Err.Number: Err.Clear
    t = v: Debug.Print what; " Date "; CDbl(t); Err.Number: Err.Clear
    f = v: Debug.Print what; " Boolean "; f; Err.Number: Err.Clear
    q = v: Debug.Print what; " LongLong "; q; Err.Number: Err.Clear
    x = v: Debug.Print what; " String "; x; Err.Number: Err.Clear
End Sub
Public Sub Main()
    Dim p
    For Each p In Array("12", " 12 ", "12.5", "13.5", "-1", "1e3", "1d3", "&H10", "&O17", "&HFFFF", "1,234", "$5", "(5)", "5%", "", "x", "True", "#TRUE#", "false", "2/3/2020", "10:30", "300", "70000", "1e300", "1e400", "12abc", "0.1")
        T p, "'" & p & "'"
    Next
    T 2.5, "2.5": T 3.5, "3.5": T 0.1, "0.1": T 1E+300, "1E300": T True, "True": T CByte(7), "byte7": T CCur(1.23455), "cur"
    T CDec("1.5"), "dec": T #2/3/2020 10:30:00 AM#, "date": T Empty, "Empty": T Null, "Null": T CVErr(5), "err": T 99999, "99999": T CSng(0.1), "sng": T 1.5E-20, "small"
End Sub
