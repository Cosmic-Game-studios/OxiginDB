#requires -Version 7.2
# Supply two builds of the same examples/query_bench.rs. Each invocation
# creates, reopens and checks a new Paged file and a new Classic file.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Baseline,
    [Parameter(Mandatory)][string]$Candidate,
    [string]$WorkRoot = [IO.Path]::GetTempPath()
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath $WorkRoot).ProviderPath
$dir = Join-Path $root ('query-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $dir | Out-Null
$result = Join-Path $dir 'results.csv'
$source = @{ baseline = $Baseline; candidate = $Candidate }
$hash = @{}
foreach ($build in 'baseline','candidate') {
    $runner = Join-Path $dir "$build.exe"
    Copy-Item -LiteralPath $source[$build] -Destination $runner
    $hash[$build] = (Get-FileHash -LiteralPath $runner).Hash
    Write-Host "$build SHA-256 $($hash[$build])"
}
if ($hash.baseline -eq $hash.candidate) { throw 'Both input executables are identical.' }

$oldTemp, $oldTmp = $env:TEMP, $env:TMP
try {
    $env:TEMP = $env:TMP = $dir
    $records = foreach ($pair in 1..6) {
        $builds = if ($pair % 2) { 'baseline','candidate' } else { 'candidate','baseline' }
        $position = 0
        $counts = @{}
        foreach ($build in $builds) {
            $position++
            Write-Host "Pair $pair of 6, position $position, $build"
            $lines = & "$dir/$build.exe"
            if ($LASTEXITCODE) { throw "Failed pair $pair ($build)." }
            $rows = $lines | ConvertFrom-Csv
            if ($rows.Count -ne 12) { throw "Incomplete run in pair $pair ($build)." }
            foreach ($row in $rows) {
                $key = "$($row.store)/$($row.case)"
                $checked = "$($row.calls)/$($row.rows_checked)"
                if ($position -eq 1) {
                    $counts.Add($key, $checked)
                } elseif ($counts[$key] -ne $checked) {
                    throw "Mismatched call or result counts for $key."
                } else {
                    $counts.Remove($key)
                }
                if ([long]$row.min_ns -le 0 -or
                    [long]$row.min_ns -gt [long]$row.p50_ns -or
                    [long]$row.p50_ns -gt [long]$row.p95_ns -or
                    [long]$row.p95_ns -gt [long]$row.max_ns) {
                    throw "Inconsistent percentiles for $key in pair $pair ($build)."
                }
                $fields = [ordered]@{pair = $pair; position = $position; build = $build}
                foreach ($field in $row.PSObject.Properties) {
                    $fields[$field.Name] = $field.Value
                }
                [pscustomobject]$fields
            }
        }
    }
    $records | Export-Csv -LiteralPath $result -Encoding utf8 -NoClobber
    Write-Output $result
} finally {
    $env:TEMP = $oldTemp
    $env:TMP = $oldTmp
}
