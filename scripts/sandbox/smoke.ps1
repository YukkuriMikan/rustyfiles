# A real guest window must enter the fixture's only folder when sent Home, Enter.
$ErrorActionPreference = 'Stop'
if (!$env:RF_TEST_EXE -or $env:RF_TEST_RESULTS -ne 'C:\RfResults' -or $env:RUSTYFILES_MULTI_INSTANCE -ne '1') {
    throw 'Use scripts/test-sandbox.ps1.'
}
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class RfGuestWindow {
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hwnd, uint msg, IntPtr key, IntPtr data);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hwnd, IntPtr dc, uint flags);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out Rect r);
    public struct Rect { public int Left, Top, Right, Bottom; }
}
'@
function Wait-RfFolder([string]$name) {
    $until = [DateTime]::UtcNow.AddSeconds(35)
    do {
        Start-Sleep -Milliseconds 300
        $app.Refresh()
        if ($app.HasExited) { throw "RustyFiles exited with $($app.ExitCode)" }
        if ($app.MainWindowHandle -and $app.MainWindowTitle -like "$name*") { return $app.MainWindowHandle }
    } while ([DateTime]::UtcNow -lt $until)
    throw "Expected $name, got $($app.MainWindowTitle)"
}
function Save-RfWindow([IntPtr]$handle, [string]$name) {
    Start-Sleep -Milliseconds 800
    $r = New-Object RfGuestWindow+Rect
    if (![RfGuestWindow]::GetWindowRect($handle,[ref]$r)) { throw 'Window not found.' }
    $image = [Drawing.Bitmap]::new(($r.Right-$r.Left),($r.Bottom-$r.Top))
    $graphics = [Drawing.Graphics]::FromImage($image)
    try {
        $dc = $graphics.GetHdc()
        try {
            if (![RfGuestWindow]::PrintWindow($handle,$dc,2)) { throw 'Window capture failed.' }
        } finally { $graphics.ReleaseHdc($dc) }
        $image.Save("$env:RF_TEST_RESULTS\$name.png",[Drawing.Imaging.ImageFormat]::Png)
    } finally { $graphics.Dispose(); $image.Dispose() }
}
@('language = "en"', 'quick_setup_closed = true', 'adaptive_offered = true', 'auto_update = false',
  'start_with_windows = false', 'run_in_background = false', 'dock_enabled = false',
  'search_index = false', 'name_index = false', 'restore_session = false', 'star_asked = true'
) | Set-Content -LiteralPath "$env:RUSTYFILES_CONFIG_DIR\settings.toml" -Encoding ascii
$folder = New-Item -ItemType Directory -Path "$env:RF_TEST_ROOT\A1"
Set-Content -LiteralPath "$($folder.FullName)\Sandbox.txt" -Value 'RustyFiles' -Encoding ascii
$app = Start-Process -FilePath $env:RF_TEST_EXE -ArgumentList ('"'+$env:RF_TEST_ROOT+'"') -PassThru
try {
    $main = Wait-RfFolder 'fixtures'
    Save-RfWindow $main 'before'
    foreach ($key in 0x24,0x0D) {
        [void][RfGuestWindow]::PostMessage($main,0x100,[IntPtr]$key,[IntPtr]1)
        [void][RfGuestWindow]::PostMessage($main,0x101,[IntPtr]$key,[IntPtr]0xC0000001L)
        Start-Sleep -Milliseconds 250
    }
    if ((Wait-RfFolder 'A1') -ne $main) { throw 'Unexpected window.' }
    Save-RfWindow $main 'after'
    Get-ChildItem -LiteralPath $folder.FullName | Select-Object Name,Length
    if (!(Test-Path -LiteralPath "$($folder.FullName)\Sandbox.txt" -PathType Leaf)) { throw 'Missing fixture.' }
    Write-Output "Entered A1 in $($app.MainWindowTitle)"
} finally {
    if (!$app.HasExited) {
        [void]$app.CloseMainWindow()
        if (!$app.WaitForExit(15000)) { throw 'Normal shutdown timed out.' }
    }
}
