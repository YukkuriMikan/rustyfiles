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
    if ($cpu[0] -ne (1 -bor 4) -or $cpu[1] -ne 5000) {
        throw "Expected a 50% hard CPU cap, got flags=$($cpu[0]) rate=$($cpu[1])"
    }
    exit 37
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
    Write-Host 'cargo-guard: 50% hard cap and child exit code verified'
} finally {
    $env:Path = $oldPath
    Remove-Item -LiteralPath $shim -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $dir.FullName
}
exit 0
