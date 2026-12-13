# Run the release executable directly. Only the test process reads the private database.
param([Parameter(Mandatory)][string] $Binary)
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'Requires a Windows desktop session' }
$exe = (Resolve-Path -LiteralPath $Binary).ProviderPath

# Windows ships SQLite. A read-only query also rejects an empty file or missing schema.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class StandaloneSmoke {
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
    if (-not $app.CloseMainWindow() -or -not $app.WaitForExit(5000) -or $app.ExitCode -ne 0) {
        throw 'Closing the release window did not exit cleanly'
    }
    if (-not [StandaloneSmoke]::Check($db)) { throw 'Expected a healthy, empty standalone database' }
    if ([IO.File]::Exists((Join-Path ([IO.Path]::GetDirectoryName($db)) 'extension-pairing-v1'))) {
        throw 'Extension pairing must be off on first launch'
    }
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
Write-Output 'PASS  standalone release, visible Windows window, clean exit and isolated SQLite database'
