@echo off
rem stop.bat - ask the running RNE Converter (window or browser version) to exit. Running work is cancelled.
setlocal
cd /d "%~dp0"
start "" /b /wait "%~dp0RNEConverter.exe" --stop
echo.
echo exit code: %ERRORLEVEL%
pause
