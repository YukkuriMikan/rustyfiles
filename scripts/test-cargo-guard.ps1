# Cargo creates its own nested Windows job. Check the guard at Cargo's entry
# point, before that nested job hides the outer job from a NULL-handle query.
param([switch]$Probe)
$ErrorActionPreference = 'Stop'
if ($Probe) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class BuildJobProbe {
    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool QueryInformationJobObject(IntPtr job, int type, [Out] uint[] info, int size, IntPtr written);
}
'@
    $cpu = [uint32[]](0, 0)
    if (-not [BuildJobProbe]::QueryInformationJobObject([IntPtr]::Zero, 15, $cpu, 8, [IntPtr]::Zero)) {
        throw 'Cannot query the build job'
    }
    if ($cpu[0] -ne (1 -bor 4) -or $cpu[1] -lt 1000 -or $cpu[1] -gt 8000) {
        throw "Expected a 10-80% hard CPU cap, got flags=$($cpu[0]) rate=$($cpu[1])"
    }
    $initial = $cpu[1]
    Start-Sleep -Seconds 5
    if (-not [BuildJobProbe]::QueryInformationJobObject([IntPtr]::Zero, 15, $cpu, 8, [IntPtr]::Zero) -or
        $cpu[0] -ne 5 -or $cpu[1] -lt 1000 -or $cpu[1] -gt 8000) { throw 'Invalid CPU cap after sampling' }
    Write-Host "cargo-guard: observed $($initial/100)% then $($cpu[1]/100)%"
    exit 37
}

Add-Type -Path (Join-Path $PSScriptRoot 'CargoBuildJob.cs')
foreach ($case in @(
    @(80, 100, 100, 0, 80),
    @(80, 100, 20, 50, 50),
    @(70, 100, 0, 20, 10),
    @(10, 100, 80, 10, 20),
    @(40, 0, 0, 0, 10)
)) {
    $got = [CargoBuildJob]::NextCap($case[0], $case[1], $case[2], $case[3])
    if ($got -ne $case[4]) { throw "Unexpected CPU cap $got for $case" }
}

$oldPath = $env:Path
$dir = New-Item -ItemType Directory -Path (Join-Path $env:TEMP ("rf-guard-" + [guid]::NewGuid()))
$shim = Join-Path $dir.FullName 'cargo.cmd'
try {
    @'
@echo off
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~1" -Probe
exit /b %errorlevel%
'@ | Set-Content -LiteralPath $shim -Encoding Ascii
    $env:Path = "$($dir.FullName);$oldPath"
    & (Join-Path $PSScriptRoot 'cargo-guard.cmd') $PSCommandPath -j 12
    if ($LASTEXITCODE -ne 37) { throw "Guard failed to apply the cap or propagate the exit code ($LASTEXITCODE)" }
    Write-Host 'cargo-guard: adaptive 10-80% hard cap and child exit code verified'
} finally {
    $env:Path = $oldPath
    Remove-Item -LiteralPath $shim -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $dir.FullName
}
exit 0
