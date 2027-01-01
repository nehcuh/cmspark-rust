# Occupy the Windows clipboard for a short, bounded failure test. No clipboard
# payload is read, cleared or written. Release it on the same thread that opened it.
param([ValidateRange(1,30)][int]$Seconds = 12)
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Threading;
public static class ClipboardBusyFixture {
    [DllImport("user32.dll")] static extern bool OpenClipboard(IntPtr owner);
    [DllImport("user32.dll")] static extern bool CloseClipboard();
    [DllImport("user32.dll")] static extern uint GetClipboardSequenceNumber();
    [DllImport("user32.dll")] static extern IntPtr GetOpenClipboardWindow();
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr CreateWindowEx(
        uint ex, string cls, string title, uint style, int x, int y, int width, int height,
        IntPtr parent, IntPtr menu, IntPtr instance, IntPtr param);
    [DllImport("user32.dll")] static extern bool DestroyWindow(IntPtr handle);
    public static void Hold(int seconds) {
        // HWND_MESSAGE never appears on screen. Using NULL is ambiguous when
        // the application itself also passes a NULL owner handle.
        var owner = CreateWindowEx(0, "STATIC", "", 0, 0, 0, 0, 0, new IntPtr(-3),
            IntPtr.Zero, IntPtr.Zero, IntPtr.Zero);
        if (owner == IntPtr.Zero) throw new InvalidOperationException("No clipboard owner");
        try { Occupy(owner, seconds); } finally { DestroyWindow(owner); }
    }
    static void Occupy(IntPtr owner, int seconds) {
        if (!OpenClipboard(owner)) throw new InvalidOperationException("Already busy");
        try {
            uint before = GetClipboardSequenceNumber();
            if (GetOpenClipboardWindow() != owner) throw new InvalidOperationException("Not held");
            Console.WriteLine("READY clipboard occupied until {0:HH:mm:ss}", DateTime.Now.AddSeconds(seconds));
            Thread.Sleep(seconds * 1000);
            if (GetOpenClipboardWindow() != owner) throw new InvalidOperationException("Lock lost");
            if (before != GetClipboardSequenceNumber()) throw new InvalidOperationException("Clipboard changed");
        } finally { CloseClipboard(); }
        Console.WriteLine("PASS released without changes");
    }
}
'@
[ClipboardBusyFixture]::Hold($Seconds)
