$ErrorActionPreference = 'Stop'

$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw '安装/注册需要管理员权限。请以管理员身份运行 PowerShell 后重试。'
}

$root = Split-Path -Parent $PSScriptRoot

function Copy-FileHandlingLocks {
    param(
        [Parameter(Mandatory)][string]$Source,
        [Parameter(Mandatory)][string]$Destination
    )
    try {
        Copy-Item -LiteralPath $Source -Destination $Destination -Force -ErrorAction Stop
        return
    } catch {
        if (-not (Test-Path -LiteralPath $Destination)) {
            throw
        }
    }

    $backup = "$Destination.old"
    if (Test-Path -LiteralPath $backup) {
        try {
            Remove-Item -LiteralPath $backup -Force -ErrorAction Stop
        } catch {
            $backup = "$Destination.old-$(Get-Date -Format 'yyyyMMddHHmmss')"
        }
    }
    Move-Item -LiteralPath $Destination -Destination $backup -Force -ErrorAction Stop
    Copy-Item -LiteralPath $Source -Destination $Destination -Force -ErrorAction Stop
    Write-Warning "Replaced in-use file; previous copy kept at $backup"
}

function Copy-DirectoryHandlingLocks {
    param(
        [Parameter(Mandatory)][string]$Source,
        [Parameter(Mandatory)][string]$Destination
    )
    if (-not (Test-Path -LiteralPath $Source)) {
        throw "missing directory: $Source"
    }
    New-Item -ItemType Directory -Force $Destination | Out-Null
    Get-ChildItem -LiteralPath $Source -Force | ForEach-Object {
        $target = Join-Path $Destination $_.Name
        if ($_.PSIsContainer) {
            Copy-DirectoryHandlingLocks -Source $_.FullName -Destination $target
        } else {
            Copy-FileHandlingLocks -Source $_.FullName -Destination $target
        }
    }
}

Push-Location $root
try {
    # A stale UI helper keeps the old pipe alive; stop it before replacing the exe.
    Get-Process -Name 'rime-shift-ime-ui' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue

    # install.ps1 安装 debug 构建：只有 debug 构建包含轨迹录制与回放。
    cargo build -p rime-shift-ime-tsf -p ime-cli -p rime-shift-ime-ui -p rime-shift-ime-learning
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build failed with exit code $LASTEXITCODE"
    }

    $metadata = cargo metadata --format-version 1 --no-deps | ConvertFrom-Json
    $debugDir = Join-Path $metadata.target_directory 'debug'
    $tsfDll = Join-Path $debugDir 'rime_shift_ime_tsf.dll'
    $cli = Join-Path $debugDir 'rime-shift-ime-cli.exe'
    $uiExe = Join-Path $debugDir 'rime-shift-ime-ui.exe'
    $learningExe = Join-Path $debugDir 'rime-shift-ime-learning.exe'
    $rimeDll = Join-Path $root 'third_party\rime\dist\lib\rime.dll'
    $rimeDeployer = Join-Path $root 'third_party\rime\dist\bin\rime_deployer.exe'
    $rimeDataSource = Join-Path $root 'third_party\rime-data'
    $rimeDataOverlay = Join-Path $root 'assets\rime-data'
    $openccSource = Join-Path $root 'third_party\rime\share\opencc'

    foreach ($required in @($tsfDll, $cli, $uiExe, $learningExe, $rimeDll, $rimeDataSource, $rimeDataOverlay, $openccSource)) {
        if (-not (Test-Path -LiteralPath $required)) {
            throw "missing required path: $required"
        }
    }

    $installDir = Join-Path $env:ProgramFiles 'RimeShiftIME'
    New-Item -ItemType Directory -Force $installDir | Out-Null

    Copy-FileHandlingLocks -Source $tsfDll -Destination (Join-Path $installDir 'rime_shift_ime_tsf.dll')
    Copy-FileHandlingLocks -Source $cli -Destination (Join-Path $installDir 'rime-shift-ime-cli.exe')
    Copy-FileHandlingLocks -Source $uiExe -Destination (Join-Path $installDir 'rime-shift-ime-ui.exe')
    Copy-FileHandlingLocks -Source $learningExe -Destination (Join-Path $installDir 'rime-shift-ime-learning.exe')
    Copy-FileHandlingLocks -Source $rimeDll -Destination (Join-Path $installDir 'rime.dll')
    if (Test-Path -LiteralPath $rimeDeployer) {
        Copy-FileHandlingLocks -Source $rimeDeployer -Destination (Join-Path $installDir 'rime_deployer.exe')
    }
    foreach ($notice in @('LICENSE', 'THIRD_PARTY_NOTICES.md')) {
        $source = Join-Path $root $notice
        if (Test-Path -LiteralPath $source) {
            Copy-FileHandlingLocks -Source $source -Destination (Join-Path $installDir $notice)
        }
    }

    $rimeData = Join-Path $installDir 'rime-data'
    Copy-DirectoryHandlingLocks -Source $rimeDataSource -Destination $rimeData
    Copy-DirectoryHandlingLocks -Source $rimeDataOverlay -Destination $rimeData
    Copy-DirectoryHandlingLocks -Source $openccSource -Destination (Join-Path $rimeData 'opencc')

    $installedDll = Join-Path $installDir 'rime_shift_ime_tsf.dll'
    $installedRimeDll = Join-Path $installDir 'rime.dll'
    if (-not (Test-Path -LiteralPath $installedDll)) {
        throw "missing TSF DLL: $installedDll"
    }
    if (-not (Test-Path -LiteralPath $installedRimeDll)) {
        throw "missing rime.dll next to TSF DLL: $installedRimeDll"
    }

    $quotedDll = '"{0}"' -f $installedDll
    $register = Start-Process -FilePath (Join-Path $env:SystemRoot 'System32\regsvr32.exe') `
        -ArgumentList @('/s', $quotedDll) -WorkingDirectory $installDir -Wait -PassThru -WindowStyle Hidden
    if ($register.ExitCode -ne 0) {
        throw "regsvr32 failed with exit code $($register.ExitCode); DLL=$installedDll"
    }

    $installedCli = Join-Path $installDir 'rime-shift-ime-cli.exe'
    $sharedData = Join-Path $installDir 'rime-data'
    $userData = Join-Path $env:LOCALAPPDATA 'rime-shift-ime'
    $deployLog = Join-Path $installDir 'deploy.log'
    & $installedCli --shared-data $sharedData --user-data $userData --deploy --keys nihao *> $deployLog
    $deployExitCode = $LASTEXITCODE
    if ($deployExitCode -ne 0) {
        Write-Host 'Rime deployment failed; last log lines:'
        Get-Content $deployLog -Tail 60
        throw "Rime deployment failed with exit code $deployExitCode; see $deployLog"
    }
    Write-Host 'Rime deployment completed (luna_pinyin_simp).'

    $startMenuDir = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Rime Shift IME'
    try {
        New-Item -ItemType Directory -Force $startMenuDir | Out-Null
        $shell = New-Object -ComObject WScript.Shell
        try {
            $shortcut = $shell.CreateShortcut((Join-Path $startMenuDir '自适应学习.lnk'))
            $shortcut.TargetPath = Join-Path $installDir 'rime-shift-ime-learning.exe'
            $shortcut.WorkingDirectory = $installDir
            $shortcut.Description = 'Rime Shift IME 自适应学习'
            $shortcut.Save()
        } finally {
            [void][Runtime.InteropServices.Marshal]::ReleaseComObject($shell)
        }
    } catch {
        Write-Warning "Could not create the learning shortcut: $_"
    }

    Write-Host ''
    Write-Host 'Rime Shift IME debug build installed.'
    Write-Host "Install dir: $installDir"
    Write-Host "User data:   $userData"
    Write-Host 'Use Win+Space to select "Rime Shift IME"; press left Shift to toggle Chinese/English.'
    Write-Host 'Adaptive learning: Start menu > Rime Shift IME > 自适应学习.'
    Write-Host 'Close and reopen apps (or sign out/in) so they load the updated DLL.'
    Write-Host ''
    Write-Host 'Trace recording (debug only):'
    Write-Host '  set RIME_SHIFT_IME_TRACE_PATH to an absolute JSONL path, then restart the target app.'
    Write-Host '  replay with: cargo run -p ime-cli -- --replay <trace.jsonl>'
    Write-Host 'UI helper: rime-shift-ime-ui.exe is installed next to the TSF DLL.'
    Write-Host 'Restart Notepad/VS Code/browser processes so the new TSF DLL and helper are used.'
} finally {
    Pop-Location
}
