#requires -Version 7.2
<#
Compare two standalone Release builds of examples/contention.rs.
The binaries receive no user database paths. All fixtures are temporary.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Baseline,
    [Parameter(Mandatory)][string]$Candidate,
    [string]$WorkRoot = [IO.Path]::GetTempPath()
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath $WorkRoot).ProviderPath
$dir = Join-Path $root ('contention-' + [guid]::NewGuid().ToString('N'))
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
    $results = foreach ($pair in 1..6) {
        $builds = if ($pair % 2) { 'baseline','candidate' } else { 'candidate','baseline' }
        $position = 0
        foreach ($build in $builds) {
            $position++
            Write-Host "Pair $pair of 6, position $position, $build"
            $lines = & "$dir/$build.exe"
            if ($LASTEXITCODE) { throw "Failed pair $pair ($build)." }
            $rows = $lines | ConvertFrom-Csv
            if ($rows.Count -ne 18) { throw "Incomplete run in pair $pair ($build)." }
            foreach ($row in $rows) {
                if ([long]$row.p50_ns -le 0 -or
                    [long]$row.p50_ns -gt [long]$row.p95_ns -or
                    [long]$row.p95_ns -gt [long]$row.p99_ns -or
                    [long]$row.p99_ns -gt [long]$row.max_ns) {
                    throw "Invalid percentiles in pair $pair ($build)."
                }
                $fields = [ordered]@{pair = $pair; position = $position; build = $build}
                foreach ($field in $row.PSObject.Properties) {
                    $fields[$field.Name] = $field.Value
                }
                [pscustomobject]$fields
            }
        }
    }
    $results | Export-Csv -LiteralPath $result -Encoding utf8 -NoClobber
    Write-Output $result
} finally {
    $env:TEMP = $oldTemp
    $env:TMP = $oldTmp
}
