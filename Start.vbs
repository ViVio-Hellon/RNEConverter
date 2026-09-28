' Start.vbs - normal launcher (no console window). ASCII only.
' Runs start_app.py --gui with pythonw.exe (window with Run / Settings tabs). To pin a specific Python, write its full path
' into config\python_path.txt (one line, e.g. C:\Python312\pythonw.exe).
Option Explicit
Dim fso, sh, root, py, script, cmd, f
Set fso = CreateObject("Scripting.FileSystemObject")
Set sh = CreateObject("WScript.Shell")
root = fso.GetParentFolderName(WScript.ScriptFullName)
py = "pythonw.exe"
If fso.FileExists(root & "\config\python_path.txt") Then
  Set f = fso.OpenTextFile(root & "\config\python_path.txt", 1)
  If Not f.AtEndOfStream Then py = Trim(f.ReadLine)
  f.Close
End If
script = root & "\start_app.py"
sh.CurrentDirectory = root
cmd = """" & py & """ """ & script & """ --gui"
sh.Run cmd, 0, False
