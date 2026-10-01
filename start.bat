@echo off
rem start.bat - diagnostic launcher. Same app as Start.vbs, but this console stays open for logs.
rem   start.bat                     open the browser screen (Run / Settings / Log tabs)
rem   start.bat --run               run now without the screen (console only)
rem   start.bat --only SIKAHIKI     run one output now (SIKAHIKI / SIKALOT / SIKAODR)
rem   start.bat --check-config      validate configuration only
rem   start.bat --no-browser        start the screen server without opening a browser
setlocal
cd /d "%~dp0"
set PY=python
if exist "config\python_path.txt" for /f "usebackq delims=" %%p in ("config\python_path.txt") do set PY=%%p
"%PY%" start_app.py %*
echo.
echo exit code: %ERRORLEVEL%
pause
