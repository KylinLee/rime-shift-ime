$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    cargo fmt --all
    cargo clippy --workspace --all-targets -- -D warnings
    cargo test --workspace
    cargo build --workspace --release

    $metadata = cargo metadata --format-version 1 --no-deps | ConvertFrom-Json
    $targetDir = $metadata.target_directory
    $releaseDir = Join-Path $targetDir 'release'
    $distDir = Join-Path $root 'dist'

    if (Test-Path $distDir) {
        Remove-Item $distDir -Recurse -Force
    }
    New-Item -ItemType Directory -Force $distDir | Out-Null
    Copy-Item (Join-Path $releaseDir 'rime_shift_ime_tsf.dll') $distDir -Force
    Copy-Item (Join-Path $releaseDir 'rime-shift-ime-cli.exe') $distDir -Force
    Copy-Item (Join-Path $releaseDir 'rime-shift-ime-ui.exe') $distDir -Force
    Copy-Item (Join-Path $releaseDir 'rime-shift-ime-learning.exe') $distDir -Force
    Copy-Item (Join-Path $releaseDir 'tsf-smoke.exe') $distDir -Force
    Copy-Item (Join-Path $root 'third_party\rime\dist\lib\rime.dll') $distDir -Force
    Copy-Item (Join-Path $root 'third_party\rime\dist\bin\rime_deployer.exe') $distDir -Force
    Copy-Item (Join-Path $root 'LICENSE') $distDir -Force
    Copy-Item (Join-Path $root 'THIRD_PARTY_NOTICES.md') $distDir -Force

    $rimeData = Join-Path $distDir 'rime-data'
    if (Test-Path $rimeData) {
        Remove-Item $rimeData -Recurse -Force
    }
    Copy-Item (Join-Path $root 'third_party\rime-data') $rimeData -Recurse -Force
    Copy-Item (Join-Path $root 'assets\rime-data\*') $rimeData -Recurse -Force
    Copy-Item (Join-Path $root 'third_party\rime\share\opencc') (Join-Path $rimeData 'opencc') -Recurse -Force

    Write-Host "dist ready: $distDir"
} finally {
    Pop-Location
}
