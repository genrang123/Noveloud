@echo off
setlocal
cd /d "%~dp0" || exit /b 1
if not exist "target\release\story-audiobook-native.exe" goto missing
if not exist "target\m2-demo\lighthouse\.project-runs\run-000002\project.db" goto missing
start "" "%CD%\target\release\story-audiobook-native.exe" --edit-demo "%CD%\target\m2-demo"
exit /b
:missing
echo Build the Native Reader and create target\m2-demo as described in native\README.md.
pause
exit /b 1
