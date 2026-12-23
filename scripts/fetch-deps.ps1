$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$thirdParty = Join-Path $root 'third_party'
$downloads = Join-Path $thirdParty 'downloads'
$rimeDir = Join-Path $thirdParty 'rime'
$rimeData = Join-Path $thirdParty 'rime-data'
New-Item -ItemType Directory -Force $downloads | Out-Null
New-Item -ItemType Directory -Force $rimeDir | Out-Null
New-Item -ItemType Directory -Force $rimeData | Out-Null

$proxy = 'https://gh-proxy.com/'
$librimeVersion = '1.18.0'
$librimeArchive = Join-Path $downloads "rime-$librimeVersion-Windows-msvc-x64.7z"
$depsArchive = Join-Path $downloads "rime-deps-$librimeVersion-Windows-msvc-x64.7z"

if (-not (Test-Path $librimeArchive)) {
    curl.exe -L --fail --retry 3 -o $librimeArchive `
        "${proxy}https://github.com/rime/librime/releases/download/$librimeVersion/rime-$librimeVersion-Windows-msvc-x64.7z"
}
if (-not (Test-Path $depsArchive)) {
    curl.exe -L --fail --retry 3 -o $depsArchive `
        "${proxy}https://github.com/rime/librime/releases/download/$librimeVersion/rime-deps-$librimeVersion-Windows-msvc-x64.7z"
}

tar.exe -xf $librimeArchive -C $rimeDir
tar.exe -xf $depsArchive -C $rimeDir

$files = @(
    @('rime-prelude/master/default.yaml', 'default.yaml'),
    @('rime-prelude/master/key_bindings.yaml', 'key_bindings.yaml'),
    @('rime-prelude/master/punctuation.yaml', 'punctuation.yaml'),
    @('rime-prelude/master/symbols.yaml', 'symbols.yaml'),
    @('rime-luna-pinyin/master/luna_pinyin.schema.yaml', 'luna_pinyin.schema.yaml'),
    @('rime-luna-pinyin/master/luna_pinyin.dict.yaml', 'luna_pinyin.dict.yaml'),
    @('rime-luna-pinyin/master/pinyin.yaml', 'pinyin.yaml'),
    @('rime-essay/master/essay.txt', 'essay.txt')
)
foreach ($file in $files) {
    $destination = Join-Path $rimeData $file[1]
    if (Test-Path $destination) {
        continue
    }
    curl.exe -L --fail --retry 3 -o $destination `
        "${proxy}https://raw.githubusercontent.com/rime/$($file[0])"
}

Write-Host "dependencies ready: $thirdParty"
