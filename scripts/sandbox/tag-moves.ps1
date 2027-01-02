# Run with scripts/test-sandbox.ps1 -TestScript scripts/sandbox/tag-moves.ps1.
$ErrorActionPreference = 'Stop'
if ($PSScriptRoot -ne (Split-Path -Parent $env:RF_TEST_ROOT) -or $env:RF_TEST_RESULTS -ne 'C:\RfResults' -or !$env:RF_TEST_EXE -or
    $env:RUSTYFILES_MULTI_INSTANCE -ne '1' -or $env:RUSTYFILES_INSTANCE -notlike 'sandbox-*' -or
    $env:RF_TEST_ROOT -ne (Join-Path $env:TEMP ("RustyFiles-" + $env:RUSTYFILES_INSTANCE.Substring(8) + "\fixtures")) -or
    $env:RUSTYFILES_CONFIG_DIR -ne (Join-Path $PSScriptRoot 'config')) {
    throw 'This test requires a fresh Windows Sandbox.'
}

function Invoke-TagRequest([hashtable]$Request, [switch]$Apply) {
    $info = [Diagnostics.ProcessStartInfo]::new()
    $info.FileName = $env:RF_TEST_EXE
    $info.Arguments = '--tags --json'
    if ($Apply) { $info.Arguments += ' --apply' }
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardInput = $true
    $info.RedirectStandardOutput = $true
    $info.StandardOutputEncoding = $utf8
    $process = [Diagnostics.Process]::Start($info)
    try {
        $read = $process.StandardOutput.ReadToEndAsync()
        $bytes = $utf8.GetBytes((ConvertTo-Json -InputObject $Request -Depth 6 -Compress))
        $process.StandardInput.BaseStream.Write($bytes,0,$bytes.Length)
        $process.StandardInput.Close()
        if (!$process.WaitForExit(25000)) { throw 'CLI timeout' }
        $answer = ConvertFrom-Json -InputObject ($read.GetAwaiter().GetResult())
        if ($process.ExitCode -ne 0 -or !$answer.ok) { throw "Tag query failed: $($answer.error)" }
        $answer
    } finally { $process.Dispose() }
}

function Start-Manager {
    $script:app = Start-Process -FilePath $env:RF_TEST_EXE -ArgumentList ('"' + $env:RF_TEST_ROOT + '"') -PassThru
    for ($i=0; $i -lt 200; $i++) {
        Start-Sleep -Milliseconds 120
        $app.Refresh()
        if ($app.MainWindowTitle -like '*fixtures*') { return }
    }
    throw 'Folder failed to open'
}

function Stop-Manager {
    if ($app -and !$app.HasExited) {
        if (!$app.CloseMainWindow() -or !$app.WaitForExit(15000)) { throw 'Guest did not exit normally' }
    }
}

function Test-Assignment([string]$Path, [string]$Ids) {
    $r = Invoke-TagRequest @{op='get';paths=@($Path)}
    $found = $r.data.items[0].ids -join ','
    if ($found -ne $Ids) { throw "Expected [$Ids] on $Path, got [$found]" }
    "OK [$Ids] $Path"
}

$utf8 = [Text.UTF8Encoding]::new($false)
$dir = $env:RF_TEST_ROOT
$conf = $env:RUSTYFILES_CONFIG_DIR
@('language = "en"', 'quick_setup_closed = true', 'adaptive_offered = true', 'star_asked = true',
  'auto_update = false', 'run_in_background = false', 'dock_enabled = false', 'restore_session = false') |
    Set-Content -LiteralPath "$conf\settings.toml" -Encoding ascii
[void][IO.Directory]::CreateDirectory("$dir\old")
[IO.File]::WriteAllText("$dir\old\one.txt",'original')
$seed = @{defs=@(@{id=1;name='Group';color=0xabcdef},@{id=2;name='Child';color=0x118833})
    parents=@{'2'=1};next_id=3;items=@{folder=@{path="$dir\old";tags=@(1)};item=@{path="$dir\old\one.txt";tags=@(2)}}}
[IO.File]::WriteAllText("$conf\tags.json",($seed | ConvertTo-Json -Depth 6),$utf8)
$hash = (Get-FileHash -LiteralPath "$conf\tags.json").Hash
try {
    Start-Manager
    $list = Invoke-TagRequest @{op='list'}
    if ($list.data.total -ne 2 -or $list.data.items[1].parent -ne 1) { throw 'Import failed' }
    if (![IO.File]::Exists("$conf\tags.sqlite3")) { throw 'Missing database' }
    Test-Assignment "$dir\old\one.txt" '2'
    [IO.Directory]::Move("$dir\old","$dir\renamed")
    [void][IO.Directory]::CreateDirectory("$dir\old")
    [IO.File]::WriteAllText("$dir\old\one.txt",'replacement')
    Test-Assignment "$dir\old\one.txt" ''
    Test-Assignment "$dir\renamed" '1'
    Test-Assignment "$dir\renamed\one.txt" '2'
    [IO.File]::Copy("$dir\renamed\one.txt","$dir\copy.txt")
    Test-Assignment "$dir\copy.txt" ''
    # A PowerShell pipeline may pass the sole path as a JSON string.
    $one = @{op='assign';id=2;paths="$dir\copy.txt"}
    if ((Invoke-TagRequest $one).applied) { throw 'Single path dry run wrote tags' }
    Test-Assignment "$dir\copy.txt" ''
    if ((Invoke-TagRequest $one -Apply).data.affected -ne 1) { throw 'Single path assign failed' }
    $scalar = Invoke-TagRequest @{op='get';paths="$dir\copy.txt"}
    if ($scalar.data.items.Count -ne 1 -or ($scalar.data.items[0].ids -join ',') -ne '2') { throw 'Single path get failed' }
    $one.op = 'unassign'
    if ((Invoke-TagRequest $one -Apply).data.affected -ne 1) { throw 'Single path unassign failed' }
    Test-Assignment "$dir\copy.txt" ''
    $change = @{op='assign';id=1;paths=@("$dir\renamed\one.txt")}
    if ((Invoke-TagRequest $change).applied) { throw 'Dry run wrote tags' }
    Test-Assignment "$dir\renamed\one.txt" '2'
    if (!(Invoke-TagRequest $change -Apply).applied) { throw 'Assign failed' }
    $star = @{op='favorite';paths="$dir\renamed\one.txt"}
    if ((Invoke-TagRequest $star).applied -or (Invoke-TagRequest @{op='favorites'}).data.total -ne 0) { throw 'Favorite dry run wrote tags' }
    if (!(Invoke-TagRequest $star -Apply).applied) { throw 'Favorite failed' }
    $new = (Invoke-TagRequest @{op='create';name='temp-merge'} -Apply).data.id
    $empty = (Invoke-TagRequest @{op='create';name='temp-empty'} -Apply).data.id
    $audit = Invoke-TagRequest @{op='maintenance'}
    if ($audit.applied -or $audit.changed -or !($audit.data.items | Where-Object { $_.kind -eq 'empty' -and $_.id -eq $empty })) {
        throw 'Read-only maintenance did not report unused tag'
    }
    $batch = @{op='batch';commands=@(@{op='edit';id=$empty;name='renamed-temp'},@{op='move';id=$empty;target=@{into=1}})}
    $plan = Invoke-TagRequest $batch
    if (!$plan.changed -or $plan.applied -or $plan.data.results.Count -ne 2) { throw 'Batch preview failed' }
    if (!(Invoke-TagRequest $batch -Apply).applied) { throw 'Batch apply failed' }
    $updated = (Invoke-TagRequest @{op='list'}).data.items | Where-Object { $_.id -eq $empty }
    if ($updated.name -ne 'renamed-temp' -or $updated.parent -ne 1) { throw 'Batch readback failed' }
    if (!(Invoke-TagRequest @{op='assign';id=$new;paths=$star.paths} -Apply).applied) { throw 'Extra assignment failed' }
    $merge = @{op='merge';id=$new;into=2}
    if ((Invoke-TagRequest $merge).data.duplicates -ne 1) { throw 'Incorrect merge preview' }
    Test-Assignment $star.paths "2,1,$new"
    if (!(Invoke-TagRequest $merge -Apply).applied) { throw 'Merge failed' }
    if (!(Invoke-TagRequest @{op='delete';id=$empty} -Apply).applied) { throw 'Empty tag deletion failed' }
    Stop-Manager
    [IO.File]::Move("$dir\renamed\one.txt","$dir\offline.txt")
    Start-Manager
    Test-Assignment "$dir\offline.txt" '2,1'
    $found = Invoke-TagRequest @{op='favorites';id=1}
    if ($found.data.total -ne 1 -or $found.data.items[0].path -ne "$dir\offline.txt") { throw 'Favorite did not follow the file' }
    if (!(Invoke-TagRequest @{op='unfavorite';paths="$dir\offline.txt"} -Apply).applied) { throw 'Unfavorite failed' }
    Test-Assignment "$dir\offline.txt" '2,1'
    Test-Assignment "$dir\renamed\one.txt" ''
    Test-Assignment "$dir\old\one.txt" ''
    if ((Get-FileHash -LiteralPath "$conf\tags.json").Hash -ne $hash) { throw 'Legacy JSON modified' }
    if ([IO.File]::ReadAllText("$dir\offline.txt") -ne 'original') { throw 'File changed' }
} finally { Stop-Manager }
