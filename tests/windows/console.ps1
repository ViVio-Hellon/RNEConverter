# Runs a batch file in a real console window and saves what the screen shows. ASCII only.
#   console.ps1 <command line> <output file>      (called by tests/desktop_smoke.js)
param([string]$Command, [string]$Out)
cmd /d /c "call $Command < nul"
Start-Sleep 1
$r = $Host.UI.RawUI
$rect = New-Object System.Management.Automation.Host.Rectangle 0, 0, ($r.BufferSize.Width - 1), $r.CursorPosition.Y
$c = $r.GetBufferContents($rect)
$lines = for ($y = 0; $y -lt $c.GetLength(0); $y++) { (-join (0..($c.GetLength(1) - 1) | ForEach-Object { $c[$y, $_].Character })).TrimEnd() }
[IO.File]::WriteAllLines($Out, [string[]]$lines)
