# Guest entry point. All writes except test evidence stay on the disposable guest disk.
$ErrorActionPreference = 'Stop'
if ($PSScriptRoot -ne 'C:\RfInput') { throw 'Run scripts/test-sandbox.ps1 on the host.' }
$build = Get-Content -LiteralPath "$PSScriptRoot\build.json" -Raw -Encoding UTF8 | ConvertFrom-Json
if (!$build.hostName -or $build.hostName -eq $env:COMPUTERNAME -or
    $env:USERNAME -ne 'WDAGUtilityAccount' -or $build.id -notmatch '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$' -or
    !(Test-Path -LiteralPath 'C:\RfResults' -PathType Container)) { throw 'Expected a fresh RustyFiles sandbox.' }
$result = @{ id=$build.id; status='failed'; guest=$env:COMPUTERNAME }
$env:RF_TEST_RESULTS = 'C:\RfResults'
try {
    $dir = Join-Path $env:TEMP "RustyFiles-$($build.id)"
    $env:RUSTYFILES_CONFIG_DIR = Join-Path $dir 'config'
    $env:RUSTYFILES_MULTI_INSTANCE = '1'
    $env:RUSTYFILES_INSTANCE = "sandbox-$($build.id)"
    $env:RUSTYFILES_LOOK_INSTANCE = $env:RUSTYFILES_INSTANCE
    $env:RUSTYFILES_NO_DOCK = '1'
    $env:RF_TEST_ROOT = Join-Path $dir 'fixtures'
    New-Item -ItemType Directory -Path $env:RUSTYFILES_CONFIG_DIR,$env:RF_TEST_ROOT | Out-Null
    Copy-Item -LiteralPath "$PSScriptRoot\app" -Destination "$dir\app" -Recurse -Force
    foreach ($entry in $build.files.PSObject.Properties) {
        $path = Join-Path "$dir\app" $entry.Name
        if ((Get-FileHash -LiteralPath $path).Hash -ne $entry.Value) { throw "Guest copy mismatch: $($entry.Name)" }
    }
    $env:RF_TEST_EXE = "$dir\app\current\rustyfiles.exe"
    $result.exeHash = (Get-FileHash -LiteralPath $env:RF_TEST_EXE).Hash
    $result.version = (Get-Item -LiteralPath $env:RF_TEST_EXE).VersionInfo.ProductVersion
    Copy-Item -LiteralPath "$PSScriptRoot\test.ps1" -Destination "$dir\test.ps1"
    if ($result.exeHash -ne $build.files.'current\rustyfiles.exe' -or
        (Get-FileHash -LiteralPath "$dir\test.ps1").Hash -ne $build.testHash) { throw 'Unexpected test input.' }

    # Offline disposable guest only. Smart App Control cannot establish a
    # reputation for local builds. Leave Defender and managed policies alone.
    $policy = 'HKLM:\SYSTEM\CurrentControlSet\Control\CI\Policy'
    $setting = 'VerifiedAndReputablePolicyState'
    $state = Get-ItemPropertyValue -LiteralPath $policy -Name $setting -ErrorAction SilentlyContinue
    $result.smartAppControlBefore = $state
    if ($state -in 1,2) {
        $tool = Join-Path $env:SystemRoot 'System32\CiTool.exe'
        if (!(Test-Path -LiteralPath $tool -PathType Leaf)) { throw 'Guest does not support Smart App Control refresh.' }
        Set-ItemProperty -LiteralPath $policy -Name $setting -Value 0 -Type DWord
        & $tool -r *> "$env:RF_TEST_RESULTS\refresh.log"
        if ($LASTEXITCODE -ne 0) { throw "Guest policy refresh failed ($LASTEXITCODE)." }
        $state = Get-ItemPropertyValue -LiteralPath $policy -Name $setting
        if ($state -ne 0) { throw 'Guest Smart App Control is still active.' }
    }
    $result.smartAppControlAfter = $state
    Set-Location -LiteralPath $dir
    & "$PSHOME\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$dir\test.ps1" *> "$env:RF_TEST_RESULTS\test.log"
    if ($LASTEXITCODE -ne 0) { throw "Test exit $LASTEXITCODE" }
    $result.status = 'passed'
} catch {
    $result.error = $_.Exception.Message
} finally {
    $result | ConvertTo-Json | Set-Content -LiteralPath "$env:RF_TEST_RESULTS\result.tmp" -Encoding UTF8
    Rename-Item -LiteralPath "$env:RF_TEST_RESULTS\result.tmp" -NewName 'result.json'
}
