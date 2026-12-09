@echo off
rem Run GameTL Studio (the GPUI window) from source.
setlocal
cd /d "%~dp0"

rem the engine the window starts (engine\, only what changed is rebuilt; Rust: https://rustup.rs)
where cargo >nul 2>nul || set "PATH=%PATH%;%USERPROFILE%\.cargo\bin"
echo Checking the engine ^(it is only rebuilt after its code changed^)...
cargo build --release --manifest-path engine\Cargo.toml || (pause & exit /b 1)
rem WOLF game speed (F6): a 32-bit helper; without the 32-bit target WOLF games just run at their own speed
rustup target list --installed 2>nul | findstr /b i686-pc-windows-msvc >nul || rustup target add i686-pc-windows-msvc >nul 2>nul
cargo build --release --target i686-pc-windows-msvc --manifest-path engine\speed32\Cargo.toml >nul 2>nul || echo The WOLF game speed helper was not built ^(F6 in WOLF games is off^).
cargo build --locked --release --manifest-path gpui_ui\Cargo.toml || (pause & exit /b 1)

rem run it as the app in dist\, which keeps its library (games, translations, logs) in its own folder
set "APP=dist\GameTL Studio (GPUI)"
if not exist "%APP%\engine\ocr_models" mkdir "%APP%\engine\ocr_models"
copy /y "target\release\gametl-studio.exe" "%APP%\GameTL Studio.exe" >nul || (echo Close GameTL Studio first, then start this again. & pause & exit /b 1)
copy /y "target\release\gametl-engine.exe" "%APP%\engine\" >nul || (echo Close GameTL Studio first, then start this again. & pause & exit /b 1)
copy /y "engine\ocr_models\*" "%APP%\engine\ocr_models\" >nul
set "SPEED=target\i686-pc-windows-msvc\release"
if exist "%SPEED%\gametl-speed32.exe" copy /y "%SPEED%\gametl-speed32.exe" "%APP%\engine\" >nul
if exist "%SPEED%\gametl_speedhook.dll" copy /y "%SPEED%\gametl_speedhook.dll" "%APP%\engine\" >nul
start "" "%APP%\GameTL Studio.exe"
