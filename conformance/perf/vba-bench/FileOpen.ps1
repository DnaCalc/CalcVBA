# What the first open of a file costs just after it was written, for the ways a program can write
# and open it. Each figure is the median of nine rounds, in milliseconds. FileSteps.bas shows that
# CalcVBA waits there and Excel does not. It changes no setting.
param([string]$Folder = (Get-Location).Path)
$ErrorActionPreference = 'Stop'
$path = Join-Path $Folder 'calcvba-file-open.txt'
$rounds = 9
$shares = [ordered]@{
    'share all'  = [IO.FileShare]'ReadWrite, Delete'
    'share read' = [IO.FileShare]::Read
}
function Milliseconds([scriptblock]$Work) {
    $watch = [Diagnostics.Stopwatch]::StartNew()
    & $Work
    $watch.Elapsed.TotalMilliseconds
}
function Median([double[]]$Values) { ($Values | Sort-Object)[[int](($Values.Count - 1) / 2)].ToString('0.000', [cultureinfo]::InvariantCulture) }
"process`t$((Get-Process -Id $PID).Path)"
"bytes`twritten in`topen`tfirst open`tread`topen again"
try {
    foreach ($size in 130, 3900, 5000, 13900, 139000) {
        $bytes = [Text.Encoding]::ASCII.GetBytes((("invoice-12345`r`n" * [math]::Ceiling($size / 15))).Substring(0, $size))
        foreach ($chunk in $size, 512) {
            foreach ($share in $shares.GetEnumerator()) {
                $first = @(); $read = @(); $again = @()
                foreach ($round in 0..$rounds) {
                    $file = [IO.FileStream]::new($path, 'Create', 'ReadWrite', $share.Value, 1)
                    for ($at = 0; $at -lt $size; $at += $chunk) { $file.Write($bytes, $at, [math]::Min($chunk, $size - $at)) }
                    $file.Dispose()
                    $script:file = $null
                    $a = Milliseconds { $script:file = [IO.FileStream]::new($path, 'Open', 'Read', $share.Value, 1) }
                    $b = Milliseconds { [void]$script:file.Read($bytes, 0, $size) }
                    $script:file.Dispose()
                    $c = Milliseconds { $script:file = [IO.FileStream]::new($path, 'Open', 'Read', $share.Value, 1) }
                    $script:file.Dispose()
                    [IO.File]::Delete($path)
                    if ($round) { $first += $a; $read += $b; $again += $c }
                }
                $size, $(if ($chunk -eq $size) { 'one write' } else { '512 bytes' }), $share.Key, (Median $first), (Median $read), (Median $again) -join "`t"
            }
        }
    }
} finally {
    if ([IO.File]::Exists($path)) { [IO.File]::Delete($path) }
}
