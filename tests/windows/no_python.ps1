# Runs RNEConverter.exe on a clean Windows without Python (called by CI in a Windows container). ASCII only.
$ErrorActionPreference = 'Stop'
$script:ng = 0
function Check([string]$name, [bool]$ok, [string]$detail = "") {
  if (-not $ok) { $script:ng++ }
  Write-Output ("{0} {1} {2}" -f $(if ($ok) { "OK " } else { "NG " }), $name, $(if ($ok) { "" } else { $detail }))
}
Check "Python is not installed" (-not (Get-Command python, python3, py -ErrorAction SilentlyContinue))
Check "No VC++ runtime is needed (vcruntime140.dll is absent)" (-not (Test-Path C:\Windows\System32\vcruntime140.dll)) "(present here, so this proves nothing)"

$app = "C:\app"; $work = "C:\work"; $share = "$work\share"
mkdir $app, "$app\rne", $share, "$work\home\config" | Out-Null
copy C:\repo\out\RNEConverter.exe, C:\repo\start.bat, C:\repo\stop.bat, C:\repo\launcher_check.bat, C:\repo\launcher_stop.bat, C:\repo\Start.vbs $app
copy C:\repo\config $app -Recurse
copy C:\repo\core\tests\fixtures\SAMPLE.tsv "$app\rne\A.tsv"
Set-Content "$app\rne\A.RNE" "x"
$utf8 = New-Object Text.UTF8Encoding($false)
[IO.File]::WriteAllText("$work\home\config\settings.json", '{"extract": {"mode": "tsv_dir"}, "output": {"save_dir": "C:\\work\\share", "also_write_csv": true, "also_write_parquet": true}, "server": {"open_browser": false}}', $utf8)
[IO.File]::WriteAllText("$work\home\config\rne_list.json", '[{"enabled": true, "rne": "A.RNE", "output": "A"}]', $utf8)
$env:RNE_CONVERTER_HOME = "$work\home"
$exe = "$app\RNEConverter.exe"
function Run([string]$a) { $p = Start-Process $exe $a -PassThru -Wait -RedirectStandardOutput "$work\o.txt" -RedirectStandardError "$work\e.txt"; return $p.ExitCode }

$rc = Run "--version"
Check "--version" ($rc -eq 0) "rc=$rc"
$rc = Run "--run"
$log = (Get-ChildItem "$work\home\logs" -Recurse -Filter *.log | ForEach-Object { Get-Content $_.FullName -Encoding UTF8 }) -join "`n"
Check "--run converts" ($rc -eq 0) "rc=$rc $log"
foreach ($f in "A.sqlite3", "A.csv", "A.parquet") { Check "$f was made" (Test-Path "$share\$f") }
$rc = Run "--to-sqlite --tsv $app\rne\A.tsv --out $work\m.sqlite3"
Check "--to-sqlite" (($rc -eq 0) -and (Test-Path "$work\m.sqlite3")) "rc=$rc"

$p = Start-Process $exe "--web --no-browser --port 8791" -PassThru
$h = $null
foreach ($i in 1..60) { try { $h = Invoke-RestMethod "http://127.0.0.1:8791/api/health" -TimeoutSec 3; if ($h.ready) { break } } catch { Start-Sleep -Milliseconds 500 } }
Check "Browser version answers" (($h -ne $null) -and $h.ready -and ($h.mode -eq "browser")) "exited=$($p.HasExited)"
$page = (Invoke-WebRequest "http://127.0.0.1:8791/" -UseBasicParsing).Content
Check "The page and its script are inside the exe" (($page -match 'app-token') -and ((Invoke-WebRequest "http://127.0.0.1:8791/app.js" -UseBasicParsing).Content.Length -gt 10000))
$token = [regex]::Match($page, 'app-token" content="([^"]+)').Groups[1].Value
Remove-Item "$share\*"
$null = Invoke-RestMethod "http://127.0.0.1:8791/api/run" -Method Post -Body '{}' -Headers @{ "X-App-Token" = $token; "X-Tab-Id" = "t" }
foreach ($i in 1..40) { Start-Sleep -Milliseconds 500; $s = Invoke-RestMethod "http://127.0.0.1:8791/api/status?since=0" -Headers @{ "X-App-Token" = $token }; if (-not $s.running) { break } }
Check "Run from the screen" (($s.rc -eq 0) -and (Test-Path "$share\A.sqlite3")) "rc=$($s.rc)"
$rc = Run "--stop"
Check "--stop ends it" (($rc -eq 0) -and $p.WaitForExit(20000)) "rc=$rc"
Check "No python process" (-not (Get-Process | Where-Object { $_.Name -like "python*" }))
Write-Output "NG=$script:ng"
exit $script:ng
