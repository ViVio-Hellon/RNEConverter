@echo off
rem start.bat - diagnostic launcher (console stays open, arguments are passed through)
rem   start.bat --check-config      validate configuration only
rem   start.bat --only SIKAHIKI     process one RNE (output name: SIKAHIKI / SIKALOT / SIKAODR)
rem   start.bat --gui               open the window (Run / Settings tabs) with this console kept for logs
rem   If the SymNavi ID / password is not registered yet, you are asked for it here and it is saved.
rem   start.bat --extract-mode tsv_dir   use pre-extracted TSV files (no SymNavi)
setlocal
cd /d "%~dp0"
set PY=python
if exist "config\python_path.txt" for /f "usebackq delims=" %%p in ("config\python_path.txt") do set PY=%%p
"%PY%" start_app.py %*
echo.
echo exit code: %ERRORLEVEL%
pause
