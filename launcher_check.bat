@echo off
rem launcher_check.bat - for the launcher. 0 = usable / 2 = starting / 1 = not running
rem Only calls the exe and returns its exit code. No pause here (docs, contract v1 section 8). ASCII only.
setlocal
if not exist "%~dp0RNEConverter.exe" (
  echo RNEConverter.exe is not in this folder: %~dp0
  exit /b 1
)
start "" /b /wait "%~dp0RNEConverter.exe" --status --text
exit /b %ERRORLEVEL%
