Option Explicit

Private mOrders As Collection

Private Sub Class_Initialize()
    Set mOrders = New Collection
End Sub

Private Sub Class_Terminate()
    Debug.Print "closed with"; mOrders.Count
End Sub

Public Function Add(ByVal name As String) As Order
    Dim order As New Order
    order.Name = name
    mOrders.Add order, name
    Set Add = order
End Function

Public Property Get Item(ByVal key As Variant) As Order
Attribute Item.VB_UserMemId = 0
    Set Item = mOrders(key)
End Property

Public Property Get Count() As Long
    Count = mOrders.Count
End Property

Public Property Get Total() As Double
    Dim order As Order
    For Each order In mOrders
        Total = Total + order.Total
    Next order
End Property

Public Property Get Largest() As Order
    Dim order As Order
    For Each order In mOrders
        If Largest Is Nothing Then
            Set Largest = order
        ElseIf order.Total > Largest.Total Then
            Set Largest = order
        End If
    Next
End Property
