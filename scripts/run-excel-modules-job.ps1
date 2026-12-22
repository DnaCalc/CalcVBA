# Runs probe modules on an owned Excel application of DnaCalc's session host
# (tools/excel-session/submit.ps1 passes -OwnedExcel). It never starts or quits Excel and changes no
# security setting. The spec is the one scripts/run-excel-probe-session.ps1 takes:
#   {"cases":[{"id":"x","entry":"M.Run","cell":"=Run()","modules":[{"name":"M","kind":1,"path":"M.bas"}]}]}
# with module paths absolute or relative to the spec file. `cell` (optional) is a formula entered in
# A1 afterwards; its value is recorded as `cell_value`.
#
# Each case gets a new workbook, compiled through the VBE's Debug > Compile before it runs. A case
# that does not compile is not run, and nothing after it is tried: a compile error can take Excel
# down. results.json in -OutDirectory is rewritten after every case.
param(
    [Parameter(Mandatory)][string]$SpecPath,
    [Parameter(Mandatory)][string]$OutDirectory,
    # DnaCalc's job script whose dialog guard this one uses.
    [Parameter(Mandatory)][string]$GuardSource,
    [Parameter(Mandatory)]$OwnedExcel
)
$ErrorActionPreference = 'Stop'
$excel = $OwnedExcel
$SpecPath = (Resolve-Path -LiteralPath $SpecPath).Path
$specDirectory = Split-Path -Parent $SpecPath
$OutDirectory = [IO.Path]::GetFullPath($OutDirectory)
if (Test-Path -LiteralPath (Join-Path $OutDirectory 'results.json')) { throw 'Use a new output directory' }
[void][IO.Directory]::CreateDirectory($OutDirectory)

function Import-Functions([string]$Path, [string[]]$Names) {
    $tokens = $null; $errors = $null
    $ast = [Management.Automation.Language.Parser]::ParseFile($Path, [ref]$tokens, [ref]$errors)
    if ($errors.Count) { throw "$Path does not parse" }
    foreach ($name in $Names) {
        $found = $ast.Find({ param($node) $node -is [Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq $name }.GetNewClosure(), $true)
        if (-not $found) { throw "$Path has no function $name" }
        $found.Extent.Text
    }
}
. ([scriptblock]::Create((Import-Functions (Resolve-Path -LiteralPath $GuardSource).Path 'Start-DialogGuard', 'Stop-DialogGuard', 'Excel-ProcessId') -join "`n"))
. ([scriptblock]::Create((Import-Functions (Join-Path $PSScriptRoot 'excel-vba-oracle-worker.ps1') 'Get-VbeCompileControl') -join "`n"))

function Read-Module([string]$Path) {
    # Plain code for AddFromString: an exported file's header lines are dropped.
    $code = [Collections.Generic.List[string]]::new()
    $inBegin = $false
    foreach ($line in ([IO.File]::ReadAllText($Path) -split "`r?`n")) {
        if ($line -match '^VERSION ') { continue }
        if ($line -match '^BEGIN\s*$') { $inBegin = $true; continue }
        if ($inBegin) { if ($line -match '^END\s*$') { $inBegin = $false }; continue }
        if ($line -match '^Attribute VB_(Name|GlobalNameSpace|Creatable|PredeclaredId|Exposed)\b') { continue }
        $code.Add($line)
    }
    $code -join "`r`n"
}

$spec = Get-Content -Raw -LiteralPath $SpecPath -Encoding utf8 | ConvertFrom-Json
[ordered]@{ version = [string]$excel.Version; build = [string]$excel.Build } |
    ConvertTo-Json | Set-Content -LiteralPath (Join-Path $OutDirectory 'excel-environment.json') -Encoding utf8NoBOM
$results = [Collections.Generic.List[object]]::new()
$guard = Start-DialogGuard (Excel-ProcessId $excel)
try {
    foreach ($case in $spec.cases) {
        $record = [ordered]@{ id = [string]$case.id; compile_status = 'not-run'; run_value = $null; run_error = $null; cell_value = $null; dialogs = @() }
        $seen = $guard.State.dialogs.Count
        $book = $excel.Workbooks.Add()
        try {
            $first = $null
            foreach ($module in $case.modules) {
                $component = $book.VBProject.VBComponents.Add([int]$module.kind)
                $component.Name = [string]$module.name
                $target = $component.CodeModule
                # Drop the "Option Explicit" the VBE may have added itself.
                if ($target.CountOfLines -gt 0) { [void]$target.DeleteLines(1, $target.CountOfLines) }
                [void]$target.AddFromString((Read-Module ([IO.Path]::Combine($specDirectory, [string]$module.path))))
                if ($null -eq $first) { $first = $component }
            }
            [void]$book.Activate()
            $excel.VBE.MainWindow.Visible = $true
            [void]$first.CodeModule.CodePane.Show()
            $control = Get-VbeCompileControl -Vbe $excel.VBE
            if (-not $control -or -not $control.Enabled) { $record.compile_status = 'compile-disabled' }
            else {
                [void]$control.Execute()
                Start-Sleep -Milliseconds 500
                # Compile goes grey once the project is compiled.
                $record.compile_status = if ($guard.State.dialogs.Count -gt $seen -or $control.Enabled) { 'compile-error' } else { 'ok' }
            }
            $excel.VBE.MainWindow.Visible = $false
            if ($record.compile_status -eq 'ok') {
                try { $record.run_value = [string]$excel.Run("'" + $book.Name + "'!" + $case.entry) }
                catch { $record.run_error = $_.Exception.Message }
                if ($case.PSObject.Properties['cell'] -and $case.cell) {
                    try {
                        $cell = $book.Worksheets.Item(1).Range('A1')
                        $cell.Formula = [string]$case.cell
                        $record.cell_value = [string]$cell.Value2
                    } catch { $record.cell_value = 'error: ' + $_.Exception.Message }
                }
            }
        } catch { $record.run_error = $_.Exception.Message }
        finally {
            try { $excel.VBE.MainWindow.Visible = $false } catch { }
            $record.dialogs = @($guard.State.dialogs | Select-Object -Skip $seen)
            $results.Add($record)
            ConvertTo-Json -InputObject $results -Depth 8 | Set-Content -LiteralPath (Join-Path $OutDirectory 'results.json') -Encoding utf8NoBOM
            try { [void]$book.Close($false) } catch { }
        }
        if ($record.compile_status -ne 'ok') { break }
    }
} finally { [void](Stop-DialogGuard $guard) }
$bad = @($results | Where-Object { $_.compile_status -ne 'ok' -or $_.run_error })
if ($bad.Count) { throw ('Not answered: ' + (($bad | ForEach-Object { $_.id + ' ' + $_.compile_status + ' ' + $_.run_error }) -join '; ')) }
