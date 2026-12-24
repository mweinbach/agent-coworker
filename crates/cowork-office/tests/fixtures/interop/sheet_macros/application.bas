Sub E(what As String)
    If Err.Number <> 0 Then Debug.Print what & ": " & Err.Number & " " & Err.Description Else Debug.Print what & " is fine"
    Err.Clear
End Sub

Dim Seen As String

Function Twice(x)
    Twice = x * 2
End Function

Sub Add(a, Optional b = 5)
    Seen = Seen & a & "," & b & ";"
End Sub

Sub T_settings()
    With Application
        Debug.Print .Name, .Version, .ScreenUpdating, .DisplayAlerts, .EnableEvents, .Calculation = xlCalculationAutomatic, .StatusBar, .Cursor = xlDefault
        .ScreenUpdating = False: .DisplayAlerts = False: .EnableEvents = False: .Calculation = xlCalculationManual: .StatusBar = "Working": .Cursor = xlWait
        Debug.Print .ScreenUpdating, .DisplayAlerts, .EnableEvents, .Calculation, .StatusBar, .Cursor
        .StatusBar = False: Debug.Print .StatusBar: .Calculation = xlCalculationAutomatic
        Debug.Print .International(xlDecimalSeparator), .International(xlListSeparator), .International(xlDateOrder), .International(xl24HourClock), .International(xlCountryCode), .International(xlCurrencyCode)
    End With
End Sub

Sub T_more_settings()
    On Error Resume Next
    Dim n
    Debug.Print Application.ThisCell Is Nothing: E "this cell": Debug.Print Application.UserName: E "user"
    Debug.Print Application.OperatingSystem: E "system": Debug.Print Application.PathSeparator: E "separator": Debug.Print Application.DecimalSeparator, Application.ThousandsSeparator, Application.UseSystemSeparators: E "separators"
    Debug.Print Application.Path, Application.DefaultFilePath: E "path": Debug.Print Application.Build, Application.Hwnd, Application.Visible, Application.Ready, Application.Interactive: E "build"
    Debug.Print Application.StandardFont, Application.StandardFontSize, Application.SheetsInNewWorkbook, Application.ReferenceStyle: E "standard": Debug.Print Application.Caller: E "caller"
    Debug.Print Application.WindowState, Application.Width > 0, Application.Height > 0, Application.Caption: E "window": Debug.Print Application.MaxChange, Application.MaxIterations, Application.Iteration: E "iterations"
    Debug.Print Application.CalculationState, Application.CalculateBeforeSave, Application.CopyObjectsWithCells, Application.DisplayFormulaBar, Application.DisplayStatusBar, Application.EnableCancelKey: E "more"
    Application.DisplayFullScreen = True: E "full": Application.WindowState = xlMaximized: E "state": Application.Caption = "x": E "caption": Application.PrintCommunication = False: E "print"
    Application.Nothing1 = 5: E "member": Debug.Print Application.Nothing2: E "read": Application.EnableEvents = Range("A1"): E "object": Application.StatusBar = String(300, "x"): E "long bar"
    Debug.Print TypeName(Application.WorksheetFunction), TypeName(Application.ActiveWindow), TypeName(Application.Workbooks), TypeName(Application.ThisWorkbook), Application.Parent.Name
End Sub

Sub T_run()
    Debug.Print Application.Run("Twice", 21), Application.Run("Module1.Twice", 2): Application.Run "Add", 1: Application.Run "Test.xlsm!Add", 1, 2: Application.Run "'Test.xlsm'!Module1.Add", 7: Debug.Print Seen
    On Error Resume Next
    Application.Run "Nothing1": E "unknown": Application.Run "Other.xlsm!Add", 1: E "other file": Application.Run "Add": E "too few": Application.Run "Add", 1, 2, 3: E "too many": Application.Run: E "no name"
End Sub

Sub T_goto()
    Application.Goto Range("C5"): Debug.Print Selection.Address: Application.Goto "R3C4": Debug.Print Selection.Address: Application.Goto Worksheets("Other").Range("B2"), True: Debug.Print ActiveSheet.Name, Selection.Address, ActiveWindow.ScrollRow
    Application.Goto "Prices": Debug.Print ActiveSheet.Name, Selection.Address: Application.Goto Reference:="Other!R2C2:R3C3": Debug.Print ActiveSheet.Name, Selection.Address
    On Error Resume Next
    Application.Goto "x y": E "wrong": Application.Goto: E "nothing": Application.Goto Worksheets: E "object"
End Sub

Sub T_convert()
    Debug.Print Application.ConvertFormula("=A1+$B$2", xlA1, xlR1C1), Application.ConvertFormula("=R[1]C+R1C1", xlR1C1, xlA1, , Range("C3")), Application.ConvertFormula("=SUM(R1:R2)", xlR1C1, xlA1)
    Debug.Print Application.ConvertFormula("=A1", xlA1, xlR1C1, , Range("B5"))
    On Error Resume Next
    Debug.Print Application.ConvertFormula("=A1", xlA1, xlA1, xlAbsolute): E "absolute": Debug.Print Application.ConvertFormula("no formula", xlA1, xlR1C1): E "text"
End Sub

Sub T_input()
    Debug.Print Application.InputBox("Text?", "Title", "x"), Application.InputBox("Number?", Default:=5, Type:=1), TypeName(Application.InputBox("Number?", Default:=5, Type:=1)), Application.InputBox("Truth?", Default:=True, Type:=4)
    Debug.Print Application.InputBox("Range?", Default:="$B$2:$C$3", Type:=8).Address, Application.InputBox("Range?", Default:=Range("A1:B2"), Type:=8).Address, Application.InputBox("Formula?", Default:="=A1+1", Type:=0)
    MsgBox "Hello": Debug.Print MsgBox("Sure?", vbYesNo + vbDefaultButton2), InputBox("Name?", , "me")
End Sub

Sub T_calls()
    On Error Resume Next
    Application.Calculate: Application.CalculateFull: Application.CalculateFullRebuild: E "calculate": Application.Volatile: E "volatile": Application.CheckAbort: E "abort": Application.Undo: E "undo": Application.Repeat: E "repeat"
    Debug.Print Application.Evaluate("SUM(C2:C5)"), Application.Evaluate("Prices").Address, IsError(Application.Evaluate("1/0")): E "evaluate": Debug.Print Application.Evaluate("1+"): E "wrong formula"
    Debug.Print Application.Wait(Now): E "wait": Application.SendKeys "x": E "keys": Application.Quit: E "quit": Debug.Print Application.GetOpenFilename: E "open": Debug.Print Application.GetSaveAsFilename: E "save": Debug.Print Application.FileDialog(1).Show: E "dialog"
    Application.Dialogs(1).Show: E "dialogs": Debug.Print Application.CommandBars(1).Name: E "bars": Debug.Print Application.VBE.Version: E "vbe": Application.ExecuteExcel4Macro "x": E "xlm": Debug.Print Application.AddIns.Count: E "addins": Debug.Print Application.COMAddIns.Count: E "com"
    Application.Speech.Speak "x": E "speech": Debug.Print Application.RecentFiles.Count: E "recent": Application.DDEInitiate "a", "b": E "dde": Application.RegisterXLL "x": E "xll": Debug.Print Application.Intersect(Range("A1:B2"), Range("B2")).Address, Application.Union(Range("A1"), Range("C1")).Address
    Debug.Print Application.CentimetersToPoints(1), Application.InchesToPoints(1): E "points": Debug.Print Application.Max(1, 5, 3), Application.WorksheetFunction.Sum(1, 2), Application.Sum(Range("C2:C5")): E "functions": Debug.Print Application.ActivePrinter: E "printer"
    Application.OnTime Now, "": E "on time": Application.OnKey "^q", "Add": E "on key": Application.MacroOptions "Add": E "options": Application.OnUndo "x", "Add": E "on undo": Application.OnRepeat "x", "Add": E "on repeat": Debug.Print Application.Workbooks.Count
End Sub

Sub T_workbook()
    On Error Resume Next
    With ActiveWorkbook
        Debug.Print .Name, .FullName, .Path, .Saved, .ReadOnly, .Date1904, .HasVBProject, .FileFormat, .ProtectStructure, .ProtectWindows, .CodeName, .MultiUserEditing, .HasPassword: E "read"
        Debug.Print .ActiveSheet.Name, .Sheets.Count, .Worksheets(2).Name, .Names.Count, ThisWorkbook Is ActiveWorkbook, .Application.Name, .Parent.Name, .Charts.Count, .Windows.Count: E "parts"
        .Save: E "save": .Saved = True: E "saved": .SaveAs "x.xlsx": E "save as": .SaveCopyAs "x": E "copy as": .Close: E "close": .Close False: E "close without": .PrintOut: E "print": .SendMail "x": E "mail": .FollowHyperlink "https://example.com": E "link"
        .RefreshAll2: E "member": .Date1904 = True: E "date": .ExportAsFixedFormat 0, "x": E "export": .Activate: E "activate": .BreakLink "x", 1: E "break": Debug.Print IsEmpty(.LinkSources): E "links": .UpdateLink: E "update": Debug.Print .VBProject.Name: E "project": .NewWindow: E "window"
        .PrecisionAsDisplayed = True: E "precision": Debug.Print .Title, .Author, .Subject: E "title": .Title = "New": E "set title": Debug.Print .Title: .Unprotect2: E "x": .RunAutoMacros 1: E "auto": Debug.Print .ForceFullCalculation, .Creator, .Final: E "others"
    End With
    Debug.Print Workbooks.Count, Workbooks(1).Name, Workbooks("Test.xlsm").Name: E "books": Debug.Print Workbooks("Other.xlsx").Name: E "other book": Workbooks.Open "x.xlsx": E "open": Workbooks.Add: E "add": Workbooks.Close: E "close all": Workbooks.OpenText "x": E "open text"
End Sub

Sub T_theme()
    On Error Resume Next
    Debug.Print ActiveWorkbook.Theme.ThemeColorScheme.Colors(5).RGB, ActiveWorkbook.Theme.ThemeColorScheme.Colors(1).RGB, ActiveWorkbook.Theme.ThemeColorScheme(6).RGB: E "colors"
    ActiveWorkbook.Theme.ThemeColorScheme.Colors(5).RGB = 5: E "set": Debug.Print ActiveWorkbook.Theme.ThemeColorScheme.Colors(13).RGB: E "thirteen": ActiveWorkbook.Theme.ThemeColorScheme.Load "x": E "load": Debug.Print ActiveWorkbook.Theme.ThemeFontScheme.MajorFont(1).Name: E "fonts"
    Debug.Print ActiveWorkbook.Colors(3), ActiveWorkbook.TableStyles2: E "palette": ActiveWorkbook.Colors(3) = 7: E "set palette": ActiveWorkbook.ResetColors: E "reset"
End Sub
