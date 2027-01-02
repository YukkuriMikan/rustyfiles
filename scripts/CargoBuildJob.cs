// Windows PowerShell 5.1 loads this guard before launching Cargo.
using System;
using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Threading;
using Microsoft.Win32.SafeHandles;

public sealed class CargoBuildJob : IDisposable {
    [StructLayout(LayoutKind.Sequential)]
    struct CpuRateInfo { public uint Flags, Rate; }

    [StructLayout(LayoutKind.Sequential)]
    struct Accounting {
        public long User, Kernel, PeriodUser, PeriodKernel;
        public uint Faults, Total, Active, Terminated;
    }

    struct Sample {
        public long Total, Idle, Build;
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    static extern SafeFileHandle CreateJobObjectW(IntPtr attributes, string name);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool SetInformationJobObject(SafeFileHandle job, int type, ref CpuRateInfo info, int size);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool AssignProcessToJobObject(SafeFileHandle job, IntPtr process);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool QueryInformationJobObject(SafeFileHandle job, int type, out Accounting info, int size, IntPtr written);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool GetSystemTimes(out long idle, out long kernel, out long user);

    readonly object gate = new object();
    readonly SafeFileHandle job = CreateJobObjectW(IntPtr.Zero, null);
    Timer timer;
    Sample last;
    int cap;
    bool failed;

    // GetSystemTimes includes idle time in kernel time. Subtract the whole
    // job, including compiler children which exited between two samples.
    public static int NextCap(int previous, long total, long idle, long build) {
        if (total <= 0 || idle < 0 || idle > total || build < 0) return 10;
        double other = Math.Max(0, (total - idle - build) * 100.0 / total);
        int desired = Math.Max(10, 80 - (int)Math.Ceiling(other));
        // React to competing work immediately, release capacity gradually.
        return Math.Min(desired, previous + 10);
    }

    Sample Read() {
        long idle, kernel, user;
        Accounting info;
        if (!GetSystemTimes(out idle, out kernel, out user) ||
            !QueryInformationJobObject(job, 1, out info, Marshal.SizeOf(typeof(Accounting)), IntPtr.Zero))
            throw new Win32Exception(Marshal.GetLastWin32Error());
        return new Sample { Total = kernel + user, Idle = idle, Build = info.User + info.Kernel };
    }

    void Apply(int percent) {
        if (percent == cap) return;
        const int JobObjectCpuRateControlInformation = 15;
        const uint Enable = 1, HardCap = 4;
        var info = new CpuRateInfo { Flags = Enable | HardCap, Rate = (uint)percent * 100 };
        if (!SetInformationJobObject(job, JobObjectCpuRateControlInformation, ref info, Marshal.SizeOf(info)))
            throw new Win32Exception(Marshal.GetLastWin32Error());
        cap = percent;
    }

    void Update(object unused) {
        lock (gate) {
            if (timer == null) return;
            try {
                Sample now = Read();
                Apply(NextCap(cap, now.Total - last.Total, now.Idle - last.Idle, now.Build - last.Build));
                last = now;
            } catch (Exception ex) {
                failed = true;
                // An existing cap stays in force if Windows refuses an update.
                timer.Change(Timeout.Infinite, Timeout.Infinite);
                try { Apply(10); } catch (Win32Exception) {}
                Console.Error.WriteLine("cargo-guard: CPU adjustment failed, cap={0}%: {1}", cap, ex.Message);
            }
        }
    }

    public CargoBuildJob() {
        try {
            if (job.IsInvalid) throw new Win32Exception(Marshal.GetLastWin32Error());
            Apply(10);
            using (var process = Process.GetCurrentProcess()) {
                if (!AssignProcessToJobObject(job, process.Handle))
                    throw new Win32Exception(Marshal.GetLastWin32Error());
            }
            last = Read();
            timer = new Timer(Update, null, 2000, 2000);
        } catch {
            Dispose();
            throw;
        }
    }

    public bool Failed { get { lock (gate) return failed; } }

    public void Dispose() {
        lock (gate) {
            if (timer != null) timer.Dispose();
            timer = null;
            job.Dispose();
        }
    }
}
