Option Explicit

Private mName As String
Private mUnits As Long
Public Price As Double

Public Event Changed(ByVal units As Long)

Private Sub Class_Initialize()
    mUnits = 1
End Sub

Public Property Get Name() As String
    Name = mName
End Property

Friend Property Let Name(ByVal value As String)
    mName = value
End Property

Public Property Get Units() As Long
    Units = mUnits
End Property

Public Property Let Units(ByVal value As Long)
    If value < 0 Then Err.Raise vbObjectError + 1, "Order", "Units must not be negative"
    mUnits = value
    RaiseEvent Changed(value)
End Property

Public Property Get Total() As Double
    Total = Me.Units * Price
End Property
