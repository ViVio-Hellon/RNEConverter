' Start.vbs - browser version launcher (no console window). ASCII only.
' Runs RNEConverter.exe. The exe shows the waiting screen at once, then moves to the app screen (http://127.0.0.1:.../).
' No Python is needed.
Option Explicit
Dim fso, sh, root, exe
Set fso = CreateObject("Scripting.FileSystemObject")
Set sh = CreateObject("WScript.Shell")
root = fso.GetParentFolderName(WScript.ScriptFullName)
exe = root & "\RNEConverter.exe"
If Not fso.FileExists(exe) Then
  MsgBox "RNEConverter.exe is not in this folder:" & vbCrLf & root, 16, "RNE Converter"
  WScript.Quit 1
End If
sh.CurrentDirectory = root
On Error Resume Next
sh.Run Chr(34) & exe & Chr(34) & " --web --wait-screen", 1, False
If Err.Number <> 0 Then
  MsgBox "RNEConverter.exe could not be started." & vbCrLf & Err.Description & vbCrLf & vbCrLf & _
         "It may be blocked by security software. Run start.bat to see the reason.", 16, "RNE Converter"
End If
