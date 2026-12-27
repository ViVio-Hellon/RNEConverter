@echo off
rem stop.bat - ask the running RNE Converter (window or browser version) to exit.
rem   Running work and unsaved settings are kept: the exe shows the reason and asks "force? (Y/N)" (default N).
rem   stop.bat --force    cancel running work without asking
rem exit code: 0 = stopped / 3 = busy or unsaved, not stopped / 1 = no answer or failed
rem When no key can be pressed (called by another program) the exe does not ask and just returns 3.
setlocal
if not exist "%~dp0RNEConverter.exe" (
  echo RNEConverter.exe is not in this folder: %~dp0
  exit /b 1
)
start "" /b /wait "%~dp0RNEConverter.exe" --stop --ask %*
exit /b %ERRORLEVEL%
