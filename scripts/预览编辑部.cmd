@echo off
setlocal
pushd "%~dp0.."
if not exist "target\release\shanhe-preview.exe" (
  echo Missing local preview. Build the default offline target first.
  pause
  popd
  exit /b 1
)
start "" "target\release\shanhe-preview.exe" --office --weather-auto
popd
