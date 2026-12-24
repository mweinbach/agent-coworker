' What a macro can do with these, and what it hears when it cannot.

Sub T_written()
Range("B2").AddComment
Range("B2").Comment.Visible = False
Range("B2").Comment.Text Text:="Max:" & Chr(10) & "Check this"
With Range("C3").AddComment("Old")
.Text "New ", 1, False
.Shape.TextFrame.AutoSize = True
.Shape.Width = 120
.Visible = True
End With
Range("D4").NoteText "By NoteText"
Range("E5").AddComment "Gone"
Dim c As Comment
For Each c In ActiveSheet.Comments
Debug.Print c.Parent.Address, c.Text, c.Author, c.Visible
Next
ActiveSheet.Comments(4).Delete
Debug.Print ActiveSheet.Comments.Count, Range("E5").Comment Is Nothing
Debug.Print Range("D4").NoteText(Start:=4, Length:=4), Range("D4").NoteText, Range("A1").NoteText
Debug.Print Range("B2").Comment.Next.Text, Range("C3").Comment.Previous.Text, Range("B2").Comment.Previous Is Nothing, Range("D4").Comment.Next Is Nothing
End Sub

Sub T_texts()
On Error Resume Next
Range("B2").AddComment "abcdef"
With Range("B2").Comment
Debug.Print 1; .Text
If Err.Number Then Debug.Print 1; Err.Number; Err.Description: Err.Clear
Debug.Print 2; .Text("XY", 3)
If Err.Number Then Debug.Print 2; Err.Number; Err.Description: Err.Clear
Debug.Print 3; .Text("XY", 3, True)
If Err.Number Then Debug.Print 3; Err.Number; Err.Description: Err.Clear
Debug.Print 4; .Text("Z", 99)
If Err.Number Then Debug.Print 4; Err.Number; Err.Description: Err.Clear
Debug.Print 5; .Text("Z", 99, True)
If Err.Number Then Debug.Print 5; Err.Number; Err.Description: Err.Clear
Debug.Print 6; .Text("Q", 0)
If Err.Number Then Debug.Print 6; Err.Number; Err.Description: Err.Clear
Debug.Print 7; .Text("Q", -5, True)
If Err.Number Then Debug.Print 7; Err.Number; Err.Description: Err.Clear
Debug.Print 8; .Text("all")
If Err.Number Then Debug.Print 8; Err.Number; Err.Description: Err.Clear
Debug.Print 9; .Text(12.5)
If Err.Number Then Debug.Print 9; Err.Number; Err.Description: Err.Clear
End With
Range("B2").NoteText "12345", 3
Debug.Print 10; Range("B2").NoteText
If Err.Number Then Debug.Print 10; Err.Number; Err.Description: Err.Clear
Range("B2").NoteText "12", 2, 1
Debug.Print 11; Range("B2").NoteText
If Err.Number Then Debug.Print 11; Err.Number; Err.Description: Err.Clear
Debug.Print 12; Range("B2").NoteText(, 3)
If Err.Number Then Debug.Print 12; Err.Number; Err.Description: Err.Clear
Debug.Print 13; Range("B2").NoteText(, 3, -2)
If Err.Number Then Debug.Print 13; Err.Number; Err.Description: Err.Clear
Debug.Print 14; Range("B2").NoteText(, 300)
If Err.Number Then Debug.Print 14; Err.Number; Err.Description: Err.Clear
Debug.Print 15; Range("B2").NoteText("")
If Err.Number Then Debug.Print 15; Err.Number; Err.Description: Err.Clear
Debug.Print 16; Range("B2").Comment.Text = ""
If Err.Number Then Debug.Print 16; Err.Number; Err.Description: Err.Clear
Range("C2").AddComment ChrW(228) & ChrW(&HD83C) & ChrW(&HDF4E) & "z"
Debug.Print 17; Range("C2").NoteText(, 2, 1) = ChrW(&HD83C)
If Err.Number Then Debug.Print 17; Err.Number; Err.Description: Err.Clear
Debug.Print 18; Len(Range("C2").NoteText)
If Err.Number Then Debug.Print 18; Err.Number; Err.Description: Err.Clear
Range("C2").Comment.Text String(40000, "x")
Debug.Print 19; Err.Number; Err.Description: Err.Clear
Range("C2").Comment.Text String(32767, "x")
Debug.Print 20; Err.Number; Err.Description: Err.Clear
Debug.Print 21; Len(Range("C2").Comment.Text)
If Err.Number Then Debug.Print 21; Err.Number; Err.Description: Err.Clear
End Sub

Sub T_refusals()
On Error Resume Next
Dim c As Object
Range("B2").AddComment "one"
Range("B2").AddComment "two"
Debug.Print 1; Err.Number; Err.Description: Err.Clear
Range("C2:C3").AddComment "two"
Debug.Print 2; Err.Number; Err.Description: Err.Clear
Range("C2,D3").AddComment "two"
Debug.Print 3; Err.Number; Err.Description: Err.Clear
Range("C2").AddCommentThreaded "two"
Debug.Print 4; Err.Number; Err.Description: Err.Clear
Range("C2").Comment.Text "x"
Debug.Print 5; Err.Number; Err.Description: Err.Clear
ActiveSheet.Comments(0).Delete
Debug.Print 6; Err.Number; Err.Description: Err.Clear
ActiveSheet.Comments(2).Delete
Debug.Print 7; Err.Number; Err.Description: Err.Clear
ActiveSheet.Comments.Nothing2
Debug.Print 8; Err.Number; Err.Description: Err.Clear
ActiveSheet.Comments = 3
Debug.Print 9; Err.Number; Err.Description: Err.Clear
Set c = Range("B2").Comment
c.Nothing2
Debug.Print 10; Err.Number; Err.Description: Err.Clear
c.Nothing2 = 1
Debug.Print 11; Err.Number; Err.Description: Err.Clear
c.Text = "by a value"
Debug.Print 12; Err.Number; Err.Description: Err.Clear
c.Author = "me"
Debug.Print 13; Err.Number; Err.Description: Err.Clear
c.Delete
c.Text "gone"
Debug.Print 14; Err.Number; Err.Description: Err.Clear
Debug.Print c.Parent.Address
Debug.Print 15; Err.Number; Err.Description: Err.Clear
Debug.Print c.Shape.Width
Debug.Print 16; Err.Number; Err.Description: Err.Clear
Debug.Print 17; Range("B2").CommentThreaded Is Nothing
If Err.Number Then Debug.Print 17; Err.Number; Err.Description: Err.Clear
Range("E8:F9").Merge
Range("E8:F9").AddComment "merged"
Debug.Print 18; Err.Number; Err.Description: Err.Clear
Debug.Print 19; ActiveSheet.Comments(1).Parent.Address
If Err.Number Then Debug.Print 19; Err.Number; Err.Description: Err.Clear
Debug.Print 20; ActiveSheet.Comments.Item(1).Text, ActiveSheet.CommentsThreaded.Count, TypeName(ActiveSheet.Comments), TypeName(ActiveSheet.Comments(1)), TypeName(ActiveSheet.CommentsThreaded)
If Err.Number Then Debug.Print 20; Err.Number; Err.Description: Err.Clear
End Sub

Sub T_clearing()
On Error Resume Next
Range("A1").AddComment "1"
Range("B2").AddComment "2"
Range("C3").AddComment "3"
Range("A1").ClearNotes
Debug.Print 1; ActiveSheet.Comments.Count
If Err.Number Then Debug.Print 1; Err.Number; Err.Description: Err.Clear
Range("B2:B3").ClearComments
Debug.Print 2; ActiveSheet.Comments.Count
If Err.Number Then Debug.Print 2; Err.Number; Err.Description: Err.Clear
Range("A1:C3").ClearComments
Debug.Print 3; ActiveSheet.Comments.Count
If Err.Number Then Debug.Print 3; Err.Number; Err.Description: Err.Clear
Range("A1").ClearComments
Range("A1").AddComment "again"
Range("A1").Clear
Debug.Print 4; ActiveSheet.Comments.Count
If Err.Number Then Debug.Print 4; Err.Number; Err.Description: Err.Clear
Range("A1").AddComment "last"
Debug.Print 5; Range("A1").Comment.Text
If Err.Number Then Debug.Print 5; Err.Number; Err.Description: Err.Clear
Rows(1).Insert
Debug.Print 6; ActiveSheet.Comments(1).Parent.Address
If Err.Number Then Debug.Print 6; Err.Number; Err.Description: Err.Clear
Range("A1").Value = 5
End Sub

Sub T_talks()
On Error Resume Next
Dim t As Object, r As Object
With Sheets("Talk")
Debug.Print 1; .Comments.Count, .CommentsThreaded.Count
If Err.Number Then Debug.Print 1; Err.Number; Err.Description: Err.Clear
For Each t In .CommentsThreaded
Debug.Print 2; t.Parent.Address, t.Text, t.Author.Name, t.Date, t.Resolved, t.Replies.Count, TypeName(t), TypeName(t.Author), TypeName(t.Replies)
If Err.Number Then Debug.Print 2; Err.Number; Err.Description: Err.Clear
Next
Set t = .Range("B2").CommentThreaded
Set r = t.Replies(1)
Debug.Print 3; r.Text, r.Author.Name, r.Date, TypeName(r), r.Parent.Text
If Err.Number Then Debug.Print 3; Err.Number; Err.Description: Err.Clear
For Each r In t.Replies
Debug.Print 4; r.Text
If Err.Number Then Debug.Print 4; Err.Number; Err.Description: Err.Clear
Next
Debug.Print 5; t.Next.Text, t.Previous Is Nothing, t.Next.Next Is Nothing
If Err.Number Then Debug.Print 5; Err.Number; Err.Description: Err.Clear
t.Replies(2).Text "x"
Debug.Print 6; Err.Number; Err.Description: Err.Clear
t.Replies(0).Text "x"
Debug.Print 7; Err.Number; Err.Description: Err.Clear
t.AddReply "x"
Debug.Print 8; Err.Number; Err.Description: Err.Clear
t.Text "x"
Debug.Print 9; Err.Number; Err.Description: Err.Clear
r.Delete
Debug.Print 10; Err.Number; Err.Description: Err.Clear
t.Nothing2
Debug.Print 11; Err.Number; Err.Description: Err.Clear
t.Author.Nothing2
Debug.Print 12; Err.Number; Err.Description: Err.Clear
Debug.Print 13; t.Author.ProviderID
If Err.Number Then Debug.Print 13; Err.Number; Err.Description: Err.Clear
Debug.Print 14; t.Author.UserID
If Err.Number Then Debug.Print 14; Err.Number; Err.Description: Err.Clear
t.Resolved = True
Debug.Print 15; Err.Number; Err.Description: Err.Clear
t.Replies.Nothing2
Debug.Print 16; Err.Number; Err.Description: Err.Clear
.Range("B2").Comment.Text "x"
Debug.Print 17; Err.Number; Err.Description: Err.Clear
.Range("B2").AddComment "x"
Debug.Print 18; Err.Number; Err.Description: Err.Clear
.Range("B2").NoteText "x"
Debug.Print 19; Err.Number; Err.Description: Err.Clear
.Range("B2").Comment.Visible = True
Debug.Print 20; Err.Number; Err.Description: Err.Clear
.Range("B2").Comment.Shape.Width = 50
Debug.Print 21; Err.Number; Err.Description: Err.Clear
Debug.Print 22; .Range("B2").Comment.Text, .Range("B2").Comment.Author
If Err.Number Then Debug.Print 22; Err.Number; Err.Description: Err.Clear
Debug.Print 23; .Range("D4").CommentThreaded Is Nothing, .Range("D4").Comment.Author, .Range("D4").Comment.Text, .Range("D4").Comment.Visible, .Range("D4").Comment.Shape.Width, .Range("D4").Comment.Shape.Height
If Err.Number Then Debug.Print 23; Err.Number; Err.Description: Err.Clear
.Range("D4").Comment.Text " more", 12
Debug.Print 24; .Range("D4").Comment.Text
If Err.Number Then Debug.Print 24; Err.Number; Err.Description: Err.Clear
t.Delete
Debug.Print 25; Err.Number; Err.Description: Err.Clear
Debug.Print 26; .Comments.Count, .CommentsThreaded.Count
If Err.Number Then Debug.Print 26; Err.Number; Err.Description: Err.Clear
.Range("B2").AddComment "new"
Debug.Print 27; Err.Number; Err.Description: Err.Clear
Debug.Print t.Text
Debug.Print 28; Err.Number; Err.Description: Err.Clear
End With
End Sub

Sub T_boxes()
On Error Resume Next
Dim s As Object
Range("B2").AddComment "Some text for a box"
Set s = Range("B2").Comment.Shape
Debug.Print 1; TypeName(s), s.Name, s.Type, s.Left, s.Top, s.Width, s.Height, s.Visible
If Err.Number Then Debug.Print 1; Err.Number; Err.Description: Err.Clear
s.Width = 200
s.Height = 50.5
Debug.Print 2; s.Width, s.Height
If Err.Number Then Debug.Print 2; Err.Number; Err.Description: Err.Clear
s.ScaleWidth 1.5, msoFalse, msoScaleFromTopLeft
s.ScaleHeight 2, msoFalse
Debug.Print 3; s.Width, s.Height
If Err.Number Then Debug.Print 3; Err.Number; Err.Description: Err.Clear
s.Width = -1
Debug.Print 4; Err.Number; Err.Description: Err.Clear
s.Width = 100000
Debug.Print 5; Err.Number; Err.Description: Err.Clear
s.TextFrame.Characters.Text = "Other text"
Debug.Print 6; s.TextFrame.Characters.Text, s.TextFrame.Characters.Count, s.TextFrame.Characters(1, 5).Text
If Err.Number Then Debug.Print 6; Err.Number; Err.Description: Err.Clear
s.TextFrame.Characters(1, 5).Text = "Their"
Debug.Print 7; Range("B2").Comment.Text
If Err.Number Then Debug.Print 7; Err.Number; Err.Description: Err.Clear
s.TextFrame.Characters(7).Insert "new "
Debug.Print 8; Range("B2").Comment.Text
If Err.Number Then Debug.Print 8; Err.Number; Err.Description: Err.Clear
s.TextFrame.Characters(1, 5).Font.Bold = True
s.TextFrame.Characters.Font.Name = "Tahoma"
s.TextFrame.Characters.Font.Size = 9
Debug.Print 9; s.TextFrame.Characters.Font.Name, s.TextFrame.Characters.Font.Size, s.TextFrame.Characters.Font.Bold
If Err.Number Then Debug.Print 9; Err.Number; Err.Description: Err.Clear
s.TextFrame.AutoSize = True
Debug.Print 10; s.Width > 10, s.Height > 5
If Err.Number Then Debug.Print 10; Err.Number; Err.Description: Err.Clear
s.Fill.ForeColor.RGB = vbYellow
s.Fill.Transparency = 0.5
s.Line.Visible = False
s.Line.ForeColor.RGB = 5
s.Shadow.Visible = msoFalse
s.AutoShapeType = msoShapeRoundedRectangle
s.Left = 5
s.Top = 7
s.Placement = xlMove
s.Nothing2
Debug.Print 11; Err.Number; Err.Description: Err.Clear
s.Nothing2 = 5
Debug.Print 12; Err.Number; Err.Description: Err.Clear
s.TextFrame.Nothing2
Debug.Print 13; Err.Number; Err.Description: Err.Clear
s.TextFrame.Nothing2 = 4
Debug.Print 14; Err.Number; Err.Description: Err.Clear
s.TextFrame.Characters.Nothing2
Debug.Print 15; Err.Number; Err.Description: Err.Clear
s.TextFrame.Characters.Font.Nothing2
Debug.Print 16; Err.Number; Err.Description: Err.Clear
s.Delete
Debug.Print 17; Err.Number; Err.Description: Err.Clear
Debug.Print 18; ActiveSheet.Comments.Count
If Err.Number Then Debug.Print 18; Err.Number; Err.Description: Err.Clear
End Sub

Sub T_frames()
On Error Resume Next
Dim s As Object
Range("B2").AddComment "Line one" & vbLf & "Line two"
Set s = Range("B2").Comment.Shape
Debug.Print 1; TypeName(s.TextFrame), TypeName(s.TextFrame2), TypeName(s.TextFrame2.TextRange), TypeName(s.TextFrame.Characters), TypeName(s.TextFrame2.TextRange.Font), TypeName(s.Fill), TypeName(s.Line)
If Err.Number Then Debug.Print 1; Err.Number; Err.Description: Err.Clear
s.TextFrame2.TextRange.Text = "By range"
Debug.Print 2; s.TextFrame2.TextRange.Text, Range("B2").Comment.Text, s.TextFrame2.HasText
If Err.Number Then Debug.Print 2; Err.Number; Err.Description: Err.Clear
s.TextFrame2.TextRange.Font.Size = 12
s.TextFrame2.TextRange.Font.Fill.ForeColor.RGB = vbRed
s.TextFrame2.TextRange.ParagraphFormat.Alignment = msoAlignCenter
s.TextFrame2.TextRange.Characters(1, 2).Font.Bold = msoTrue
s.TextFrame2.AutoSize = msoAutoSizeShapeToFitText
s.TextFrame2.WordWrap = msoTrue
s.TextFrame.HorizontalAlignment = xlCenter
s.TextFrame.MarginLeft = 3
s.OLEFormat.Object.Font.Size = 8
s.DrawingObject.Font.Size = 8
s.Select
s.IncrementLeft 5
s.LockAspectRatio = msoFalse
Debug.Print 3; s.TopLeftCell.Address
If Err.Number Then Debug.Print 3; Err.Number; Err.Description: Err.Clear
Debug.Print 4; s.BottomRightCell.Address
If Err.Number Then Debug.Print 4; Err.Number; Err.Description: Err.Clear
Debug.Print 5; s.Parent.Name
If Err.Number Then Debug.Print 5; Err.Number; Err.Description: Err.Clear
Debug.Print 6; s.ID
If Err.Number Then Debug.Print 6; Err.Number; Err.Description: Err.Clear
Debug.Print 7; s.AlternativeText
If Err.Number Then Debug.Print 7; Err.Number; Err.Description: Err.Clear
Range("B2").Comment.Visible = True
Debug.Print 8; s.Visible
If Err.Number Then Debug.Print 8; Err.Number; Err.Description: Err.Clear
s.Visible = msoFalse
Debug.Print 9; Range("B2").Comment.Visible
If Err.Number Then Debug.Print 9; Err.Number; Err.Description: Err.Clear
End Sub

Sub T_sizes()
Dim i As Long
Range("A1").AddComment "Short"
Range("A2").AddComment String(300, "w")
Range("A3").AddComment "a" & vbLf & "b" & vbLf & vbLf & "c" & vbCrLf & "d"
Range("A4").AddComment ""
For i = 1 To 4
Cells(i, 1).Comment.Shape.TextFrame.AutoSize = True
Debug.Print Cells(i, 1).Comment.Shape.Width, Cells(i, 1).Comment.Shape.Height
Next
End Sub
