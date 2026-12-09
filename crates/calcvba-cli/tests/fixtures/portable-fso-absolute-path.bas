Sub Main()
    Dim fso As Object
    Dim out As String
    Set fso = CreateObject("Scripting.FileSystemObject")
    fso.CreateFolder "C:\Data\Reports"
    ChDrive "C"
    ChDir "C:\Data\Reports"
    ' The VBA reference's GetAbsolutePathName table, with C:\Data\Reports current.
    out = fso.GetAbsolutePathName("C:")
    out = out & "|" & fso.GetAbsolutePathName("C:..")
    out = out & "|" & fso.GetAbsolutePathName("C:\\\")
    out = out & "|" & fso.GetAbsolutePathName("C:*.*\may97")
    out = out & "|" & fso.GetAbsolutePathName("region1")
    out = out & "|" & fso.GetAbsolutePathName("C:\..\..\Data")
    out = out & "|" & fso.GetAbsolutePathName("\Data\.\x\..\y\")
    ChDir "C:\"
    fso.DeleteFolder "C:\Data\Reports"
    Debug.Print out
End Sub
