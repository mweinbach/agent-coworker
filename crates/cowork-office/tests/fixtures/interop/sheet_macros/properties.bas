Sub E(what As String)
    If Err.Number <> 0 Then Debug.Print what & ": " & Err.Number & " " & Err.Description Else Debug.Print what & " is fine"
    Err.Clear
End Sub

Sub T_properties()
    On Error Resume Next
    Dim p, n As Long
    With ActiveWorkbook
        Debug.Print .BuiltinDocumentProperties("Title").Value, .BuiltinDocumentProperties.Count, .BuiltinDocumentProperties(1).Name, .BuiltinDocumentProperties("Author"), .CustomDocumentProperties.Count: E "read"
        .BuiltinDocumentProperties("Title").Value = "A title": .BuiltinDocumentProperties("Subject") = "About": .BuiltinDocumentProperties("Keywords").Value = "a, b": .BuiltinDocumentProperties("Comments").Value = "more": .BuiltinDocumentProperties("Category").Value = "c": .BuiltinDocumentProperties("Author").Value = "me": E "set"
        Debug.Print .BuiltinDocumentProperties("Title").Value, .Title, .BuiltinDocumentProperties("Author").Value: .BuiltinDocumentProperties("Company").Value = "x": E "company": Debug.Print .BuiltinDocumentProperties("Company").Value: E "read company": Debug.Print .BuiltinDocumentProperties("Unknown").Value: E "unknown": Debug.Print .BuiltinDocumentProperties("Creation Date").Value: E "created"
        .CustomDocumentProperties.Add "Client", False, msoPropertyTypeString, "Miller": .CustomDocumentProperties.Add Name:="Amount", LinkToContent:=False, Type:=msoPropertyTypeNumber, Value:=5: .CustomDocumentProperties.Add "Ok", False, msoPropertyTypeBoolean, True: .CustomDocumentProperties.Add "Half", False, msoPropertyTypeFloat, 0.5: E "add"
        Debug.Print .CustomDocumentProperties.Count, .CustomDocumentProperties("Client").Value, .CustomDocumentProperties("Amount").Value, .CustomDocumentProperties(3).Name, .CustomDocumentProperties("Amount").Type, .CustomDocumentProperties("Ok").Value, .CustomDocumentProperties("Client").LinkToContent
        For Each p In .CustomDocumentProperties: n = n + 1: Debug.Print p.Name, p.Value: Next: .CustomDocumentProperties("Client").Value = "Baker": Debug.Print .CustomDocumentProperties("Client"): .CustomDocumentProperties("Client").Delete: Debug.Print .CustomDocumentProperties.Count: E "deleted"
        .CustomDocumentProperties.Add "Amount", False, msoPropertyTypeNumber, 6: E "twice": .CustomDocumentProperties.Add "", False, msoPropertyTypeNumber, 6: E "no name": Debug.Print .CustomDocumentProperties("None").Value: E "none": .CustomDocumentProperties.Add "Linked", True, msoPropertyTypeString, , "x": E "linked": .CustomDocumentProperties("Amount").Nothing1 = 2: E "member"
        .CustomDocumentProperties.Add "When", False, msoPropertyTypeDate, #3/4/2026#: Debug.Print .CustomDocumentProperties("When").Value: E "date": .BuiltinDocumentProperties("Title").Delete: E "delete title": .CustomDocumentProperties("Amount").Value = Range("A1:B2"): E "array"
    End With
End Sub
