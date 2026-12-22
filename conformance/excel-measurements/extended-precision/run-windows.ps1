# The one Windows run of dc-77u9b and dc-759hh.3 (README.md). Submits three jobs to DnaCalc's Excel
# session host, which owns Excel: the precision modules, the runtime atlas's unanswered sets, then
# the deepest expressions, which VBA might refuse. Run it through on-private-desktop.ps1.
param([Parameter(Mandatory)][string]$DnaCalc, [Parameter(Mandatory)][string]$Run)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../../..')).Path
$DnaCalc = (Resolve-Path -LiteralPath $DnaCalc).Path
$Run = [IO.Path]::GetFullPath($Run)
if (Test-Path -LiteralPath (Join-Path $Run 'atlas')) { throw 'Use a new run directory' }
[void][IO.Directory]::CreateDirectory($Run)
$submit = Join-Path $DnaCalc 'tools/excel-session/submit.ps1'
$session = Join-Path $Run 'excel-session'
$atlas = Join-Path $Run 'atlas'
& py -3 -I (Join-Path $repo 'conformance/vba-runtime-atlas/atlas.py') spec $atlas
if ($LASTEXITCODE) { throw 'atlas.py spec failed' }
$jobs = @(
    @{ spec = (Join-Path $PSScriptRoot 'spec.json'); out = (Join-Path $Run 'precision') }
    @{ spec = (Join-Path $atlas 'spec.json'); out = (Join-Path $atlas 'session-1') }
    @{ spec = (Join-Path $PSScriptRoot 'spec-deepest.json'); out = (Join-Path $Run 'deepest') }
)
$failed = @()
try {
    foreach ($job in $jobs) {
        $parameters = @{
            SpecPath = $job.spec
            OutDirectory = $job.out
            GuardSource = (Join-Path $DnaCalc 'crates/calc-xll-reference/fixture/vba/vba-job.ps1')
        } | ConvertTo-Json -Compress
        try {
            & $submit -SessionDirectory $session -Script (Join-Path $repo 'scripts/run-excel-modules-job.ps1') `
                -Parameters $parameters -Environment 'vba:precision' -TimeoutSeconds 1800
        } catch {
            $failed += "$($job.out): $($_.Exception.Message)"
            Write-Output $failed[-1]
        }
    }
} finally { & $submit -SessionDirectory $session -Stop }
if ($failed.Count) { throw ($failed -join "`n") }
