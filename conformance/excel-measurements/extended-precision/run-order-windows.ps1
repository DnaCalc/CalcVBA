# The Windows run of dc-ocdkd: order.py's four modules, as one job on DnaCalc's Excel session host,
# which owns Excel. Run it through on-private-desktop.ps1.
param([Parameter(Mandatory)][string]$DnaCalc, [Parameter(Mandatory)][string]$Run)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../../..')).Path
$DnaCalc = (Resolve-Path -LiteralPath $DnaCalc).Path
$Run = [IO.Path]::GetFullPath($Run)
if (Test-Path -LiteralPath (Join-Path $Run 'order')) { throw 'Use a new run directory' }
[void][IO.Directory]::CreateDirectory($Run)
$submit = Join-Path $DnaCalc 'tools/excel-session/submit.ps1'
$session = Join-Path $Run 'excel-session'
$parameters = @{
    SpecPath = (Join-Path $PSScriptRoot 'spec-order.json')
    OutDirectory = (Join-Path $Run 'order')
    GuardSource = (Join-Path $DnaCalc 'crates/calc-xll-reference/fixture/vba/vba-job.ps1')
} | ConvertTo-Json -Compress
try {
    & $submit -SessionDirectory $session -Script (Join-Path $repo 'scripts/run-excel-modules-job.ps1') `
        -Parameters $parameters -Environment 'vba:precision' -TimeoutSeconds 1800
} finally { & $submit -SessionDirectory $session -Stop }
