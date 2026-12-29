# Tests writestick.ps1 on a virtual disk (never a real one), checking the
# result in the disk's own file. Run in an administrator PowerShell.
$ErrorActionPreference = 'Stop'
$script = Join-Path $PSScriptRoot 'writestick.ps1'
$dir = Join-Path ([IO.Path]::GetTempPath()) "writestick test $PID"
New-Item -ItemType Directory $dir | Out-Null
$vhd = Join-Path $dir 'stick.vhd'
$img = Join-Path $dir 'an image.img'

function Run-Diskpart([string[]]$lines) {
    $f = Join-Path $dir 'diskpart.txt'
    Set-Content $f $lines -Encoding ASCII
    $o = diskpart /s $f
    if ($LASTEXITCODE -ne 0) { throw "diskpart: $o" }
}
function New-Image([int]$bytes) {
    $b = New-Object byte[] $bytes
    (New-Object Random 7).NextBytes($b)
    [IO.File]::WriteAllBytes($img, $b)
}
function Assert-Fails([string]$what, [string]$like, [scriptblock]$do) {
    $err = $null
    try { & $do | Out-Null } catch { $err = $_.Exception.Message }
    if (-not $err) { throw "${what}: it should have been refused" }
    if ($err -notlike $like) { throw "${what}: refused with the wrong error: $err" }
    "ok: $what"
}

$before = @(Storage\Get-Disk | ForEach-Object Number)
Run-Diskpart "create vdisk file=`"$vhd`" maximum=64 type=fixed", 'attach vdisk'
try {
    $n = [int](Storage\Get-Disk | Where-Object Number -notin $before).Number
    Initialize-Disk -Number $n -PartitionStyle MBR
    $letter = (New-Partition -DiskNumber $n -UseMaximumSize -AssignDriveLetter | Format-Volume -FileSystem FAT32 -NewFileSystemLabel OLD).DriveLetter
    Set-Content "${letter}:\keep.txt" 'still here'

    New-Image 1MB
    Assert-Fails 'a disk that is not USB' "*USB*" { & $script $img -Disk $n -Yes }

    # From here the virtual disk, and only it, claims to be a USB stick.
    $global:usbDisks = @($n)
    function global:Get-Disk {
        Storage\Get-Disk | ForEach-Object {
            # A copy: a real disk object's BusType can't be replaced.
            $d = $_ | Select-Object Number, FriendlyName, Path, Size, LogicalSectorSize, IsBoot, IsSystem, IsReadOnly, BusType
            if ($d.Number -in $global:usbDisks) { $d.BusType = 'USB' }
            $d
        }
    }
    Assert-Fails 'another disk by number' "*isn't a USB disk*" { & $script $img -Disk $before[0] -Yes }
    Assert-Fails 'a missing image' '*' { & $script (Join-Path $dir 'none.img') -Yes }
    New-Image 65MB
    Assert-Fails 'an image too big' '*bigger than the stick*' { & $script $img -Yes }

    New-Image (40MB + 100) # past the first 4 MiB, and not whole sectors
    $open = [IO.File]::Open("${letter}:\keep.txt", 'Open', 'Read', 'None')
    try { Assert-Fails 'a stick in use' "*Couldn't lock ${letter}:*" { & $script $img -Yes } } finally { $open.Dispose() }
    if ((Get-Content "${letter}:\keep.txt") -ne 'still here') { throw 'a refused run changed the stick' }
    'ok: refused runs left the stick alone'

    & $script $img -Yes
} finally {
    Remove-Item Function:\Get-Disk -ErrorAction SilentlyContinue
    Run-Diskpart "select vdisk file=`"$vhd`"", 'detach vdisk'
}

# A fixed VHD's file is the disk's bytes, then a footer.
$a = [IO.File]::ReadAllBytes($img)
$b = New-Object byte[] $a.Length
$f = [IO.File]::OpenRead($vhd)
try { $r = $f.Read($b, 0, $b.Length) } finally { $f.Dispose() }
if ($r -ne $a.Length) { throw "only $r bytes read from the virtual disk" }
$sha = [Security.Cryptography.SHA256]::Create()
if ([BitConverter]::ToString($sha.ComputeHash($a)) -ne [BitConverter]::ToString($sha.ComputeHash($b))) { throw 'the virtual disk differs from the image' }
'ok: the disk holds the image'
Remove-Item $dir -Recurse -Force
