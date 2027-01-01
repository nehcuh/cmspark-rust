param([Parameter(Mandatory=$true)][int]$BrowserPid)

# Only observe foreground ownership. Never enumerate, activate or type into
# desktop windows. Report only a change counter and whether Chrome owns
# the foreground. No window handle, other process ID or window title leaves here.
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class TestChromeFocus {
    [DllImport("user32.dll")]
    private static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")]
    private static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    private static IntPtr previous;
    private static uint changes;
    public static string Read(uint browser) {
        uint owner;
        var foreground = GetForegroundWindow();
        if (foreground != previous) { previous = foreground; changes++; }
        if (foreground == IntPtr.Zero || GetWindowThreadProcessId(foreground, out owner) == 0)
            return "unknown";
        return changes + (owner == browser ? ":browser" : ":other");
    }
}
'@
while ($true) {
    [Console]::WriteLine([TestChromeFocus]::Read($BrowserPid))
    Start-Sleep -Milliseconds 35
}
