# Runs a batch file in a real console window and saves what the screen shows. ASCII only.
#   console.ps1 <command line> <output file> [-Keys <text>]      (called by tests/desktop_smoke.js)
#   -Keys types the text into this console first (";" = Enter). Without it, stdin is nul.
param([string]$Command, [string]$Out, [string]$Keys = "")
if ($Keys) {
  Add-Type @"
using System; using System.Runtime.InteropServices;
public static class Typing {
  [StructLayout(LayoutKind.Explicit, CharSet = CharSet.Unicode)] struct Rec {
    [FieldOffset(0)] public ushort Type; [FieldOffset(4)] public int Down; [FieldOffset(8)] public ushort Repeat;
    [FieldOffset(10)] public ushort Key; [FieldOffset(12)] public ushort Scan; [FieldOffset(14)] public ushort Char; [FieldOffset(16)] public uint State; }
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern IntPtr CreateFileW(string n, uint a, uint s, IntPtr p, uint c, uint f, IntPtr t);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern bool WriteConsoleInputW(IntPtr h, Rec[] r, uint n, out uint done);
  public static bool Send(string s) {
    IntPtr h = CreateFileW("CONIN$", 0xC0000000, 3, IntPtr.Zero, 3, 0, IntPtr.Zero);
    Rec[] r = new Rec[s.Length * 2];
    for (int i = 0; i < r.Length; i++) { char c = s[i / 2]; r[i].Type = 1; r[i].Down = i % 2 == 0 ? 1 : 0; r[i].Repeat = 1; r[i].Char = c; r[i].Key = c == '\r' ? (ushort)13 : (ushort)char.ToUpper(c); }
    uint n; return WriteConsoleInputW(h, r, (uint)r.Length, out n) && n == r.Length;
  }
}
"@
  if (-not [Typing]::Send($Keys.Replace(";", "`r"))) { Write-Host "typing failed" }
  cmd /d /c "call $Command"
  Write-Host "rc=$LASTEXITCODE"
} else {
  cmd /d /c "call $Command < nul"
}
Start-Sleep 1
$r = $Host.UI.RawUI
$rect = New-Object System.Management.Automation.Host.Rectangle 0, 0, ($r.BufferSize.Width - 1), $r.CursorPosition.Y
$c = $r.GetBufferContents($rect)
$lines = for ($y = 0; $y -lt $c.GetLength(0); $y++) { (-join (0..($c.GetLength(1) - 1) | ForEach-Object { $c[$y, $_].Character })).TrimEnd() }
[IO.File]::WriteAllLines($Out, [string[]]$lines)
