@echo off
rem start.bat - diagnostic launcher. Same app as Start.vbs, but this console stays open for logs. No Python is needed.
rem   start.bat                     open the browser screen (Run / Settings / Log tabs)
rem   start.bat --run               run now without the screen (console only)
rem   start.bat --only SIKAHIKI     run one output now (SIKAHIKI / SIKALOT / SIKAODR)
rem   start.bat --check-config      validate configuration only
rem   start.bat --no-browser        start the screen server without opening a browser
rem   start.bat --help              all options
setlocal
cd /d "%~dp0"
set ARGS=%*
if "%~1"=="" set ARGS=--browser
start "" /b /wait "%~dp0RNEConverter.exe" %ARGS%
echo.
echo exit code: %ERRORLEVEL%
pause
