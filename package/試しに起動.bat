@echo off
rem Trial run. Works on copies: never writes to the real settings or the shared folder.
setlocal
if exist "%~dp0RNEConverter.exe" goto run
echo zip の中からそのまま開いています。
echo zip を右クリックして「すべて展開」し、展開したフォルダーの「試しに起動.bat」を開いてください。
if not "%~1"=="nopause" pause
exit /b 1
:run
start "" "%~dp0RNEConverter.exe" --trial
exit /b 0
