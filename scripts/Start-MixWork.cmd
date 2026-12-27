@echo off
setlocal EnableExtensions DisableDelayedExpansion
if not exist "%~dp0MixWork.exe" (
  echo Extract the entire ZIP first. Keep Start-MixWork.cmd next to MixWork.exe.
  pause
  exit /b 1
)
set "MIXWORK_IMPORT_DIR="
set "MIXWORK_PORTABLE=1"
set "MIXWORK_DATA=%~dp0MixWork-Data"
if not exist "%MIXWORK_DATA%\." mkdir "%MIXWORK_DATA%"
if not exist "%MIXWORK_DATA%\." (
  echo Cannot create MixWork-Data. Extract to a writable local folder.
  pause
  exit /b 1
)
start "" "%~dp0MixWork.exe"
if errorlevel 1 (
  echo Could not launch MixWork.
  pause
  exit /b 1
)
endlocal
