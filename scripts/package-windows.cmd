@echo off
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0package-windows.ps1" %*
if errorlevel 1 (
  echo.
  echo Packaging failed.
  exit /b 1
)
