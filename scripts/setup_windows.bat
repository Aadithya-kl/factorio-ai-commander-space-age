@echo off
setlocal EnableExtensions DisableDelayedExpansion
chcp 65001 >nul
for %%I in ("%~dp0..") do set "FAI_LAUNCH_ROOT=%%~fI"
if not defined FAI_HOME set "FAI_HOME=%FAI_LAUNCH_ROOT%"
set "FAI_SETUP=%FAI_LAUNCH_ROOT%\fai-setup.exe"
if exist "%FAI_SETUP%" goto :configure
set "FAI_SETUP=%FAI_LAUNCH_ROOT%\rust\target\release\fai-setup.exe"
if exist "%FAI_SETUP%" goto :configure
set "FAI_SETUP=%FAI_LAUNCH_ROOT%\rust\target-gnu\release\fai-setup.exe"
if exist "%FAI_SETUP%" goto :configure

if not exist "%FAI_LAUNCH_ROOT%\rust\Cargo.toml" goto :missing
where cargo.exe >nul 2>&1
if errorlevel 1 goto :missing
set "FAI_BUILD_DIR=%FAI_LAUNCH_ROOT%\rust\target"
cargo build --manifest-path "%FAI_LAUNCH_ROOT%\rust\Cargo.toml" --target-dir "%FAI_BUILD_DIR%" --release --locked --bins
set "FAI_STATUS=%ERRORLEVEL%"
if not "%FAI_STATUS%"=="0" goto :pause_options
set "FAI_SETUP=%FAI_BUILD_DIR%\release\fai-setup.exe"

:configure
"%FAI_SETUP%" %*
set "FAI_STATUS=%ERRORLEVEL%"
goto :pause_options

:missing
echo [FAIL] Could not find fai-setup.exe. Extract the Windows package or install Rust and build from the source checkout.
set "FAI_STATUS=1"

:pause_options
if /I "%CI%"=="true" goto :done
:scan_args
if "%~1"=="" goto :pause
if /I "%~1"=="--no-pause" goto :done
if /I "%~1"=="--yes" goto :done
if /I "%~1"=="-y" goto :done
shift
goto :scan_args

:pause
pause
:done
exit /b %FAI_STATUS%
