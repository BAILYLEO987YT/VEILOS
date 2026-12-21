@echo off
rem Start VEILOS in QEMU. Double-click this file.
rem Needs QEMU for Windows: https://www.qemu.org/download/#windows
setlocal
cd /d "%~dp0"

set "QEMU=%ProgramFiles%\qemu\qemu-system-x86_64.exe"
if exist "%QEMU%" goto run
set "QEMU="
for %%Q in (qemu-system-x86_64.exe) do set "QEMU=%%~$PATH:Q"
if defined QEMU goto run

echo QEMU isn't installed.
echo Download the 64-bit Windows installer from https://www.qemu.org/download/#windows
echo install it with the default options, then run this file again.
pause
exit /b 1

:run
rem The "shared" folder next to this file is a second disk in VEILOS, read-only,
rem at /mnt/d1p0: put files there (an app's .vpk, say) before starting VEILOS.
if not exist shared mkdir shared
echo Starting VEILOS. The first boot can take a minute or two.
echo Log in as "admin" with password "veilos" (or "root" with no password).
"%QEMU%" -cpu qemu64 -smp 4 -m 1G -accel tcg,thread=multi ^
  -vga std ^
  -device usb-ehci,id=usb -device usb-tablet,bus=usb.0 ^
  -drive id=disk,file=veilos.img,if=none,format=raw ^
  -device ahci,id=ahci -device ide-hd,drive=disk,bus=ahci.0,bootindex=0 ^
  -drive id=shared,file=fat:rw:shared,if=none,format=raw -device ide-hd,drive=shared,bus=ahci.1 ^
  -netdev user,id=net0 -device virtio-net-pci,netdev=net0 ^
  -audiodev dsound,id=snd0 -device intel-hda -device hda-output,audiodev=snd0 ^
  -serial file:serial.log %*
if errorlevel 1 pause
