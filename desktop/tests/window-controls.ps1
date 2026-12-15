# Called from standalone-windows.ps1 after its first process has exited.
# Use a fresh profile. Address only our retained top-level HWND. Never move
# the system pointer, force foreground activation or inject global input.
param(
    [Parameter(Mandatory)][string] $Binary,
    [Parameter(Mandatory)][string] $Sandbox
)
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'Requires a Windows desktop session' }

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class CMsparkCaptionSmoke {
    [StructLayout(LayoutKind.Sequential)] struct RECT { public int left, top, right, bottom; }
    [StructLayout(LayoutKind.Sequential)] struct POINT { public int x, y; }
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll")] static extern IntPtr GetAncestor(IntPtr hwnd, uint flags);
    [DllImport("user32.dll")] static extern bool IsWindowEnabled(IntPtr hwnd);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] static extern bool IsIconic(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr hwnd);
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] static extern uint GetDpiForWindow(IntPtr hwnd);
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr hwnd, out RECT rect);
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr hwnd, ref POINT point);
    [DllImport("user32.dll", ExactSpelling=true, SetLastError=true)]
    static extern IntPtr SendMessageTimeoutW(IntPtr hwnd, uint message, IntPtr wParam, IntPtr lParam,
                                             uint flags, uint timeout, out IntPtr result);

    static void Check(IntPtr hwnd, uint owner) {
        if (GetWindowThreadProcessId(hwnd, out uint pid) == 0 || pid != owner ||
            GetAncestor(hwnd, 2) != hwnd || !IsWindowEnabled(hwnd) || !IsWindowVisible(hwnd) || IsIconic(hwnd))
            throw new InvalidOperationException("Caption target is not our visible, enabled workspace");
    }

    static IntPtr Pack(POINT point) {
        short x = checked((short)point.x), y = checked((short)point.y);
        return new IntPtr((y << 16) | (x & 0xffff));
    }

    static int Send(IntPtr hwnd, uint owner, uint message, int param, IntPtr point) {
        Check(hwnd, owner);
        // SMTO_BLOCK | SMTO_ABORTIFHUNG. No replay on send failure.
        if (SendMessageTimeoutW(hwnd, message, new IntPtr(param), point, 3, 1000, out IntPtr result) == IntPtr.Zero)
            throw new InvalidOperationException("Window message " + message + " failed: " + Marshal.GetLastWin32Error());
        return result.ToInt32();
    }

    // The GPUI backend maps WindowControlArea at the last mouse position.
    // Wait for a real WM_NCHITTEST match before issuing one down/up pair.
    public static int Press(IntPtr hwnd, uint owner, int rightDip, int expected) {
        IntPtr saved = SetThreadDpiAwarenessContext(new IntPtr(-4));
        if (saved == IntPtr.Zero) throw new InvalidOperationException("Cannot set thread DPI awareness");
        try {
            Check(hwnd, owner);
            uint dpi = GetDpiForWindow(hwnd);
            if (dpi == 0 || !GetClientRect(hwnd, out RECT r)) throw new InvalidOperationException("Cannot measure client");
            POINT p = new POINT {
                x = r.right - (int)Math.Round(rightDip * dpi / 96.0),
                y = r.top + (int)Math.Round(17 * dpi / 96.0)
            };
            if (p.x < r.left || p.x >= r.right || p.y < r.top || p.y >= r.bottom)
                throw new InvalidOperationException("Caption control outside client area");
            IntPtr client = Pack(p);
            if (!ClientToScreen(hwnd, ref p)) throw new InvalidOperationException("Cannot locate caption");
            IntPtr screen = Pack(p);
            Send(hwnd, owner, 0x00a0, 2, screen); // WM_NCMOUSEMOVE, HTCAPTION
            int hit = Send(hwnd, owner, 0x0084, 0, screen); // WM_NCHITTEST
            if (hit != expected) return hit;
            if (hit == 1) { // HTCLIENT: GPUI's explicit Quit button
                Send(hwnd, owner, 0x0201, 1, client);
                Send(hwnd, owner, 0x0202, 0, client);
            } else { // WM_NCLBUTTONDOWN / WM_NCLBUTTONUP
                Send(hwnd, owner, 0x00a1, hit, screen);
                Send(hwnd, owner, 0x00a2, hit, screen);
            }
            return hit;
        } finally {
            if (SetThreadDpiAwarenessContext(saved) == IntPtr.Zero)
                throw new InvalidOperationException("Cannot restore thread DPI awareness");
        }
    }
}
'@

function Invoke-CMsparkCaption {
    param([int] $RightDip, [int] $Expected)
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
        $app.Refresh()
        if ($app.HasExited -or $app.MainWindowHandle -ne $hwnd -or $app.MainWindowTitle -cne 'CMspark') {
            throw 'No matching main window for caption input'
        }
        $hit = [CMsparkCaptionSmoke]::Press($hwnd, $app.Id, $RightDip, $Expected)
        if ($hit -eq $Expected) { return }
        Start-Sleep -Milliseconds 50
    } while ($clock.ElapsedMilliseconds -lt 5000)
    throw "Caption hit test expected $Expected, received $hit"
}

function Wait-CMsparkPlacement {
    param([bool] $Minimized, [bool] $Maximized)
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
        $app.Refresh()
        if ($app.HasExited -or -not [StandaloneSmoke]::OwnsWindow($hwnd, $app.Id)) {
            throw 'The original caption target is gone'
        }
        if ([StandaloneSmoke]::IsWindowVisible($hwnd) -and
            [StandaloneSmoke]::IsIconic($hwnd) -eq $Minimized -and
            [CMsparkCaptionSmoke]::IsZoomed($hwnd) -eq $Maximized) { return }
        Start-Sleep -Milliseconds 50
    } while ($clock.ElapsedMilliseconds -lt 5000)
    throw "Workspace did not reach minimized=$Minimized maximized=$Maximized"
}

$profileRoot = [IO.Directory]::CreateDirectory((Join-Path $Sandbox 'caption')).FullName
$start = [Diagnostics.ProcessStartInfo]::new($Binary)
$start.UseShellExecute = $false
$start.WorkingDirectory = $profileRoot
foreach ($key in 'USERPROFILE','HOME','APPDATA','LOCALAPPDATA','TEMP','TMP') {
    $start.Environment[$key] = [IO.Directory]::CreateDirectory((Join-Path $profileRoot $key)).FullName
}
$dir = Join-Path ($start.Environment['LOCALAPPDATA']) 'CMspark Native'
$db = Join-Path $dir 'conversations.sqlite3'
$control = Join-Path $dir 'native-control-v1'
$app = [Diagnostics.Process]::Start($start)
try {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while ($true) {
        $app.Refresh()
        if ($app.HasExited) { throw "No-argument startup failed ($($app.ExitCode))" }
        $hwnd = $app.MainWindowHandle
        if ($hwnd -ne [IntPtr]::Zero -and $app.MainWindowTitle -ceq 'CMspark' -and
            [IO.File]::Exists($db) -and [IO.File]::Exists($control) -and [StandaloneSmoke]::HasTrayPump($app.Id)) { break }
        if ($clock.ElapsedMilliseconds -ge 15000) { throw 'Missing no-argument workspace, control, or tray' }
        Start-Sleep -Milliseconds 50
    }
    Invoke-CMsparkClient $start $app.Id '--status'
    Wait-CMsparkWindow $app $hwnd $true
    Invoke-CMsparkCaption 85 8   # minimize
    Wait-CMsparkPlacement $true $false
    Invoke-CMsparkClient $start $app.Id ''
    Wait-CMsparkWindow $app $hwnd $true
    Invoke-CMsparkCaption 51 9   # maximize
    Wait-CMsparkPlacement $false $true
    Invoke-CMsparkCaption 51 9   # restore
    Wait-CMsparkPlacement $false $false
    Invoke-CMsparkCaption 17 20  # close to tray via the caption
    Wait-CMsparkWindow $app $hwnd $false
    Invoke-CMsparkClient $start $app.Id '--status'
    Wait-CMsparkWindow $app $hwnd $false
    Invoke-CMsparkClient $start $app.Id ''
    Wait-CMsparkWindow $app $hwnd $true
    Invoke-CMsparkCaption 152 1  # fully quit via the client button
    if (-not $app.WaitForExit(5000) -or $app.ExitCode -ne 0) { throw 'Caption Quit did not exit cleanly' }
    if ([StandaloneSmoke]::HasTrayPump($app.Id) -or [IO.File]::Exists($control)) { throw 'Caption Quit left a live service' }
    if (-not [StandaloneSmoke]::Check($db)) { throw 'Caption actions changed the fresh notebook' }
    Write-Output 'PASS  no-argument launch, caption minimize/maximize/restore, tray close, same-window relaunch and explicit quit'
} finally {
    try {
        if (-not $app.HasExited) {
            $app.Kill($true)
            if (-not $app.WaitForExit(5000)) { throw 'Could not stop the owned caption test process' }
        }
    } finally {
        $app.Dispose()
    }
}
