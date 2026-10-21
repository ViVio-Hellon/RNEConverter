' Start.vbs - normal launcher (no console window). ASCII only.
' 1. Shows the waiting screen at once (copies app\web\static\loading.html to %USERPROFILE%\RNEConverter\runtime\ and opens it).
' 2. Starts start_app.py with pythonw.exe. Python writes its progress to runtime\boot_state.js,
'    and the waiting screen moves to the app screen (http://127.0.0.1:.../) when it is ready.
' To pin a specific Python, write its full path into config\python_path.txt (e.g. C:\Python312\pythonw.exe).
Option Explicit
Dim fso, sh, root, py, script, cmd, f, localDir, base, rt, loading
Set fso = CreateObject("Scripting.FileSystemObject")
Set sh = CreateObject("WScript.Shell")
root = fso.GetParentFolderName(WScript.ScriptFullName)
py = "pythonw.exe"
If fso.FileExists(root & "\config\python_path.txt") Then
  Set f = fso.OpenTextFile(root & "\config\python_path.txt", 1)
  If Not f.AtEndOfStream Then py = Trim(f.ReadLine)
  f.Close
End If

' --- waiting screen ---
' Data folder (same rule as app\paths.py): %RNE_CONVERTER_HOME% if set, else %USERPROFILE%\RNEConverter.
' Not %LOCALAPPDATA%: Microsoft Store Python hides files it creates there from other programs.
localDir = sh.ExpandEnvironmentStrings("%RNE_CONVERTER_HOME%")
If localDir = "%RNE_CONVERTER_HOME%" Or localDir = "" Then
  base = sh.ExpandEnvironmentStrings("%USERPROFILE%") & "\RNEConverter"
Else
  base = localDir
End If
rt = base & "\runtime"
On Error Resume Next
If Not fso.FolderExists(base) Then fso.CreateFolder base
If Not fso.FolderExists(rt) Then fso.CreateFolder rt
' Create (do not delete) boot_state.js here, outside Python. Microsoft Store Python redirects files it newly
' creates under %LOCALAPPDATA% to a private folder the browser cannot see; rewriting an existing file is not redirected.
Set f = fso.CreateTextFile(rt & "\boot_state.js", True, False)
f.WriteLine "/* waiting for Python */"
f.Close
loading = rt & "\loading.html"
fso.CopyFile root & "\app\web\static\loading.html", loading, True
If Err.Number = 0 Then sh.Run Chr(34) & loading & Chr(34), 1, False
Err.Clear
On Error GoTo 0

' --- app (the waiting screen opens the app screen, so Python does not open another browser tab) ---
script = root & "\start_app.py"
sh.CurrentDirectory = root
cmd = Chr(34) & py & Chr(34) & " " & Chr(34) & script & Chr(34) & " --no-browser"
On Error Resume Next
sh.Run cmd, 0, False
If Err.Number <> 0 Then
  MsgBox "Python could not be started: " & py & vbCrLf & Err.Description & vbCrLf & vbCrLf & _
         "Install Python 3.8+ or write the full path of pythonw.exe into config\python_path.txt", 16, "RNE Converter"
End If
