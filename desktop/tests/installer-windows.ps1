# Test the actual release asset (bare launch, no switches), scoped to a private user tree.
param([Parameter(Mandatory)][string] $Binary, [Parameter(Mandatory)][string] $Installer)
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'Requires a Windows desktop session' }
$setupFile = (Resolve-Path -LiteralPath $Installer).ProviderPath
$expected = (Get-FileHash -LiteralPath $Binary -Algorithm SHA256).Hash
if ((Get-FileHash -LiteralPath $setupFile -Algorithm SHA256).Hash -cne $expected) {
    throw 'Setup differs from the tested portable program'
}
Add-Type -TypeDefinition @'
using System;
using System.Text;
using System.Runtime.InteropServices;
public static class WizardSmoke {
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode)]
    static extern IntPtr LoadLibraryExW(string path, IntPtr file, uint flags);
    [DllImport("kernel32.dll")]
    static extern IntPtr FindResourceW(IntPtr module, IntPtr name, IntPtr type);
    [DllImport("kernel32.dll")]
    static extern bool FreeLibrary(IntPtr module);
    public static bool HasApplicationIcon(string path) {
        var module = LoadLibraryExW(path, IntPtr.Zero, 2); // LOAD_LIBRARY_AS_DATAFILE
        if (module == IntPtr.Zero) return false;
        try {
            // GPUI requests group 1. A loose shortcut ICO alone is insufficient.
            return FindResourceW(module, new IntPtr(1), new IntPtr(14)) != IntPtr.Zero;
        } finally {
            FreeLibrary(module);
        }
    }
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    static extern IntPtr FindWindowExW(IntPtr parent, IntPtr after, string cls, string title);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern bool IsWindowEnabled(IntPtr h);
    [DllImport("user32.dll")] static extern IntPtr GetDlgItem(IntPtr h, int id);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    static extern IntPtr SendMessageTimeoutW(IntPtr h, uint msg, UIntPtr size, StringBuilder text, uint flags, uint ms, out UIntPtr result);
    [DllImport("user32.dll")]
    static extern bool PostMessageW(IntPtr h, uint msg, UIntPtr wp, IntPtr lp);
    public static IntPtr Find(uint owner) {
        var h=IntPtr.Zero;
        while ((h=FindWindowExW(IntPtr.Zero,h,"#32770","CMspark Native 安装向导"))!=IntPtr.Zero) {
            if(GetWindowThreadProcessId(h,out uint pid)!=0 && pid==owner && IsWindowVisible(h)) return h;
        }
        return IntPtr.Zero;
    }
    public static string Text(IntPtr h,int id) {
        var buffer = new StringBuilder(1024);
        var control=GetDlgItem(h,id);
        if(control==IntPtr.Zero || !IsWindowVisible(control)) return "";
        // WM_GETTEXT is marshalled across processes for standard dialog controls.
        if(SendMessageTimeoutW(control,13,(UIntPtr)1024,buffer,2,1500,out _) == IntPtr.Zero) return "";
        return buffer.ToString();
    }
    public static void Click(uint owner, int id,string caption) {
        var h=Find(owner);
        var btn=GetDlgItem(h,id);
        if(h==IntPtr.Zero || btn==IntPtr.Zero || !IsWindowEnabled(btn) || Text(h,id)!=caption ||
           !PostMessageW(btn,0x00F5,UIntPtr.Zero,IntPtr.Zero))
            throw new Exception("Missing or disabled wizard button "+id+" "+caption);
    }
}
'@

if (-not [WizardSmoke]::HasApplicationIcon($setupFile)) {
    throw 'The Windows program is missing its application icon resource'
}

function Wait-CMsparkWizardPage([Diagnostics.Process] $Wizard, [string] $Title) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while ($true) {
        if ($Wizard.HasExited) { throw "Setup exited with $($Wizard.ExitCode) waiting for $Title" }
        $hwnd = [WizardSmoke]::Find($Wizard.Id)
        if ($hwnd -ne [IntPtr]::Zero) {
            $heading = [WizardSmoke]::Text($hwnd,1001)
            if ($heading -ceq $Title) { return }
            if ($heading -ceq '操作未完成') { throw "Wizard error $([WizardSmoke]::Text($hwnd,1006))" }
        }
        if ($clock.Elapsed.TotalSeconds -gt 30) { throw "Setup stuck at '$heading', expected '$Title'" }
        Start-Sleep -Milliseconds 75
    }
}

function Invoke-CMsparkWizard([Diagnostics.ProcessStartInfo] $Info, [string] $Action) {
    $wizard = [Diagnostics.Process]::Start($Info)
    try {
        $fresh = $Action -in ('cancel','install')
        $first = if ($fresh) { '安装 CMspark Native' } else { '更新 CMspark Native' }
        Wait-CMsparkWizardPage $wizard $first
        $expectedCode = 0
        switch ($Action) {
            'cancel' {
                [WizardSmoke]::Click($wizard.Id,2,'取消')
                $expectedCode = 2
            }
            'locked' {
                [WizardSmoke]::Click($wizard.Id,1,'更新或重装')
                Wait-CMsparkWizardPage $wizard '操作未完成'
                if ([WizardSmoke]::Text([WizardSmoke]::Find($wizard.Id),1009) -notlike '*托盘*') {
                    throw 'Missing background exit instructions for a locked workspace'
                }
                [WizardSmoke]::Click($wizard.Id,2,'关闭')
                $expectedCode = 1
            }
            'uninstall' {
                [WizardSmoke]::Click($wizard.Id,1003,'卸载')
                Wait-CMsparkWizardPage $wizard '确认卸载 CMspark Native？'
                [WizardSmoke]::Click($wizard.Id,1,'返回')
                Wait-CMsparkWizardPage $wizard $first
                [WizardSmoke]::Click($wizard.Id,1003,'卸载')
                Wait-CMsparkWizardPage $wizard '确认卸载 CMspark Native？'
                [WizardSmoke]::Click($wizard.Id,1004,'确认卸载')
                Wait-CMsparkWizardPage $wizard '已卸载 CMspark Native'
                [WizardSmoke]::Click($wizard.Id,2,'完成')
            }
            default {
                $caption = if ($fresh) { '安装' } else { '更新或重装' }
                [WizardSmoke]::Click($wizard.Id,1,$caption)
                Wait-CMsparkWizardPage $wizard '已安装 CMspark Native'
                if ([WizardSmoke]::Text([WizardSmoke]::Find($wizard.Id),1) -cne '打开应用') {
                    throw 'Installed state has no visible launch action'
                }
                if ($Action -eq 'launch') {
                    [WizardSmoke]::Click($wizard.Id,1,'打开应用')
                } else {
                    [WizardSmoke]::Click($wizard.Id,2,'完成')
                }
            }
        }
        if (-not $wizard.WaitForExit(8000) -or $wizard.ExitCode -ne $expectedCode) {
            throw "Wizard did not exit correctly after $Action"
        }
    } finally {
        if (-not $wizard.HasExited) { $wizard.Kill($true); $wizard.WaitForExit() }
        $wizard.Dispose()
    }
}

$wizardDir = [IO.Directory]::CreateTempSubdirectory('cmspark-setup-').FullName
try {
    $info = [Diagnostics.ProcessStartInfo]::new($setupFile)
    $info.UseShellExecute = $false
    $info.WorkingDirectory = $wizardDir
    foreach ($key in 'USERPROFILE','HOME','APPDATA','LOCALAPPDATA','TEMP','TMP') {
        $info.Environment[$key] = [IO.Directory]::CreateDirectory((Join-Path $wizardDir $key)).FullName
    }
    $root = Join-Path $info.Environment['LOCALAPPDATA'] 'Programs\CMspark Native'
    $program = Join-Path $root 'CMsparkNative.exe'
    $link = Join-Path $info.Environment['APPDATA'] 'Microsoft\Windows\Start Menu\Programs\CMspark Native.lnk'
    $files = @($program, $link, (Join-Path $root 'installed.json'), (Join-Path $root 'CMspark.ico'))
    $data = Join-Path $info.Environment['LOCALAPPDATA'] 'CMspark Native'
    $db = Join-Path $data 'conversations.sqlite3'
    $marker = Join-Path $data 'keep.txt'
    $owned = $null
    foreach ($step in 'cancel','install','launch','locked','reinstall','uninstall') {
        Invoke-CMsparkWizard $info $step
        $installed = $step -notin ('cancel','uninstall')
        foreach ($file in $files) {
            if ([IO.File]::Exists($file) -ne $installed) { throw "Unexpected file state after $step for $file" }
        }
        if ($installed -and (Get-FileHash -LiteralPath $program -Algorithm SHA256).Hash -cne $expected) {
            throw 'Installer changed the tested executable'
        }
        if ($step -in ('cancel','install') -and [IO.File]::Exists($db)) { throw 'Wizard opened the database without consent' }
        if ($step -eq 'install') {
            $shell = New-Object -ComObject WScript.Shell
            $shortcut = $shell.CreateShortcut($link)
            try {
                if ($shortcut.TargetPath -ne $program -or $shortcut.WorkingDirectory -ne $root -or
                    ($shortcut.IconLocation -replace ',\s*0$','') -ne (Join-Path $root 'CMspark.ico')) {
                    throw 'Incorrect installed shortcut'
                }
            } finally {
                [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($shortcut)
                [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($shell)
            }
        }
        if ($step -eq 'launch') {
            $timer = [Diagnostics.Stopwatch]::StartNew()
            while ($true) {
                if (-not $owned) {
                    $owned = Get-Process -Name CMsparkNative -ErrorAction SilentlyContinue |
                        Where-Object { $_.Path -eq $program } | Select-Object -First 1
                }
                if ($owned) {
                    $owned.Refresh()
                    if ($owned.HasExited) { throw 'Installed application exited early' }
                    if ($owned.MainWindowTitle -ceq 'CMspark' -and [IO.File]::Exists($db)) {
                        # Get-Process does not own a retained kernel handle like
                        # Process.Start does. Pin it while our child is still alive
                        # so ExitCode remains queryable after the last thread exits.
                        if ($owned.Handle -eq [IntPtr]::Zero) { throw 'Missing installed process handle' }
                        break
                    }
                }
                if ($timer.Elapsed.TotalSeconds -gt 15) { throw 'Installed desktop failed to open' }
                Start-Sleep -Milliseconds 100
            }
            [IO.File]::WriteAllText($marker,'preserve this profile')
        }
        if ($step -eq 'locked') {
            $clientInfo = [Diagnostics.ProcessStartInfo]::new($program,'--stop')
            $clientInfo.UseShellExecute = $false
            $clientInfo.RedirectStandardOutput = $true
            foreach ($key in 'USERPROFILE','HOME','APPDATA','LOCALAPPDATA','TEMP','TMP') {
                $clientInfo.Environment[$key] = $info.Environment[$key]
            }
            $client = [Diagnostics.Process]::Start($clientInfo)
            try {
                if (-not $client.WaitForExit(8000)) { throw 'Installed stop client timed out' }
                if ($client.ExitCode -ne 0) { throw "Stop client exited with $($client.ExitCode)" }
                $receipt = $client.StandardOutput.ReadToEnd() | ConvertFrom-Json
                if ($receipt.pid -ne $owned.Id -or $receipt.method -cne 'stop' -or
                    $receipt.accepted -isnot [bool] -or -not $receipt.accepted) {
                    throw 'Installed stop receipt did not match the launched application'
                }
                if (-not $owned.WaitForExit(5000)) { throw 'Installed application failed to stop' }
                if ($owned.ExitCode -ne 0) { throw "Installed application exited with $($owned.ExitCode)" }
            } finally {
                if (-not $client.HasExited) { $client.Kill($true) }
                $client.Dispose()
            }
            $saved = (Get-FileHash -LiteralPath $db).Hash
        }
        if ($step -in ('reinstall','uninstall') -and
            ([IO.File]::ReadAllText($marker) -cne 'preserve this profile' -or (Get-FileHash -LiteralPath $db).Hash -cne $saved)) {
            throw 'Wizard changed the user profile'
        }
        Write-Host "Windows Setup $step passed, profile preserved"
    }
} finally {
    if ($owned) {
        if (-not $owned.HasExited) { $owned.Kill($true); $owned.WaitForExit() }
        $owned.Dispose()
    }
    Remove-Item -LiteralPath $wizardDir -Recurse -Force
}
