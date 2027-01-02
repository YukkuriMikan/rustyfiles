# Run only the staged portable build and a single self-contained UI test in a fresh Windows Sandbox.
[CmdletBinding()]
param(
    [string]$PortableDir,
    [string]$TestScript,
    [ValidateRange(30,3600)][int]$TimeoutSeconds = 300,
    [switch]$PrepareOnly
)
$ErrorActionPreference = 'Stop'
if (!$PortableDir) { $PortableDir = "$PSScriptRoot\..\target\rustyfiles-portable" }
if (!$TestScript) { $TestScript = "$PSScriptRoot\sandbox\smoke.ps1" }
# The inbox client may still be running while the Store CLI lists no environments.
# WindowsSandboxServer itself runs for an empty list and does not indicate a guest.
if (!$PrepareOnly) {
    if (Get-Process -Name 'WindowsSandbox','WindowsSandboxClient','vmmemSandbox' -ErrorAction SilentlyContinue) {
        throw 'Windows Sandbox is already in use. No test started.'
    }
    $cli = (Get-Command wsb.exe -CommandType Application -ErrorAction SilentlyContinue).Source
    if (!$cli) { throw 'Windows Sandbox CLI missing. Finish client setup or use -PrepareOnly to generate a .wsb file.' }
    $list = & $cli list --raw
    if ($LASTEXITCODE -ne 0) { throw 'Cannot list Windows Sandbox sessions.' }
    $sessions = ($list -join [Environment]::NewLine | ConvertFrom-Json).WindowsSandboxEnvironments
    if ($null -eq $sessions -or $sessions.Count -ne 0) { throw 'Cannot confirm that Windows Sandbox is free. No test started.' }
}

$id = [guid]::NewGuid().ToString()
$run = [IO.Path]::GetFullPath("$PSScriptRoot\..\target\sandbox\$id")
$inputDir = Join-Path $run 'input'
$outputDir = Join-Path $run 'results'
New-Item -ItemType Directory -Path "$inputDir\app\current",$outputDir | Out-Null

# A portable directory can contain real settings and backups. Never expose the directory itself.
$files = '.portable','rustyfiles.exe','Update.exe','current\LICENSE','current\sq.version',
    'current\rustyfiles.exe','current\directlook.exe','current\rustyfiles-shellguard.exe',
    'current\rustyfiles-elevated.exe','current\rustyfiles_dialog.dll'
$hashes = [ordered]@{}
foreach ($relative in $files) {
    $source = Get-Item -LiteralPath (Join-Path $PortableDir $relative) -Force
    if ($source.PSIsContainer -or ($source.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Expected a regular file: $relative"
    }
    $target = Join-Path "$inputDir\app" $relative
    $hashes[$relative] = (Get-FileHash -LiteralPath $source.FullName).Hash
    [IO.File]::Copy($source.FullName, $target)
    if ((Get-FileHash -LiteralPath $target).Hash -ne $hashes[$relative]) { throw "Copy mismatch: $relative" }
}
if ([IO.Path]::GetExtension($TestScript) -ne '.ps1') { throw 'Specify a standalone PowerShell test.' }
[IO.File]::Copy((Get-Item -LiteralPath $TestScript).FullName, "$inputDir\test.ps1")
[IO.File]::Copy("$PSScriptRoot\sandbox\guest.ps1", "$inputDir\guest.ps1")
@{ id=$id; hostName=$env:COMPUTERNAME; files=$hashes; testHash=(Get-FileHash -LiteralPath "$inputDir\test.ps1").Hash } |
    ConvertTo-Json | Set-Content -LiteralPath "$inputDir\build.json" -Encoding UTF8
$config = @"
<Configuration>
  <Networking>Disable</Networking>
  <ClipboardRedirection>Disable</ClipboardRedirection>
  <AudioInput>Disable</AudioInput>
  <VideoInput>Disable</VideoInput>
  <PrinterRedirection>Disable</PrinterRedirection>
  <MappedFolders>
    <MappedFolder>
      <HostFolder>$([Security.SecurityElement]::Escape($inputDir))</HostFolder>
      <SandboxFolder>C:\RfInput</SandboxFolder><ReadOnly>true</ReadOnly>
    </MappedFolder>
    <MappedFolder>
      <HostFolder>$([Security.SecurityElement]::Escape($outputDir))</HostFolder>
      <SandboxFolder>C:\RfResults</SandboxFolder><ReadOnly>false</ReadOnly>
    </MappedFolder>
  </MappedFolders>
  <LogonCommand>
    <Command>powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -WindowStyle Hidden -File C:\RfInput\guest.ps1</Command>
  </LogonCommand>
</Configuration>
"@
$config | Set-Content -LiteralPath "$run\RustyFiles.wsb" -Encoding UTF8
Write-Output "Sandbox run: $run"
if ($PrepareOnly) { return }

# Create a fresh guest with our own ID. Never connect to or stop a pre-existing sandbox.
$created = & $cli start --id $id --config ($config -replace '>\s+<','><') --raw
if ($LASTEXITCODE -ne 0) { throw "Sandbox failed to start: $created" }
try {
    $list = & $cli list --raw
    if ($LASTEXITCODE -ne 0 -or !($list -match $id)) { throw 'Sandbox ID not confirmed.' }
    # GPUI and LogonCommand need the guest desktop session.
    Start-Process -FilePath $cli -ArgumentList 'connect','--id',$id -WindowStyle Hidden
    $deadline = [DateTime]::UtcNow.AddSeconds($TimeoutSeconds)
    while (!(Test-Path -LiteralPath "$outputDir\result.json")) {
        if ([DateTime]::UtcNow -gt $deadline) { throw "Guest timeout. See $outputDir" }
        Start-Sleep -Milliseconds 500
    }
    $result = Get-Content -LiteralPath "$outputDir\result.json" -Raw -Encoding UTF8 | ConvertFrom-Json
    if ($result.id -ne $id -or $result.status -ne 'passed' -or $result.exeHash -ne $hashes['current\rustyfiles.exe']) {
        throw "Guest test failed: $($result.error). See $outputDir"
    }
} finally {
    & $cli stop --id $id
    if ($LASTEXITCODE -ne 0) { throw "Check Windows Sandbox $id. The stop command failed." }
}
Write-Output "PASS $TestScript ($($result.version)). Results: $outputDir"
