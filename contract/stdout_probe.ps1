# Contract v1 section 2/5/6/8: a windows-subsystem exe must write to a redirected stdout. ASCII only (Windows PowerShell 5.1).
#   stdout_probe.ps1 -Dir <folder with RNEConverter.exe>
param([Parameter(Mandatory = $true)][string]$Dir)
$ErrorActionPreference = 'Stop'
$script:fail = 0
function Run([string]$File, [string]$Arguments, [int]$WantCode, [string]$Label, [int]$WantLines = 1) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $File; $psi.Arguments = $Arguments
    $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true; $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = New-Object System.Text.UTF8Encoding($false)
    $p = [System.Diagnostics.Process]::Start($psi)
    $err = $p.StandardError.ReadToEndAsync()
    $out = $p.StandardOutput.ReadToEnd()
    $p.WaitForExit()
    $lines = @($out -split "`r?`n" | Where-Object { $_ -ne '' })
    $ok = ($p.ExitCode -eq $WantCode) -and ($lines.Count -eq $WantLines)
    if (-not $ok) { $script:fail++ }
    Write-Host ("{0} {1}: exit {2} (want {3}) lines {4}: {5}" -f $(if ($ok) { 'OK' } else { 'NG' }), $Label, $p.ExitCode, $WantCode, $lines.Count, ($lines -join ' | '))
    return $lines
}
$exe = Join-Path (Resolve-Path $Dir) 'RNEConverter.exe'
$json = @(Run $exe '--status' 1 'exe --status')
if ($json.Count -ge 1) {
    $s = $json[0] | ConvertFrom-Json
    if ($s.state -ne 'stopped' -or $s.app_id -ne 'RNEConverter' -or $s.protocol -ne 1) { Write-Host 'NG --status json'; $script:fail++ }
}
[void](Run $exe '--status --text' 1 'exe --status --text')
[void](Run $exe '--version' 0 'exe --version')
foreach ($b in @(@('launcher_check.bat', 1), @('launcher_stop.bat', 0))) {
    $f = Join-Path $Dir $b[0]
    if (Test-Path $f) { [void](Run 'cmd.exe' ('/d /c ""' + (Resolve-Path $f) + '""') $b[1] $b[0]) }
}
if ($script:fail -gt 0) { Write-Host "FAILED: $script:fail"; exit 1 }
Write-Host 'stdout probe: all passed'
exit 0
