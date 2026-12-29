# Run only via scripts/test-sandbox.ps1 -TestScript scripts/sandbox/directlook-delete.ps1.
# Exercise the disposable guest's list and preview, never the host desktop.
$ErrorActionPreference = 'Stop'
if ($PSScriptRoot -ne (Split-Path -Parent $env:RF_TEST_ROOT) -or $env:RF_TEST_RESULTS -ne 'C:\RfResults' -or !$env:RF_TEST_EXE -or
    $env:RUSTYFILES_MULTI_INSTANCE -ne '1' -or $env:RUSTYFILES_INSTANCE -notlike 'sandbox-*' -or
    $env:RF_TEST_ROOT -ne (Join-Path $env:TEMP ("RustyFiles-" + $env:RUSTYFILES_INSTANCE.Substring(8) + "\fixtures"))) {
    throw 'This test requires a fresh Windows Sandbox.'
}

Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class PreviewTest {
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern void keybd_event(byte key,byte scan,uint flags,UIntPtr extra);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr h,StringBuilder t,int n);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] public static extern bool PostMessage(IntPtr h,uint msg,IntPtr key,IntPtr data);
    public delegate bool Callback(IntPtr h,IntPtr data);
    [DllImport("user32.dll")] static extern bool EnumWindows(Callback cb,IntPtr data);
    public static string Title(IntPtr h) {
        var t=new StringBuilder(512); GetWindowText(h,t,t.Capacity); return t.ToString();
    }
    public static IntPtr Find(int id,string title) {
        IntPtr found=IntPtr.Zero;
        EnumWindows((h,d)=>{
            uint pid; GetWindowThreadProcessId(h,out pid);
            if(pid!=id || !IsWindowVisible(h) || !Title(h).Contains(title)) return true;
            found=h; return false;
        },IntPtr.Zero);
        return found;
    }
}
'@

function Wait-PreviewState($test, $description) {
    $until = [DateTime]::UtcNow.AddSeconds(18)
    do {
        Start-Sleep -Milliseconds 80
        if (& $test) { return }
    } while ([DateTime]::UtcNow -lt $until)
    throw "Timed out waiting for $description. Preview title: $([PreviewTest]::Title($preview))"
}

function Send-PreviewKey([IntPtr]$handle, [int]$key, [int]$hold = 35) {
    if (!$handle -or $handle -ne [PreviewTest]::GetForegroundWindow()) { throw 'Lost focus' }
    if (![PreviewTest]::PostMessage($handle,0x100,[IntPtr]$key,[IntPtr]1)) { throw 'Key down failed' }
    if ($hold) { Start-Sleep -Milliseconds $hold }
    if (![PreviewTest]::PostMessage($handle,0x101,[IntPtr]$key,[IntPtr]0xC0000001L)) { throw 'Key up failed' }
}

# PostMessage doesn't transfer Windows' last-input ownership when answering a
# confirmation. Use a real key transition here to test foreground restoration.
function Send-GuestKey([IntPtr]$handle, [byte]$key) {
    if (!$handle -or $handle -ne [PreviewTest]::GetForegroundWindow()) { throw 'Lost focus' }
    $flags = if ($key -eq 0x2e) { 1 } else { 0 }
    [PreviewTest]::keybd_event($key,0,$flags,[UIntPtr]::Zero)
    try { Start-Sleep -Milliseconds 65 }
    finally { [PreviewTest]::keybd_event($key,0,($flags -bor 2),[UIntPtr]::Zero) }
}

function Test-PreviewResult([string]$expected, [string]$remaining, [IntPtr]$front = $preview) {
    Wait-PreviewState {
        $names = @(Get-ChildItem -LiteralPath $env:RF_TEST_ROOT -File -Filter '*.png' | Sort-Object Name)
        $ids = ($names | ForEach-Object { $_.BaseName.Substring(4) }) -join ''
        if ($ids -ne $remaining) { return $false }
        if (!$expected) { return ![PreviewTest]::IsWindowVisible($preview) }
        return [PreviewTest]::Title($preview).Contains("$expected.png") -and $front -eq [PreviewTest]::GetForegroundWindow()
    } "preview '$expected' with files '$remaining'"
    "Preview '$expected', files '$remaining'"
}

foreach ($scenario in 'permanentonly','always','list') {
    $confirmation = if ($scenario -eq 'list') { 'always' } else { $scenario }
    $focusOnOpen = if ($scenario -eq 'list') { 'false' } else { 'true' }
    @('language = "en"', 'quick_setup_closed = true', 'adaptive_offered = true', 'star_asked = true',
      'auto_update = false', 'run_in_background = false', 'dock_enabled = false', 'restore_session = false',
      'directlook_enabled = true', 'delete_to_bin = true', ('confirm_delete = "' + $confirmation + '"'),
      'default_view = "grid"', 'fast_recycle = false') | Set-Content "$env:RUSTYFILES_CONFIG_DIR\settings.toml" -Encoding ascii
    @('look_tray_icon = false', 'look_system_wide = false', ("look_focus_on_open = $focusOnOpen"), 'look_topmost = true', 'look_topmost_settled = true',
      'look_close_on_lost_focus = false') | Set-Content "$env:RUSTYFILES_CONFIG_DIR\directlook.toml" -Encoding ascii
    $image = [Drawing.Bitmap]::new(480,320)
    $graphics = [Drawing.Graphics]::FromImage($image)
    try {
        foreach ($i in 1..8) {
            $graphics.Clear([Drawing.Color]::FromArgb(80,$i*27,170))
            $image.Save("$env:RF_TEST_ROOT\item$i.png",[Drawing.Imaging.ImageFormat]::Png)
        }
    } finally { $graphics.Dispose(); $image.Dispose() }

    $main = $preview = [IntPtr]::Zero
    $app = Start-Process -FilePath $env:RF_TEST_EXE -ArgumentList ('"'+$env:RF_TEST_ROOT+'"') -PassThru
    try {
        Wait-PreviewState {
            $script:main = [PreviewTest]::Find($app.Id,'fixtures')
            return $main -ne [IntPtr]::Zero
        } 'the fixture folder'
        [void][PreviewTest]::SetForegroundWindow($main)
        Start-Sleep -Milliseconds 1200
        Send-PreviewKey $main 0x24
        Start-Sleep -Milliseconds 200
        Send-PreviewKey $main 0x20
        Wait-PreviewState {
            foreach ($p in (Get-Process -Name rustyfiles)) {
                if ($p.Id -eq $app.Id -or $p.Path -ne $env:RF_TEST_EXE) { continue }
                $script:preview = [PreviewTest]::Find($p.Id,'item1.png')
                if ($preview -ne [IntPtr]::Zero) { return $true }
            }
        } 'the first image'
        $delete = 0x2e
        $right = 0x27
        if ($scenario -eq 'list') {
            # The dialog is a sibling of the list. Release Delete over the dialog,
            # then make sure the next press still reaches the list on its own.
            Test-PreviewResult 'item1' '12345678' $main
            foreach ($id in 1,2,3) {
                Send-GuestKey $main $delete
                Start-Sleep -Milliseconds 500
                if (!(Test-Path -LiteralPath "$env:RF_TEST_ROOT\item$id.png")) { throw 'Deleted before confirmation' }
                Send-GuestKey $main 13
                Test-PreviewResult "item$($id + 1)" ('12345678'.Substring($id)) $main
            }
            [void][PreviewTest]::PostMessage($preview,0x10,[IntPtr]::Zero,[IntPtr]::Zero)
            Wait-PreviewState { ![PreviewTest]::IsWindowVisible($preview) } 'preview closure'
            continue
        }
        [void][PreviewTest]::SetForegroundWindow($preview)
        Test-PreviewResult 'item1' '12345678'
        if ($confirmation -eq 'always') {
            # Let the preview change between Delete down and up. A single press must
            # show the owner's confirmation and apply to the newly selected file.
            $remaining = '12345678'
            foreach ($id in 2,4,6) {
                Send-PreviewKey $preview $right 0
                Send-PreviewKey $preview $delete 54
                Wait-PreviewState { [PreviewTest]::GetForegroundWindow() -eq $main } "confirmation for item$id"
                if (!(Test-Path -LiteralPath "$env:RF_TEST_ROOT\item$id.png")) { throw 'Deleted before confirmation' }
                Send-GuestKey $main 13
                $remaining = $remaining.Replace([string]$id,'')
                Test-PreviewResult "item$($id + 1)" $remaining
            }
            # Leave the next picture on screen before pressing Delete again.
            foreach ($answer in 27,13) {
                Start-Sleep -Milliseconds 1800
                Send-GuestKey $preview $delete
                Wait-PreviewState { [PreviewTest]::GetForegroundWindow() -eq $main } 'confirmation for item7'
                Send-GuestKey $main $answer
                if ($answer -eq 27) { Test-PreviewResult 'item7' '13578' }
                else { Test-PreviewResult 'item8' '1358' }
            }
            [void][PreviewTest]::PostMessage($preview,0x10,[IntPtr]::Zero,[IntPtr]::Zero)
            Wait-PreviewState { ![PreviewTest]::IsWindowVisible($preview) } 'preview closure'
            continue
        }
        foreach ($key in $delete,$delete) { Send-PreviewKey $preview $key }
        Test-PreviewResult 'item3' '345678'
        foreach ($key in $delete,$right,$delete) { Send-PreviewKey $preview $key }
        Test-PreviewResult 'item6' '4678'
        foreach ($key in $right,$right,$delete,$delete) { Send-PreviewKey $preview $key }
        Test-PreviewResult 'item6' '46'
        foreach ($key in $delete,$delete) { Send-PreviewKey $preview $key }
        Test-PreviewResult '' ''
    } finally {
        if ($main) { [void][PreviewTest]::PostMessage($main,0x10,[IntPtr]::Zero,[IntPtr]::Zero) }
        if (!$app.WaitForExit(15000)) { throw 'Guest application did not exit' }
    }
}
