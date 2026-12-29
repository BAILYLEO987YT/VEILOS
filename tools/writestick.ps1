# writestick.ps1 -- write a VEILOS disk image to a USB stick, as Rufus's DD
# mode would, then read it back to check. ERASES THE STICK.
#
#   powershell -ExecutionPolicy Bypass -File tools\writestick.ps1 path\to\veilos-uefi-disk.img
#
# It asks for administrator rights itself, and shows the stick before erasing
# it. It only writes to USB disks, never the one Windows runs from. With more
# than one USB disk connected it lists them: add -Disk N to say which.
# -Yes erases without asking.
param(
    [Parameter(Mandatory = $true, Position = 0)][string]$Image,
    [int]$Disk = -1,
    [switch]$Yes
)
$ErrorActionPreference = 'Stop'

$Image = (Resolve-Path -LiteralPath $Image).ProviderPath
if (-not (Test-Path -LiteralPath $Image -PathType Leaf)) { throw "$Image isn't a file." }
$len = (Get-Item -LiteralPath $Image).Length
if ($len -eq 0) { throw "$Image is empty." }

$me = New-Object Security.Principal.WindowsPrincipal ([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    # Writing to a disk needs an administrator. -NoExit keeps the result readable.
    $again = "-NoProfile -NoExit -ExecutionPolicy Bypass -File `"$PSCommandPath`" `"$Image`" -Disk $Disk"
    if ($Yes) { $again += ' -Yes' }
    Start-Process powershell.exe -Verb RunAs -ArgumentList $again
    'Continuing in the administrator window.'
    return
}

if (-not ('VeilosStick' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;

public static class VeilosStick {
    const uint GENERIC_READ = 0x80000000, GENERIC_WRITE = 0x40000000;
    const uint IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS = 0x00560000;
    const uint FSCTL_LOCK_VOLUME = 0x00090018, FSCTL_DISMOUNT_VOLUME = 0x00090020;
    const uint IOCTL_DISK_DELETE_DRIVE_LAYOUT = 0x0007C100;
    const int ERROR_MORE_DATA = 234;

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern SafeFileHandle CreateFileW(string name, uint access, uint share, IntPtr sec, uint disp, uint flags, IntPtr template);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool DeviceIoControl(SafeFileHandle h, uint code, IntPtr inBuf, int inLen, byte[] outBuf, int outLen, out int got, IntPtr ov);

    static SafeFileHandle Open(string name, uint access) {
        SafeFileHandle h = CreateFileW(name, access, 3 /* share read, write */, IntPtr.Zero, 3 /* OPEN_EXISTING */, 0, IntPtr.Zero);
        if (h.IsInvalid) throw new Win32Exception(Marshal.GetLastWin32Error());
        return h;
    }

    // Whether a volume (\\?\Volume{...}) has any part on this disk.
    public static bool IsOnDisk(string volume, int disk) {
        SafeFileHandle h;
        try { h = Open(volume, 0); } catch (Win32Exception) { return false; }
        using (h) {
            // VOLUME_DISK_EXTENTS: a count, then 24 bytes for each extent, its disk number first.
            byte[] b = new byte[8 + 24 * 32];
            int got;
            if (!DeviceIoControl(h, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, IntPtr.Zero, 0, b, b.Length, out got, IntPtr.Zero)
                && Marshal.GetLastWin32Error() != ERROR_MORE_DATA) return false;
            int n = Math.Min(BitConverter.ToInt32(b, 0), 32);
            for (int i = 0; i < n; i++) if (BitConverter.ToInt32(b, 8 + 24 * i) == disk) return true;
            return false;
        }
    }

    // Locks a volume; it stays locked until the handle is closed.
    public static SafeFileHandle Lock(string volume) {
        SafeFileHandle h = Open(volume, GENERIC_READ | GENERIC_WRITE);
        int got;
        for (int tries = 0; ; tries++) {
            if (DeviceIoControl(h, FSCTL_LOCK_VOLUME, IntPtr.Zero, 0, null, 0, out got, IntPtr.Zero)) return h;
            int err = Marshal.GetLastWin32Error();
            if (tries == 9) { h.Dispose(); throw new Win32Exception(err); }
            System.Threading.Thread.Sleep(500);
        }
    }

    public static void Dismount(SafeFileHandle h) {
        int got;
        if (!DeviceIoControl(h, FSCTL_DISMOUNT_VOLUME, IntPtr.Zero, 0, null, 0, out got, IntPtr.Zero))
            throw new Win32Exception(Marshal.GetLastWin32Error());
    }

    public static void ClearLayout(int disk) {
        using (SafeFileHandle h = Open(@"\\.\PhysicalDrive" + disk, GENERIC_READ | GENERIC_WRITE)) {
            int got;
            if (!DeviceIoControl(h, IOCTL_DISK_DELETE_DRIVE_LAYOUT, IntPtr.Zero, 0, null, 0, out got, IntPtr.Zero))
                throw new Win32Exception(Marshal.GetLastWin32Error());
        }
    }

    public static FileStream OpenDisk(int disk, bool write) {
        SafeFileHandle h = Open(@"\\.\PhysicalDrive" + disk, write ? GENERIC_READ | GENERIC_WRITE : GENERIC_READ);
        // A 1-byte buffer: no buffering, so every transfer stays whole sectors.
        return new FileStream(h, write ? FileAccess.ReadWrite : FileAccess.Read, 1);
    }

    // The first of n bytes that differs, or -1.
    public static int Differs(byte[] a, byte[] b, int n) {
        for (int i = 0; i < n; i++) if (a[i] != b[i]) return i;
        return -1;
    }
}
'@
}

# The lock and I/O errors, without PowerShell's "Exception calling ..." wrapping.
function Get-Reason($err) { $err.Exception.GetBaseException().Message }

function Show-Disk($d) {
    $letters = @(Get-Partition -DiskNumber $d.Number -ErrorAction SilentlyContinue |
        Get-Volume -ErrorAction SilentlyContinue | Where-Object DriveLetter |
        ForEach-Object { "$($_.DriveLetter): $($_.FileSystemLabel)".Trim() })
    $on = if ($letters) { "; holds $($letters -join ', ')" } else { '' }
    "disk $($d.Number): $($d.FriendlyName), $([math]::Round($d.Size / 1GB, 1)) GB$on"
}

# --- Which stick ---
# A card reader's empty slots are USB disks too, of size 0.
$usb = @(Get-Disk | Where-Object { $_.BusType -eq 'USB' -and $_.Size -gt 0 -and -not $_.IsBoot -and -not $_.IsSystem })
$list = ($usb | ForEach-Object { "`n  " + (Show-Disk $_) }) -join ''
if ($usb.Count -eq 0) { throw 'No USB stick found. Plug it in and try again.' }
if ($Disk -ge 0) {
    $stick = $usb | Where-Object Number -eq $Disk
    if (-not $stick) { throw "Disk $Disk isn't a USB disk this can write to. These are:$list" }
} elseif ($usb.Count -gt 1) {
    throw "More than one USB disk is connected. Add -Disk N to say which to ERASE:$list"
} else {
    $stick = $usb[0]
}
$num = [int]$stick.Number
if ($len -gt $stick.Size) { throw "The image ($len bytes) is bigger than the stick ($($stick.Size) bytes)." }
if ($stick.LogicalSectorSize -ne 512) { throw "The stick has $($stick.LogicalSectorSize)-byte sectors; VEILOS's images are for 512." }

"Image: $Image ($([math]::Round($len / 1MB)) MiB)"
"Stick: $(Show-Disk $stick)"
if (-not $Yes) {
    if ((Read-Host 'EVERYTHING on this stick will be erased. Type yes to go on') -ne 'yes') { 'Nothing was written.'; return }
    # Disk numbers are reused: the stick may have been swapped while this waited.
    $now = Get-Disk | Where-Object Number -eq $num
    if (-not $now -or $now.Path -ne $stick.Path -or $now.Size -ne $stick.Size) { throw 'The stick changed since it was shown. Nothing was written.' }
}

# --- Write ---
$chunk = 4MB
function Get-Sectors([int]$n) { [int]([math]::Ceiling($n / 512) * 512) }

$held = @(); $in = $null; $out = $null
try {
    # Its volumes stay locked and dismounted while writing (removable disks
    # can't be taken offline): Windows then leaves the raw writes alone.
    "Locking the stick's volumes..."
    foreach ($v in Get-CimInstance Win32_Volume) {
        $name = $v.DeviceID.TrimEnd('\')
        if (-not [VeilosStick]::IsOnDisk($name, $num)) { continue }
        try { $held += [VeilosStick]::Lock($name) } catch {
            $what = if ($v.DriveLetter) { $v.DriveLetter } else { $name }
            throw "Couldn't lock $what on the stick: $(Get-Reason $_) Close anything using it (nothing was written)."
        }
    }
    if ($stick.IsReadOnly) { Set-Disk -Number $num -IsReadOnly $false }
    foreach ($h in $held) { [VeilosStick]::Dismount($h) }
    [VeilosStick]::ClearLayout($num)

    "Writing..."
    $in = [IO.File]::OpenRead($Image)
    $out = [VeilosStick]::OpenDisk($num, $true)
    # The first 4 MiB (the image's partition tables) go last, so Windows sees
    # no partitions to guard while the rest is written.
    $head = New-Object byte[] $chunk
    $hn = $in.Read($head, 0, $chunk)
    $buf = New-Object byte[] $chunk
    $pos = [long]$hn
    if ($pos -lt $len) { $out.Position = $pos }
    while ($pos -lt $len) {
        $n = $in.Read($buf, 0, $chunk)
        if ($n -le 0) { throw "The image ended early, at byte $pos." }
        $w = Get-Sectors $n
        [Array]::Clear($buf, $n, $w - $n)
        try { $out.Write($buf, 0, $w) } catch { throw "Write refused at byte ${pos}: $(Get-Reason $_)" }
        $pos += $n
        Write-Progress -Activity 'Writing the stick' -PercentComplete ([int](100 * $pos / $len))
    }
    $out.Position = 0
    try { $out.Write($head, 0, (Get-Sectors $hn)) } catch { throw "Write refused at byte 0: $(Get-Reason $_)" }
    $out.Dispose(); $out = $null

    "Checking..."
    $in.Position = 0
    $out = [VeilosStick]::OpenDisk($num, $false)
    $got = New-Object byte[] $chunk
    $pos = [long]0
    while ($pos -lt $len) {
        $n = $in.Read($buf, 0, $chunk)
        if ($n -le 0) { throw "The image ended early, at byte $pos." }
        $w = Get-Sectors $n
        $m = $out.Read($got, 0, $w)
        if ($m -ne $w) { throw "The stick gave $m of $w bytes at byte $pos." }
        $bad = [VeilosStick]::Differs($buf, $got, $n)
        if ($bad -ge 0) { throw "The stick differs from the image at byte $($pos + $bad)." }
        $pos += $n
        Write-Progress -Activity 'Checking the stick' -PercentComplete ([int](100 * $pos / $len))
    }
} finally {
    if ($out) { $out.Dispose() }
    if ($in) { $in.Dispose() }
    foreach ($h in $held) { $h.Dispose() }
    Update-Disk -Number $num -ErrorAction SilentlyContinue
}
"Done: $len bytes written and checked. Eject the stick and boot the PC from it."
