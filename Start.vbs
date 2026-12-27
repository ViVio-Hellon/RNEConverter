' Start.vbs - browser version launcher (no console window). ASCII only.
' Only runs RNEConverter.exe --browser. The exe picks a free port, opens the browser once, and shows its own waiting page.
Option Explicit
Dim fso, sh, root, exe
Set fso = CreateObject("Scripting.FileSystemObject")
Set sh = CreateObject("WScript.Shell")
root = fso.GetParentFolderName(WScript.ScriptFullName)
exe = root & "\RNEConverter.exe"
sh.CurrentDirectory = root
On Error Resume Next
sh.Run Chr(34) & exe & Chr(34) & " --browser", 1, False
If Err.Number <> 0 Then
  MsgBox "RNEConverter.exe could not be started." & vbCrLf & exe & vbCrLf & Err.Description & vbCrLf & vbCrLf & _
         "Put it in the same folder as Start.vbs. It may also be blocked by security software. Run start.bat to see the reason.", 16, "RNE Converter"
End If
