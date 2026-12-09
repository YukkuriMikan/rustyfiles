# Called by `vpk pack --signTemplate` once for every file Velopack would sign (--signParallel 1), with the launcher's path first.
# Velopack's execution stub (`<app>_ExecutionStub.exe`) is replaced with our own launcher (crates/rf-launcher): antivirus engines
# flag Velopack's stub (issues 1200 and 1507). What this script leaves in the file is what Velopack puts into the update package,
# the Setup.exe and the portable zip's root rustyfiles.exe (measured with vpk 1.2.161 on 2026-12-08). Every other file is left as it
# is: the program files are signed before packing (SignPath) and Setup.exe after it.
param(
    [Parameter(Mandatory = $true)][string]$Launcher,
    [Parameter(Mandatory = $true)][string]$File
)
$ErrorActionPreference = 'Stop'
if ((Split-Path $File -Leaf) -like '*_ExecutionStub.exe') {
    if (-not (Test-Path $Launcher)) { throw "the launcher is missing: $Launcher (Velopack's stub would ship)" }
    Copy-Item -LiteralPath $Launcher -Destination $File -Force
    Write-Host "vpk-sign: $(Split-Path $File -Leaf) is now rustyfiles-launcher.exe"
}
