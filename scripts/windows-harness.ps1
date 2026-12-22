$ErrorActionPreference = "Stop"

if (-not ("EskaisRunNative" -as [type])) {
    Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;

public static class EskaisRunNative
{
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT
    {
        public int Left;
        public int Top;
        public int Right;
        public int Bottom;
    }

    private const uint KEYEVENTF_KEYUP = 0x0002;
    private const byte VK_SHIFT = 0x10;
    private const byte VK_CONTROL = 0x11;
    private const byte VK_MENU = 0x12;
    private const byte VK_SPACE = 0x20;
    private const byte VK_F12 = 0x7B;

    [DllImport("user32.dll", SetLastError = true)]
    public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);

    [DllImport("user32.dll")]
    public static extern bool SetForegroundWindow(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern IntPtr GetForegroundWindow();

    [DllImport("user32.dll")]
    public static extern bool BringWindowToTop(IntPtr hWnd);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static extern bool IsWindowVisible(IntPtr hWnd);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string className, string title);

    [DllImport("user32.dll")]
    private static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint processId);

    // `Process.MainWindowHandle` can return an internal Rune window instead of the launcher.
    public static IntPtr FindLauncher(int processId)
    {
        IntPtr window = IntPtr.Zero;
        while ((window = FindWindowEx(IntPtr.Zero, window, "RuneWindow", "EskaisRun")) != IntPtr.Zero)
        {
            uint owner;
            GetWindowThreadProcessId(window, out owner);
            if (owner == (uint)processId && IsWindowVisible(window)) return window;
        }
        return IntPtr.Zero;
    }

    [DllImport("user32.dll")]
    public static extern bool PostMessage(IntPtr hWnd, uint message, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);

    [DllImport("user32.dll")]
    private static extern void keybd_event(byte bVk, byte bScan, uint dwFlags, UIntPtr dwExtraInfo);

    [DllImport("user32.dll")]
    private static extern short VkKeyScan(char ch);

    private static void KeyDown(byte vk)
    {
        keybd_event(vk, 0, 0, UIntPtr.Zero);
    }

    private static void KeyUp(byte vk)
    {
        keybd_event(vk, 0, KEYEVENTF_KEYUP, UIntPtr.Zero);
    }

    public static void SendVirtualKey(ushort vk)
    {
        byte key = (byte)vk;
        KeyDown(key);
        KeyUp(key);
    }

    public static void SendText(string text)
    {
        foreach (char ch in text)
        {
            short mapped = VkKeyScan(ch);
            if (mapped == -1)
            {
                throw new InvalidOperationException("Character cannot be mapped by the active keyboard layout: " + ch);
            }

            byte key = (byte)(mapped & 0xff);
            byte modifiers = (byte)((mapped >> 8) & 0xff);

            if ((modifiers & 1) != 0) KeyDown(VK_SHIFT);
            if ((modifiers & 2) != 0) KeyDown(VK_CONTROL);
            if ((modifiers & 4) != 0) KeyDown(VK_MENU);

            KeyDown(key);
            KeyUp(key);

            if ((modifiers & 4) != 0) KeyUp(VK_MENU);
            if ((modifiers & 2) != 0) KeyUp(VK_CONTROL);
            if ((modifiers & 1) != 0) KeyUp(VK_SHIFT);
        }
    }

    public static void SendAltSpace()
    {
        KeyDown(VK_MENU);
        KeyDown(VK_SPACE);
        KeyUp(VK_SPACE);
        KeyUp(VK_MENU);
    }

    public static void SendAltF12()
    {
        KeyDown(VK_MENU);
        KeyDown(VK_F12);
        KeyUp(VK_F12);
        KeyUp(VK_MENU);
    }

    public static void SendChord(byte[] modifiers, ushort virtualKey)
    {
        foreach (byte modifier in modifiers)
        {
            KeyDown(modifier);
        }

        SendVirtualKey(virtualKey);

        for (int index = modifiers.Length - 1; index >= 0; index--)
        {
            KeyUp(modifiers[index]);
        }
    }
}
"@
}

Add-Type -AssemblyName System.Drawing

if (-not ("EskaisRunFrame" -as [type])) {
    Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @"
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;

public static class EskaisRunFrame
{
    // How many pixels differ. Frames of different sizes differ completely.
    public static int CountChanges(Bitmap before, Bitmap after)
    {
        if (before == null || before.Size != after.Size) return int.MaxValue;
        int[] left = Read(before);
        int[] right = Read(after);
        int changes = 0;
        for (int index = 0; index < left.Length; index++)
        {
            if (left[index] != right[index]) changes++;
        }
        return changes;
    }

    private static int[] Read(Bitmap bitmap)
    {
        Rectangle area = new Rectangle(Point.Empty, bitmap.Size);
        BitmapData data = bitmap.LockBits(area, ImageLockMode.ReadOnly, PixelFormat.Format32bppRgb);
        try
        {
            int[] pixels = new int[bitmap.Width * bitmap.Height];
            Marshal.Copy(data.Scan0, pixels, 0, pixels.Length);
            return pixels;
        }
        finally
        {
            bitmap.UnlockBits(data);
        }
    }
}
"@
}

# A blinking text cursor changes fewer pixels than this.
$script:CaretPixels = 200
# The last frame that `Wait-EskaisRunRedraw` accepted.
$script:SettledFrame = $null

function Wait-EskaisRunWindow {
    param(
        [Parameter(Mandatory = $true)]
        [System.Diagnostics.Process]$Process,
        [int]$TimeoutMs = 10000
    )

    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    while ($watch.ElapsedMilliseconds -lt $TimeoutMs) {
        if ($Process.HasExited) {
            throw "EskaisRun exited before creating a window (exit code $($Process.ExitCode))."
        }

        $window = [EskaisRunNative]::FindLauncher($Process.Id)
        if ($window -ne [IntPtr]::Zero) {
            return $window
        }

        Start-Sleep -Milliseconds 5
    }

    throw "Timed out waiting for the EskaisRun window after ${TimeoutMs}ms."
}

function Set-EskaisRunForeground {
    param([Parameter(Mandatory = $true)][IntPtr]$Handle)

    # A background process cannot always take the foreground on the first
    # attempt, so retry until Windows reports our window as foreground. Without
    # this, `CopyFromScreen` captures whatever window covers the launcher.
    [void][EskaisRunNative]::ShowWindow($Handle, 9) # SW_RESTORE
    [void][EskaisRunNative]::BringWindowToTop($Handle)
    $deadline = [DateTime]::UtcNow.AddSeconds(5)
    while ([DateTime]::UtcNow -lt $deadline) {
        [void][EskaisRunNative]::SetForegroundWindow($Handle)
        if ([EskaisRunNative]::GetForegroundWindow() -eq $Handle) {
            return
        }
        Start-Sleep -Milliseconds 50
    }
    throw "HWND $Handle could not take the focus."
}

function Send-EskaisRunText {
    param([Parameter(Mandatory = $true)][string]$Text)

    [EskaisRunNative]::SendText($Text)
}

function Send-EskaisRunKey {
    param([Parameter(Mandatory = $true)][UInt16]$VirtualKey)

    [EskaisRunNative]::SendVirtualKey($VirtualKey)
}

function Send-EskaisRunAltSpace {
    [EskaisRunNative]::SendAltSpace()
}

function Send-EskaisRunTestHotkey {
    [EskaisRunNative]::SendAltF12()
}

function Send-EskaisRunChord {
    param(
        [Parameter(Mandatory = $true)][UInt16]$VirtualKey,
        [byte[]]$Modifiers = @(0x11) # Ctrl by default
    )

    [EskaisRunNative]::SendChord($Modifiers, $VirtualKey)
}

# Asks the launcher to hide, as Alt+F4 does. It destroys the window: showing it again creates one
# with another handle.
function Hide-EskaisRunWindow {
    param([Parameter(Mandatory = $true)][IntPtr]$Handle)

    [void][EskaisRunNative]::PostMessage($Handle, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) # WM_CLOSE
}

function Wait-EskaisRunHidden {
    param([Parameter(Mandatory = $true)][System.Diagnostics.Process]$Process)

    $deadline = [DateTime]::UtcNow.AddSeconds(5)
    while ([EskaisRunNative]::FindLauncher($Process.Id) -ne [IntPtr]::Zero) {
        if ([DateTime]::UtcNow -gt $deadline) {
            throw "The launcher is still open."
        }
        Start-Sleep -Milliseconds 15
    }
}

# Waits for the launcher to take the focus by itself, without helping it.
function Wait-EskaisRunFocus {
    param([Parameter(Mandatory = $true)][IntPtr]$Handle)

    $deadline = [DateTime]::UtcNow.AddSeconds(5)
    while ([EskaisRunNative]::GetForegroundWindow() -ne $Handle) {
        if ([DateTime]::UtcNow -gt $deadline) {
            throw "The launcher opened without taking the focus."
        }
        Start-Sleep -Milliseconds 15
    }
}

function Test-EskaisRunWindowVisible {
    param([Parameter(Mandatory = $true)][IntPtr]$Handle)

    return [EskaisRunNative]::IsWindowVisible($Handle)
}

# Windows distinguishes the "Working Set - Private" performance counter from
# private bytes (commit, `PrivateMemorySize64`). Read the counter by process id.
function Get-EskaisRunWorkingSetPrivateMb {
    param([Parameter(Mandatory = $true)][System.Diagnostics.Process]$Process)

    $counter = Get-CimInstance -ClassName Win32_PerfFormattedData_PerfProc_Process `
        -Filter "IDProcess = $($Process.Id)" -ErrorAction SilentlyContinue
    if ($null -eq $counter) {
        return $null
    }
    return [Math]::Round($counter.WorkingSetPrivate / 1MB, 2)
}

function Get-EskaisRunFrame {
    param([Parameter(Mandatory = $true)][IntPtr]$Handle)

    $rect = New-Object EskaisRunNative+RECT
    if (-not [EskaisRunNative]::GetWindowRect($Handle, [ref]$rect)) {
        throw "GetWindowRect failed for HWND $Handle."
    }

    $width = $rect.Right - $rect.Left
    $height = $rect.Bottom - $rect.Top
    if ($width -le 0 -or $height -le 0) {
        throw "Invalid window bounds ${width}x${height}."
    }

    $bitmap = New-Object System.Drawing.Bitmap -ArgumentList $width, $height
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    try {
        $graphics.CopyFromScreen(
            $rect.Left,
            $rect.Top,
            0,
            0,
            $bitmap.Size,
            [System.Drawing.CopyPixelOperation]::SourceCopy
        )
    }
    finally {
        $graphics.Dispose()
    }
    return $bitmap
}

# Waits until the window shows something new and has stopped changing. A key that does nothing
# fails here instead of leaving a wrong screenshot behind.
function Wait-EskaisRunRedraw {
    param(
        [Parameter(Mandatory = $true)][IntPtr]$Handle,
        [string]$After = "the last key",
        [int]$StableMs = 150,
        [int]$TimeoutMs = 10000
    )

    Set-EskaisRunForeground -Handle $Handle
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    $latest = $null
    $stableSince = 0
    while ($watch.ElapsedMilliseconds -lt $TimeoutMs) {
        $frame = Get-EskaisRunFrame -Handle $Handle
        $moved = [EskaisRunFrame]::CountChanges($latest, $frame) -gt $script:CaretPixels
        if ($null -ne $latest) { $latest.Dispose() }
        $latest = $frame
        if ($moved) { $stableSince = $watch.ElapsedMilliseconds }

        $stable = $watch.ElapsedMilliseconds - $stableSince -ge $StableMs
        if ($stable -and
            [EskaisRunFrame]::CountChanges($script:SettledFrame, $latest) -gt $script:CaretPixels) {
            if ($null -ne $script:SettledFrame) { $script:SettledFrame.Dispose() }
            $script:SettledFrame = $latest
            return
        }
        Start-Sleep -Milliseconds 15
    }

    if ($null -ne $latest) { $latest.Dispose() }
    throw "Nothing changed on screen after $After."
}

# Waits for the result of the last key and saves it.
function Save-EskaisRunWindowScreenshot {
    param(
        [Parameter(Mandatory = $true)][IntPtr]$Handle,
        [Parameter(Mandatory = $true)][string]$Path,
        [int]$StableMs = 150
    )

    Wait-EskaisRunRedraw -Handle $Handle -After "the keys of $(Split-Path -Leaf $Path)" -StableMs $StableMs

    $parent = Split-Path -Parent $Path
    if ($parent) {
        New-Item -ItemType Directory -Force -Path $parent | Out-Null
    }
    $script:SettledFrame.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)

    return [pscustomobject]@{
        Path = $Path
        Width = $script:SettledFrame.Width
        Height = $script:SettledFrame.Height
    }
}
