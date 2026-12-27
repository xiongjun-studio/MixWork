param(
    [ValidateSet("x64", "arm64")]
    [string]$Architecture = "x64"
)
$ErrorActionPreference = "Stop"
$Target = if ($Architecture -eq "arm64") { "aarch64-pc-windows-msvc" } else { "x86_64-pc-windows-msvc" }
Push-Location (Join-Path $PSScriptRoot "..")
try {
    cargo build --locked --release --manifest-path src-tauri/Cargo.toml --target $Target
    if ($LASTEXITCODE -ne 0) { throw "Cargo build failed" }
    $Build = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "src-tauri/target" }
    $Destination = if ($env:MIXWORK_OUTPUT_DIR) { $env:MIXWORK_OUTPUT_DIR } else { "output/desktop-v0.20" }
    $Out = New-Item -ItemType Directory -Force -Path $Destination
    $Exe = Join-Path $Out.FullName "MixWork-Windows-$Architecture.exe"
    Copy-Item -LiteralPath (Join-Path $Build "$Target/release/mixwork.exe") -Destination $Exe
    Get-FileHash -Algorithm SHA256 -LiteralPath $Exe
    # Stage only release files. Never include the user's trial databases.
    $Stage = Join-Path ([System.IO.Path]::GetTempPath()) ([System.Guid]::NewGuid().ToString())
    $Zip = Join-Path $Out.FullName "MixWork-Windows-$Architecture-Trial.zip"
    New-Item -ItemType Directory -Path $Stage | Out-Null
    try {
        Copy-Item -LiteralPath $Exe -Destination (Join-Path $Stage "MixWork.exe")
        Copy-Item -LiteralPath "scripts/Start-MixWork.cmd" -Destination $Stage
        Copy-Item -LiteralPath "docs/Windows-Trial.txt" -Destination $Stage
        Copy-Item -LiteralPath "web/lucide-LICENSE.txt" -Destination $Stage
        Compress-Archive -Path (Join-Path $Stage "*") -DestinationPath $Zip -Force
        Get-FileHash -Algorithm SHA256 -LiteralPath $Zip
    } finally {
        Remove-Item -LiteralPath $Stage -Recurse -Force
    }
}
finally {
    Pop-Location
}
