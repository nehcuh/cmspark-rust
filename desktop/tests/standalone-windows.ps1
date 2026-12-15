# Run the release executable directly. Only the test process reads the private database.
param(
    [Parameter(Mandatory)][string] $Binary,
    [string] $Installer
)
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'Requires a Windows desktop session' }
if ($Installer) {
    & (Join-Path $PSScriptRoot 'installer-windows.ps1') -Binary $Binary -Installer $Installer
}
$exe = (Resolve-Path -LiteralPath $Binary).ProviderPath

# Windows ships SQLite. A read-only query also rejects an empty file or missing schema.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class StandaloneSmoke {
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    static extern IntPtr FindWindowExW(IntPtr parent, IntPtr after, string className, string title);
    [DllImport("user32.dll")]
    static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32.dll")]
    public static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")]
    public static extern bool IsIconic(IntPtr window);
    public static bool OwnsWindow(IntPtr window, uint owner) {
        return GetWindowThreadProcessId(window, out uint pid) != 0 && pid == owner;
    }
    public static bool HasTrayPump(uint owner) {
        IntPtr window = IntPtr.Zero;
        while ((window = FindWindowExW(IntPtr.Zero, window, "CMspark.Native.Tray", null)) != IntPtr.Zero) {
            uint pid;
            if (GetWindowThreadProcessId(window, out pid) != 0 && pid == owner) return true;
        }
        return false;
    }
    [DllImport("winsqlite3.dll")] static extern int sqlite3_open_v2([MarshalAs(UnmanagedType.LPUTF8Str)] string path, out IntPtr db, int flags, IntPtr vfs);
    [DllImport("winsqlite3.dll")] static extern int sqlite3_prepare_v2(IntPtr db, string sql, int n, out IntPtr stmt, IntPtr tail);
    [DllImport("winsqlite3.dll")] static extern int sqlite3_step(IntPtr stmt);
    [DllImport("winsqlite3.dll")] static extern int sqlite3_finalize(IntPtr stmt);
    [DllImport("winsqlite3.dll")] static extern int sqlite3_close(IntPtr db);
    public static bool Check(string path) {
        IntPtr db = IntPtr.Zero, stmt = IntPtr.Zero;
        const string sql = @"SELECT 1 FROM pragma_integrity_check WHERE integrity_check='ok'
            AND NOT EXISTS(SELECT 1 FROM threads)
            AND NOT EXISTS(SELECT 1 FROM native_jobs)
            AND EXISTS(SELECT 1 FROM panel_activity WHERE singleton=1 AND revision=0)
            AND NOT EXISTS(SELECT 1 FROM host_files)
            AND NOT EXISTS(SELECT 1 FROM panel_documents)
            AND NOT EXISTS(SELECT 1 FROM panel_activity_images)
            AND NOT EXISTS(SELECT 1 FROM panel_personal_todos)
            AND NOT EXISTS(SELECT 1 FROM native_schedules)";
        try {
            return sqlite3_open_v2(path, out db, 1, IntPtr.Zero) == 0
                && sqlite3_prepare_v2(db, sql, -1, out stmt, IntPtr.Zero) == 0
                && sqlite3_step(stmt) == 100 && sqlite3_step(stmt) == 101;
        } finally {
            if (stmt != IntPtr.Zero) sqlite3_finalize(stmt);
            if (db != IntPtr.Zero) sqlite3_close(db);
        }
    }
}
'@

function Invoke-CMsparkClient {
    param([Diagnostics.ProcessStartInfo] $StartInfo, [int] $OwnerId, [string] $Argument)
    $StartInfo.Arguments = $Argument
    $StartInfo.RedirectStandardOutput = $true
    $client = [Diagnostics.Process]::Start($StartInfo)
    try {
        if (-not $client.WaitForExit(8000) -or $client.ExitCode -ne 0) {
            throw "Client failed to reach the running workspace ($Argument)"
        }
        $result = $client.StandardOutput.ReadToEnd()
        if ($Argument) {
            $reply = $result | ConvertFrom-Json
            if ($reply.accepted -isnot [bool] -or -not $reply.accepted -or
                $reply.pid -ne $OwnerId -or $reply.method -cne $Argument.Substring(2)) {
                throw 'Control receipt has the wrong action or owner'
            }
        }
    } finally {
        if (-not $client.HasExited) { $client.Kill($true) }
        $client.Dispose()
    }
}

function Wait-CMsparkWindow {
    param([Diagnostics.Process] $Owner, [IntPtr] $Window, [bool] $Visible)
    # ShowWindowAsync queues both transitions. A hidden window disappears
    # from Process.MainWindowHandle, so verify ownership on the saved HWND.
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ($true) {
        $Owner.Refresh()
        if ($Owner.HasExited -or -not [StandaloneSmoke]::OwnsWindow($Window, $Owner.Id)) {
            throw 'Closing the workspace destroyed or replaced the original window'
        }
        if ([StandaloneSmoke]::IsWindowVisible($Window) -eq $Visible -and
            -not [StandaloneSmoke]::IsIconic($Window)) { break }
        if ($timer.ElapsedMilliseconds -ge 5000) { throw "Workspace did not change visibility to $Visible" }
        Start-Sleep -Milliseconds 50
    }
    if (-not [StandaloneSmoke]::HasTrayPump($Owner.Id)) { throw 'Tray pump disappeared' }
    if ($Visible -and ($Owner.MainWindowHandle -ne $Window -or
        $Owner.MainWindowTitle -cne 'CMspark' -or -not $Owner.Responding)) {
        throw 'Restored window is no longer the responsive main workspace'
    }
}

$sandbox = [IO.Directory]::CreateTempSubdirectory('cmspark-native-').FullName
$app = $null
try {
    $start = [Diagnostics.ProcessStartInfo]::new($exe, '--companion')
    $start.UseShellExecute = $false
    $start.WorkingDirectory = $sandbox
    foreach ($key in 'USERPROFILE','HOME','APPDATA','LOCALAPPDATA','TEMP','TMP') {
        $start.Environment[$key] = [IO.Directory]::CreateDirectory((Join-Path $sandbox $key)).FullName
    }
    $db = Join-Path ($start.Environment['LOCALAPPDATA']) 'CMspark Native\conversations.sqlite3'
    $app = [Diagnostics.Process]::Start($start)
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while ($true) {
        $app.Refresh()
        if ($app.HasExited) { throw "Early exit ($($app.ExitCode))" }
        $hwnd = $app.MainWindowHandle
        if ($hwnd -ne [IntPtr]::Zero -and $app.MainWindowTitle -ceq 'CMspark' -and [IO.File]::Exists($db)) { break }
        if ($clock.Elapsed.TotalSeconds -ge 15) { throw 'Missing visible CMspark window or isolated database' }
        Start-Sleep -Milliseconds 100
    }
    Start-Sleep -Seconds 1
    if (Get-CimInstance Win32_Process -Filter "ParentProcessId=$($app.Id)") { throw 'Unexpected child process' }
    $app.Refresh()
    if ($app.HasExited -or $app.MainWindowHandle -ne $hwnd -or $app.MainWindowTitle -cne 'CMspark' -or -not $app.Responding) {
        throw 'Release window disappeared or stopped responding'
    }
    if (-not [StandaloneSmoke]::HasTrayPump($app.Id)) {
        throw 'No notification-area message pump for the standalone owner'
    }
    # None of these invocations should create another window or touch the
    # actual user profile. The control receipt must belong to this process.
    foreach ($arg in '--status', '', '--show') {
        Invoke-CMsparkClient $start $app.Id $arg
        $app.Refresh()
        if ($app.HasExited -or $app.MainWindowHandle -ne $hwnd) { throw 'Original window was replaced' }
    }
    $start.RedirectStandardOutput = $false
    $start.Arguments = '--install-user'
    $install = [Diagnostics.Process]::Start($start)
    try {
        if (-not $install.WaitForExit(8000) -or $install.ExitCode -ne 1) {
            throw 'An active workspace must block replacement'
        }
    } finally {
        if (-not $install.HasExited) { $install.Kill($true) }
        $install.Dispose()
    }
    if (-not $app.CloseMainWindow()) { throw 'Could not request main-window close' }
    Wait-CMsparkWindow $app $hwnd $false
    Invoke-CMsparkClient $start $app.Id '--status'
    Wait-CMsparkWindow $app $hwnd $false
    Invoke-CMsparkClient $start $app.Id '--show'
    Wait-CMsparkWindow $app $hwnd $true
    Invoke-CMsparkClient $start $app.Id '--stop'
    if (-not $app.WaitForExit(5000) -or $app.ExitCode -ne 0) {
        throw 'Authenticated stop did not exit cleanly'
    }
    if ([StandaloneSmoke]::HasTrayPump($app.Id)) { throw 'Notification-area pump was not released' }
    if ([IO.File]::Exists((Join-Path ([IO.Path]::GetDirectoryName($db)) 'native-control-v1'))) {
        throw 'Stale control receipt after shutdown'
    }
    if (-not [StandaloneSmoke]::Check($db)) { throw 'Expected a healthy, empty standalone database' }
    if ([IO.File]::Exists((Join-Path ([IO.Path]::GetDirectoryName($db)) 'extension-pairing-v1'))) {
        throw 'Extension pairing must be off on first launch'
    }
    & (Join-Path $PSScriptRoot 'window-controls.ps1') -Binary $exe -Sandbox $sandbox
} finally {
    try {
        if ($app -and -not $app.HasExited) {
            $app.Kill($true)
            if (-not $app.WaitForExit(5000)) { throw 'Could not stop the owned process' }
        }
    } finally {
        if ($app) { $app.Dispose() }
        Remove-Item -LiteralPath $sandbox -Recurse -Force
    }
}
Write-Output 'PASS  standalone release, Windows tray, authenticated relaunch, close to background, same-window restore, clean stop and isolated SQLite database'
