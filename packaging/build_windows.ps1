# Builds the Rust desktop window, its engine, OCR models, and the WOLF speed helper.
param([string]$OutputDirectory = "dist")
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

function Build-Crate([string[]]$CargoArgs) {
    & cargo build --locked @CargoArgs
    if ($LASTEXITCODE) { throw "Cargo build failed for $CargoArgs" }
}
Build-Crate @("--manifest-path", "gpui_ui/Cargo.toml", "--release")
Build-Crate @("--manifest-path", "engine/Cargo.toml", "--profile", "dist")
rustup target add i686-pc-windows-msvc
if ($LASTEXITCODE) { throw "Missing i686 toolchain" }
Build-Crate @("--manifest-path", "engine/speed32/Cargo.toml", "--release", "--target", "i686-pc-windows-msvc")

$app = Join-Path $OutputDirectory "GameTL Studio (GPUI)"
$engine = Join-Path $app "engine"
New-Item -ItemType Directory -Force $engine | Out-Null
Copy-Item -LiteralPath "target/release/gametl-studio.exe" -Destination "$app/GameTL Studio.exe" -Force
Copy-Item -LiteralPath "target/dist/gametl-engine.exe" -Destination $engine -Force
New-Item -ItemType Directory -Force "$engine/ocr_models" | Out-Null
Copy-Item "engine/ocr_models/*" "$engine/ocr_models" -Force
$speed = "target/i686-pc-windows-msvc/release"
Copy-Item "$speed/gametl-speed32.exe", "$speed/gametl_speedhook.dll" $engine -Force

# Probe both sides of the published layout without opening a window or touching a user's library.
$probe = Start-Process -FilePath "$app/GameTL Studio.exe" -ArgumentList "--check-engine" -WindowStyle Hidden -Wait -PassThru
if ($probe.ExitCode) { throw "Packaged window could not reach its engine (exit $($probe.ExitCode))" }

$zip = Join-Path $OutputDirectory "GameTL Studio (GPUI Windows).zip"
# only the program: the app folder also holds the user's library (projects, game-libs)
$stage = Join-Path ([IO.Path]::GetTempPath()) "gametl-zip-$PID"
$stageApp = Join-Path $stage "GameTL Studio (GPUI)"
New-Item -ItemType Directory -Force $stageApp | Out-Null
Copy-Item -LiteralPath "$app/GameTL Studio.exe", $engine -Destination $stageApp -Recurse -Force
Copy-Item "LICENSE", "THIRD_PARTY_NOTICES.md" $stageApp
Compress-Archive -LiteralPath $stageApp -DestinationPath $zip -Force
Remove-Item -LiteralPath $stage -Recurse -Force
Write-Host "Built $app and $zip"
