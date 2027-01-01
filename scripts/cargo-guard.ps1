# Runs cargo while other builds or agents may be running on this machine:
# one cargo build at a time, 4 compiler jobs by default, no incremental cache and
# no debug info in dev/test builds. Pass a toolchain first if needed
# (scripts\cargo-guard.cmd +1.100.1 test -p rf-core). Run this through
# cargo-guard.cmd from PowerShell so `--` is not dropped by PowerShell.

# Job membership lasts for the life of the process. Never enroll the user's
# shell (or an installer that called this script) in the build job.
$commandLine = [Environment]::GetCommandLineArgs()
$fileIndex = [Array]::IndexOf($commandLine, '-File')
if ($fileIndex -lt 0 -or [IO.Path]::GetFullPath($commandLine[$fileIndex + 1]) -ne $PSCommandPath) {
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $PSCommandPath @args
    exit $LASTEXITCODE
}

if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '4' }
if (-not $env:CARGO_INCREMENTAL) { $env:CARGO_INCREMENTAL = '0' }
if (-not $env:CARGO_PROFILE_DEV_DEBUG) { $env:CARGO_PROFILE_DEV_DEBUG = '0' }
if (-not $env:CARGO_PROFILE_TEST_DEBUG) { $env:CARGO_PROFILE_TEST_DEBUG = '0' }

$CargoArgs = @($args)

# Cargo's -j counts jobs, not threads inside rustc, LLVM or the linker.
# Join the job before launching Cargo so all descendants share one CPU budget.
Add-Type -ErrorAction Stop -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;

public static class CargoBuildJob {
    [StructLayout(LayoutKind.Sequential)]
    struct CpuRateInfo { public uint Flags, Rate; }

    [DllImport("kernel32.dll", SetLastError = true)]
    static extern SafeFileHandle CreateJobObjectW(IntPtr attributes, string name);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool SetInformationJobObject(SafeFileHandle job, int type, ref CpuRateInfo info, int size);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool AssignProcessToJobObject(SafeFileHandle job, IntPtr process);

    public static void LimitCpu(uint percent) {
        const int JobObjectCpuRateControlInformation = 15;
        const uint Enable = 1, HardCap = 4;
        var rate = new CpuRateInfo { Flags = Enable | HardCap, Rate = percent * 100 };
        using (var process = Process.GetCurrentProcess())
        using (var job = CreateJobObjectW(IntPtr.Zero, null)) {
            if (job.IsInvalid ||
                !SetInformationJobObject(job, JobObjectCpuRateControlInformation, ref rate, Marshal.SizeOf(rate)) ||
                !AssignProcessToJobObject(job, process.Handle))
                throw new Win32Exception(Marshal.GetLastWin32Error());
            // The job survives closing this handle until the last member exits.
        }
    }
}
'@

$mutex = New-Object System.Threading.Mutex($false, 'Local\rustyfiles-cargo-guard')
$locked = $false
$code = 0
try {
    # (a build that was killed leaves the mutex "abandoned": the wait throws, but it is ours then)
    try {
        if (-not $mutex.WaitOne(0)) {
            Write-Host 'cargo-guard: another cargo build is running, waiting...'
            $mutex.WaitOne() | Out-Null
        }
    } catch [System.Threading.AbandonedMutexException] {}
    $locked = $true
    try {
        [CargoBuildJob]::LimitCpu(50)
    } catch {
        throw "cargo-guard: cannot enforce the CPU limit, build cancelled. $($_.Exception.GetBaseException().Message)"
    }
    try { [System.Diagnostics.Process]::GetCurrentProcess().PriorityClass = 'BelowNormal' } catch {}
    & cargo @CargoArgs 2>&1 | ForEach-Object {
        if ($_ -is [System.Management.Automation.ErrorRecord]) { Write-Host $_.Exception.Message }
        else { Write-Host $_ }
    }
    $code = $LASTEXITCODE
} finally {
    if ($locked) { try { $mutex.ReleaseMutex() } catch {} }
    $mutex.Dispose()
}
exit $code
