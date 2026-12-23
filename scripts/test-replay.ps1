$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    cargo build -p ime-cli
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build -p ime-cli failed with exit code $LASTEXITCODE"
    }

    $metadata = cargo metadata --format-version 1 --no-deps | ConvertFrom-Json
    $cli = Join-Path $metadata.target_directory 'debug\rime-shift-ime-cli.exe'
    if (-not (Test-Path -LiteralPath $cli)) {
        throw "missing debug CLI: $cli"
    }

    $suites = @(
        @{ Name = 'input'; Directory = (Join-Path $root 'traces\input'); Args = @() },
        @{ Name = 'conversion'; Directory = (Join-Path $root 'traces\conversion'); Args = @('--intent') }
    )
    foreach ($suite in $suites) {
        $traces = Get-ChildItem -LiteralPath $suite.Directory -Filter *.jsonl | Sort-Object Name
        foreach ($trace in $traces) {
            Write-Host "== $($suite.Name) $($trace.Name)"
            $arguments = @('--replay', $trace.FullName) + $suite.Args
            $output = & $cli @arguments 2>&1
            $exitCode = $LASTEXITCODE
            $output | Where-Object { $_ -match '^replay|^error' } | Write-Host
            if ($exitCode -ne 0) {
                throw "replay failed for $($trace.Name) with exit code $exitCode"
            }
        }
        Write-Host "all $($suite.Name) traces replayed successfully"
    }

    Write-Host '== intent_eval labeled eval'
    $evalDirectory = Join-Path $root 'traces\intent_eval'
    $evalOutput = & $cli --eval $evalDirectory --strict 2>&1
    $evalExitCode = $LASTEXITCODE
    $evalOutput | Where-Object { $_ -match '^m4 eval|^conversions|^false delete|^deleted chars|^mismatch|^error' } | Write-Host
    if ($evalExitCode -ne 0) {
        throw "intent eval failed with exit code $evalExitCode"
    }
    Write-Host 'intent_eval labeled eval passed'
} finally {
    Pop-Location
}
