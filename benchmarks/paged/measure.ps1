#requires -Version 7.2
<#
Run from the repository root after building the release example. Only a
new random directory beneath WorkRoot is used for database files.
#>
[CmdletBinding()]
param(
    [string]$Executable = 'target/release/examples/paged_lab.exe',
    [string]$WorkRoot = [IO.Path]::GetTempPath(),
    [switch]$KeepFixtures
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'This sampler uses Windows process counters.' }

$source = (Resolve-Path -LiteralPath $Executable).ProviderPath
$root = (Resolve-Path -LiteralPath $WorkRoot).ProviderPath
$folder = Join-Path $root ('paged-lab-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $folder | Out-Null
$runner = Join-Path $folder 'paged_lab.exe'
Copy-Item -LiteralPath $source -Destination $runner
$output = Join-Path $folder 'results.csv'
Write-Host "Working directory: $folder"

function Measure-DatabaseProcess {
    param([string]$Mode, [int]$Round, [int]$Position)
    $job = if ($Round -eq 0) { 'populate' } else { 'read' }
    $stages = if ($Round -eq 0) { 'populate' } else { 'reopen','count','range','sum','scan','close' }
    $info = [Diagnostics.ProcessStartInfo]::new()
    $info.FileName = $runner
    $info.WorkingDirectory = $folder
    $info.Arguments = "$job $Mode $Mode.oxdb --sync"
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardInput = $true
    $info.StandardOutputEncoding = [Text.Encoding]::UTF8
    $info.StandardInputEncoding = [Text.UTF8Encoding]::new($false)
    $child = [Diagnostics.Process]::Start($info)
    try {
        $maxPrivate = [long]0
        $samples = 0
        foreach ($stage in $stages) {
            # The Rust process waits for "next" outside the timed interval.
            # Poll while it works, then always sample at the stage boundary.
            $line = $child.StandardOutput.ReadLineAsync()
            do {
                $finished = $line.Wait(5)
                if ($finished -and $null -eq $line.Result) {
                    throw "Runner stopped before reporting $Mode $stage."
                }
                $child.Refresh()
                $privateBytes = $child.PrivateMemorySize64
                $maxPrivate = [Math]::Max($maxPrivate, $privateBytes)
                $samples++
            } until ($finished)
            $data = $line.Result | ConvertFrom-Json
            if ($data.stage -ne $stage) { throw "Expected $stage, got $($data.stage)." }
            [pscustomobject][ordered]@{
                round = $Round
                position = $Position
                mode = $Mode
                stage = $stage
                elapsed_ns = $data.elapsed_ns
                file_bytes = $data.file_bytes
                peak_working_set_bytes = $child.PeakWorkingSet64
                peak_paged_bytes = $child.PeakPagedMemorySize64
                sampled_peak_private_bytes = $maxPrivate
                working_set_bytes = $child.WorkingSet64
                private_bytes = $privateBytes
                samples = $samples
                checked = $data.checked
                plan = $data.plan
            }
            $child.StandardInput.WriteLine('next')
        }
        $child.WaitForExit()
        if ($child.ExitCode -ne 0) { throw "Runner failed with exit code $($child.ExitCode)." }
    } finally {
        $child.StandardInput.Close()
        $child.Dispose()
    }
}

# Each configuration occupies each position twice across the six read rounds.
$orders = @(
    'classic paged4 paged16'
    'classic paged4 paged16'
    'paged4 paged16 classic'
    'paged16 classic paged4'
    'paged16 paged4 classic'
    'paged4 classic paged16'
    'classic paged16 paged4'
)
$measurements = foreach ($round in 0..6) {
    $position = 0
    foreach ($mode in $orders[$round].Split(' ')) {
        Write-Host "Round $round / $mode"
        $position++
        Measure-DatabaseProcess -Mode $mode -Round $round -Position $position
    }
}
if ($measurements.Count -ne 111) { throw 'Incomplete measurement set.' }
$measurements | Export-Csv -LiteralPath $output -Encoding utf8 -NoClobber
if (-not $KeepFixtures) {
    foreach ($name in 'classic.oxdb','paged4.oxdb','paged16.oxdb') {
        Remove-Item -LiteralPath (Join-Path $folder $name)
    }
}
Write-Output $output
