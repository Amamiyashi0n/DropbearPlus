@echo off
setlocal
set "BIN=%~dp0..\..\dist"
if exist "%BIN%\dropbear-win-x64.exe" (
  "%BIN%\dropbear-win-x64.exe" --cua-mcp %*
) else if exist "%BIN%\dropbear-win-x86.exe" (
  "%BIN%\dropbear-win-x86.exe" --cua-mcp %*
) else (
  echo Build DropbearWin with scripts/build-cross.sh first. 1>&2
  exit /b 1
)
exit /b %ERRORLEVEL%
