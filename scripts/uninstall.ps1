param(
    [switch]$RemoveUserData
)

$ErrorActionPreference = 'Stop'

$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw '卸载/注销需要管理员权限。请以管理员身份运行 PowerShell 后重试。'
}

$installDir = Join-Path $env:ProgramFiles 'RimeShiftIME'
$dll = Join-Path $installDir 'rime_shift_ime_tsf.dll'
Get-Process -Name 'rime-shift-ime-ui' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
if (Test-Path $dll) {
    $quotedDll = '"{0}"' -f $dll
    $unregister = Start-Process -FilePath (Join-Path $env:SystemRoot 'System32\regsvr32.exe') `
        -ArgumentList @('/u', '/s', $quotedDll) -WorkingDirectory $installDir -Wait -PassThru -WindowStyle Hidden
    if ($unregister.ExitCode -ne 0) {
        Write-Warning "regsvr32 /u returned exit code $($unregister.ExitCode); DLL=$dll"
    }
}

if (Test-Path $installDir) {
    try {
        Remove-Item $installDir -Recurse -Force -ErrorAction Stop
    } catch {
        Write-Warning "部分文件仍被已打开的进程占用；输入法已注销，重启后可删除 $installDir"
    }
}

if ($RemoveUserData) {
    $userData = Join-Path $env:LOCALAPPDATA 'rime-shift-ime'
    if (Test-Path $userData) {
        Remove-Item $userData -Recurse -Force
    }
}

Write-Host 'Rime Shift IME uninstalled.'
