# Invoke one UTF-8 JSON command. PowerShell 5.1's default native pipeline encoding
# cannot represent every Windows filename, so use redirected UTF-8 streams.
[CmdletBinding()]
param(
    [Parameter(Position=0)] [hashtable]$Request = @{op='list'},
    [switch]$Apply,
    [string]$Exe = $env:RUSTYFILES_EXE
)
$ErrorActionPreference = 'Stop'
if (!$Exe) { $Exe = 'D:\Tools\System\RustyFiles\current\rustyfiles.exe' }
if (![IO.Path]::IsPathRooted($Exe) -or [IO.Path]::GetFileName($Exe) -ne 'rustyfiles.exe' -or
    !(Test-Path -LiteralPath $Exe -PathType Leaf)) { throw "Provide the full path to this fork's current\rustyfiles.exe." }
if ($Apply -and $Request.op -cnotin 'create','edit','move','assign','unassign','favorite','unfavorite','merge','delete','batch') {
    throw 'Use -Apply only with a tag or favorite edit.'
}
$body = ConvertTo-Json -InputObject $Request -Depth 12 -Compress
$utf8 = [Text.UTF8Encoding]::new($false)
if ($utf8.GetByteCount($body) -gt 61440) { throw 'Split the request into smaller batches.' }
$info = [Diagnostics.ProcessStartInfo]::new()
$info.FileName = $Exe
$info.Arguments = '--tags --json'
if ($Apply) { $info.Arguments += ' --apply' }
$info.UseShellExecute = $false
$info.CreateNoWindow = $true
$info.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
$info.RedirectStandardInput = $true
$info.RedirectStandardOutput = $true
$info.StandardOutputEncoding = $utf8
$process = [Diagnostics.Process]::Start($info)
try {
    $outputTask = $process.StandardOutput.ReadToEndAsync()
    $bytes = $utf8.GetBytes($body)
    $process.StandardInput.BaseStream.Write($bytes, 0, $bytes.Length)
    $process.StandardInput.Close()
    if (!$process.WaitForExit(30000)) { throw 'Timed out. Verify current tags before retrying.' }
    $text = $outputTask.GetAwaiter().GetResult()
    if (!$text) { throw 'No response. Check the running build and verify current tags before retrying.' }
    $response = ConvertFrom-Json -InputObject $text
    if ($process.ExitCode -ne 0 -or !$response.ok) { throw "RustyFiles: $($response.error)" }
    $response
} finally {
    $process.Dispose()
}
