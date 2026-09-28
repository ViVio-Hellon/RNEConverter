' symnavi_dde.vbs
' Drive SymNavi through DDE using Excel.Application (VBScript itself has no DDE).
' Usage: cscript //Nologo symnavi_dde.vbs <ddeApp> <ddeTopic> <rnePath> <xlsPath> <startupWaitSec> <ddeTimeoutSec>
' Exit codes: 0 ok / 2 usage / 3 rne missing / 4 dde connect failed / 5 dde command failed / 6 output missing
' Keep this file ASCII only (cscript reads .vbs as ANSI).
Option Explicit

Dim args: Set args = WScript.Arguments
If args.Count < 6 Then
  WScript.Echo "usage: symnavi_dde.vbs ddeApp ddeTopic rnePath xlsPath startupWaitSec ddeTimeoutSec"
  WScript.Quit 2
End If
Dim ddeApp, ddeTopic, rnePath, xlsPath, startupWait, ddeTimeout
ddeApp = args(0): ddeTopic = args(1): rnePath = args(2): xlsPath = args(3)
startupWait = CLng(args(4)): ddeTimeout = CLng(args(5))

Dim fso: Set fso = CreateObject("Scripting.FileSystemObject")
If Not fso.FileExists(rnePath) Then
  WScript.Echo "RNE not found: " & rnePath
  WScript.Quit 3
End If
If fso.FileExists(xlsPath) Then fso.DeleteFile xlsPath, True

Dim xl: Set xl = CreateObject("Excel.Application")
xl.Visible = False
xl.DisplayAlerts = False

' --- connect (SymNavi may still be starting / showing its login) ---
Dim ch, tStart, connected
connected = False
tStart = Now
Do
  On Error Resume Next
  ch = xl.DDEInitiate(ddeApp, ddeTopic)
  If Err.Number = 0 And ch > 0 Then connected = True
  Err.Clear
  On Error GoTo 0
  If connected Then Exit Do
  If DateDiff("s", tStart, Now) > startupWait Then Exit Do
  WScript.Sleep 1000
Loop
If Not connected Then
  WScript.Echo "DDE connect failed after " & startupWait & "s (" & ddeApp & "/" & ddeTopic & ")"
  xl.Quit
  Set xl = Nothing
  WScript.Quit 4
End If
WScript.Echo "DDE connected channel=" & ch & " after " & DateDiff("s", tStart, Now) & "s"

' --- commands ---
Dim rc: rc = 0
On Error Resume Next
xl.DDEExecute ch, "[Open(""" & rnePath & """)]"
If Err.Number <> 0 Then WScript.Echo "Open error " & Err.Number & ": " & Err.Description: rc = 5: Err.Clear
If rc = 0 Then
  xl.DDEExecute ch, "[Save(""" & xlsPath & """, ""BIFF"")]"
  If Err.Number <> 0 Then WScript.Echo "Save error " & Err.Number & ": " & Err.Description: Err.Clear
  ' Excel raises a DDE timeout for a long Save even though SymNavi keeps working; wait for the file instead.
End If
xl.DDEExecute ch, "[Close()]"
Err.Clear
xl.DDETerminate ch
Err.Clear
On Error GoTo 0

' --- wait for the output file to appear and stop growing ---
Dim tWait, lastSize, curSize, stable
tWait = Now: lastSize = -1: stable = 0
Do
  If fso.FileExists(xlsPath) Then
    curSize = fso.GetFile(xlsPath).Size
    If curSize > 0 And curSize = lastSize Then stable = stable + 1 Else stable = 0
    lastSize = curSize
    If stable >= 3 Then Exit Do
  End If
  If DateDiff("s", tWait, Now) > ddeTimeout Then Exit Do
  If DateDiff("s", tWait, Now) Mod 5 = 0 Then WScript.Echo "waiting for SymNavi save " & DateDiff("s", tWait, Now) & "s size=" & lastSize
  WScript.Sleep 1000
Loop

' Legacy VBA had "If ActiveWorkbook.Name <> ThisWorkbook.Name Then ActiveWorkbook.SaveAs": SymNavi may hand the data to Excel.
On Error Resume Next
If xl.Workbooks.Count > 0 Then
  Dim wb
  For Each wb In xl.Workbooks
    If Not fso.FileExists(xlsPath) Then
      wb.SaveAs xlsPath, 56   ' xlExcel8 (BIFF)
      WScript.Echo "saved workbook opened by SymNavi as " & xlsPath
    End If
    wb.Close False
  Next
End If
xl.Quit
On Error GoTo 0
Set xl = Nothing

If rc <> 0 Then WScript.Quit rc
If fso.FileExists(xlsPath) Then
  If fso.GetFile(xlsPath).Size > 0 Then
    WScript.Echo "output ok: " & xlsPath & " (" & fso.GetFile(xlsPath).Size & " bytes)"
    WScript.Quit 0
  End If
End If
WScript.Echo "output missing: " & xlsPath
WScript.Quit 6
