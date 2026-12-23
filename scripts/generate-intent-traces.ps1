# Generates the synthetic intent-evaluation traces.
#
# These traces pin the decision-layer contract (features, labels, metrics):
# every trace owns exactly one English-to-Chinese Shift tap.
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$out = Join-Path $root 'traces\intent_eval'
New-Item -ItemType Directory -Force $out | Out-Null

function Get-VirtualKey([char]$Character) {
    if ($Character -match '[a-zA-Z]') {
        return [int][char]([char]::ToUpperInvariant($Character))
    }
    if ($Character -match '[0-9]') {
        return [int][char]$Character
    }
    switch ($Character) {
        ',' { return 0xBC }
        '.' { return 0xBE }
        '+' { return 0xBB }
        default { throw "unsupported character: $Character" }
    }
}

function New-Trace {
    param(
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][AllowEmptyString()][string]$Text,
        [Parameter(Mandatory)][int]$StartMs,
        [int[]]$GapsMs = @(),
        [Parameter(Mandatory)][int]$ShiftGapMs,
        [Parameter(Mandatory)][AllowEmptyString()][string]$Letters,
        [Parameter(Mandatory)][AllowEmptyString()][string]$RunText,
        [AllowNull()][object]$TimingBoundary = $null,
        [Parameter(Mandatory)][bool]$Reliable,
        [Parameter(Mandatory)][double]$LogVariance,
        [Parameter(Mandatory)][ValidateSet('convert', 'keep_english')][string]$Label,
        [switch]$NoPreviousKey
    )

    $characters = $Text.ToCharArray()
    if ($characters.Length -gt 1 -and $GapsMs.Count -ne $characters.Length - 1) {
        throw "${Name}: expected $($characters.Length - 1) gaps, got $($GapsMs.Count)"
    }
    if ($characters.Length -eq 0 -and $GapsMs.Count -ne 0) {
        throw "${Name}: empty text must not carry gaps"
    }

    $records = @(@{ type = 'start'; ascii_mode = $true })
    $t = [uint64]$StartMs * 1000000
    for ($index = 0; $index -lt $characters.Length; $index++) {
        if ($index -gt 0) {
            $t += [uint64]$GapsMs[$index - 1] * 1000000
        }
        $character = $characters[$index]
        $mods = 0
        if ([char]::IsUpper($character) -or $character -eq '+') {
            $mods = 1
        }
        $records += @{
            type = 'key'
            t_ns = $t
            vk = Get-VirtualKey $character
            scan = 0
            mods = $mods
            ch = [string]$character
            is_up = $false
            is_repeat = $false
            ascii_mode = $true
            windows_key = $false
        }
    }

    if ($NoPreviousKey) {
        $shiftDown = $t + [uint64]$ShiftGapMs * 1000000
        $gapNs = $null
    } else {
        $shiftDown = $t + [uint64]$ShiftGapMs * 1000000
        $gapNs = [uint64]$ShiftGapMs * 1000000
    }
    $shiftUp = $shiftDown + 40000000
    $records += @{
        type = 'key'
        t_ns = $shiftDown
        vk = 16
        scan = 42
        mods = 1
        ch = $null
        is_up = $false
        is_repeat = $false
        ascii_mode = $true
        windows_key = $false
    }
    $records += @{
        type = 'key'
        t_ns = $shiftUp
        vk = 16
        scan = 42
        mods = 0
        ch = $null
        is_up = $true
        is_repeat = $false
        ascii_mode = $true
        windows_key = $false
    }
    $records += @{
        type = 'trigger'
        t_ns = $shiftDown
        gap_ns = $gapNs
        letters = $Letters
        reliable = $Reliable
        ascii_mode = $true
        run_text = $RunText
        timing_boundary = $TimingBoundary
        log_variance = $LogVariance
    }
    $records += @{ type = 'label'; trigger_index = 0; label = $Label }

    $path = Join-Path $out "$Name.jsonl"
    $lines = $records | ForEach-Object { $_ | ConvertTo-Json -Compress -Depth 4 }
    Set-Content -LiteralPath $path -Value $lines -Encoding utf8NoBOM
}

# Baseline conversions.
New-Trace -Name 'convert_normal' -Text 'nihao' -StartMs 1000 -GapsMs @(80, 80, 80, 80) `
    -ShiftGapMs 140 -Letters 'nihao' -RunText 'nihao' -Reliable $false -LogVariance 0.0 -Label 'convert'

# Without the fast-gap guard this tap would delete text; the guard keeps the document untouched.
New-Trace -Name 'keep_fast_tap' -Text 'nihao' -StartMs 2000 -GapsMs @(80, 80, 80, 80) `
    -ShiftGapMs 40 -Letters 'nihao' -RunText 'nihao' -Reliable $false -LogVariance 0.0 -Label 'keep_english'

New-Trace -Name 'keep_blacklist' -Text 'map' -StartMs 3000 -GapsMs @(80, 80) `
    -ShiftGapMs 140 -Letters 'map' -RunText 'map' -Reliable $false -LogVariance 0.0 -Label 'keep_english'

New-Trace -Name 'convert_prefix' -Text 'printnihao' -StartMs 4000 -GapsMs @(80, 80, 80, 80, 80, 80, 80, 80, 80) `
    -ShiftGapMs 160 -Letters 'printnihao' -RunText 'printnihao' -Reliable $false -LogVariance 0.0 -Label 'convert'

New-Trace -Name 'convert_digits' -Text 'ni2026hao' -StartMs 5000 -GapsMs @(80, 80, 80, 80, 80, 80, 80, 80) `
    -ShiftGapMs 120 -Letters 'nihao' -RunText 'ni2026hao' -Reliable $false -LogVariance 0.0 -Label 'convert'

New-Trace -Name 'convert_fallback' -Text 'wozhengzaixiedaima' -StartMs 6000 `
    -GapsMs @(80, 80, 80, 80, 80, 80, 80, 80, 80, 80, 80, 80, 80, 80, 80, 80, 80) `
    -ShiftGapMs 120 -Letters 'zhengzaixiedaima' -RunText 'wozhengzaixiedaima' -Reliable $false -LogVariance 0.0 -Label 'convert'

# Reliable split: a slow "wo" followed by a fast "nihao" burst.
New-Trace -Name 'convert_reliable' -Text 'wonihao' -StartMs 7000 -GapsMs @(500, 80, 80, 80, 80, 80) `
    -ShiftGapMs 140 -Letters 'nihao' -RunText 'wonihao' -TimingBoundary 2 -Reliable $true -LogVariance 0.55 -Label 'convert'

New-Trace -Name 'keep_invalid' -Text 'hello' -StartMs 8000 -GapsMs @(80, 80, 80, 80) `
    -ShiftGapMs 150 -Letters 'hello' -RunText 'hello' -Reliable $false -LogVariance 0.0 -Label 'keep_english'

New-Trace -Name 'keep_uppercase' -Text 'NiHao' -StartMs 9000 -GapsMs @(80, 80, 80, 80) `
    -ShiftGapMs 120 -Letters 'NiHao' -RunText 'NiHao' -Reliable $false -LogVariance 0.0 -Label 'keep_english'

# Interactive conversion owns only a suffix that ends at the caret; a trailing
# symbol means there is no suffix to hand to the candidate window.
New-Trace -Name 'keep_trailing_symbol' -Text 'nihao,metrics.' -StartMs 10000 `
    -GapsMs @(80, 80, 80, 80, 80, 80, 80, 80, 80, 80, 80, 80, 80) `
    -ShiftGapMs 150 -Letters 'nihaometrics' -RunText 'nihao,metrics.' -Reliable $false -LogVariance 0.0 -Label 'keep_english'

New-Trace -Name 'keep_symbols' -Text 'c++' -StartMs 11000 -GapsMs @(80, 80) `
    -ShiftGapMs 150 -Letters 'c' -RunText 'c++' -Reliable $false -LogVariance 0.0 -Label 'keep_english'

# A bare Shift tap with no preceding key: switch modes, never delete.
New-Trace -Name 'keep_empty_switch' -Text '' -StartMs 12000 -ShiftGapMs 300 `
    -Letters '' -RunText '' -Reliable $false -LogVariance 0.0 -Label 'keep_english' -NoPreviousKey

Write-Host "wrote intent evaluation synthetic traces to $out"
