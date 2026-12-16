# Make a disk image with an EFI system partition holding GVWin for bare-metal PCs, to write to
# a USB stick or disk (Rufus in DD image mode, balenaEtcher, Win32 Disk Imager, ...). The
# partition fills the image: give the size of the stick to use all of it.
#
#   powershell -ExecutionPolicy Bypass -File make-esp.ps1 [-Image gvwin-esp.img] [-SizeMB 2048]
#
# GVWin unpacks gvwin-data.tar.xz into \GVWIN on its first boot.
param([string]$Image = 'gvwin-esp.img', [int]$SizeMB = 2048)
$ErrorActionPreference = 'Stop'
& (Join-Path $PSScriptRoot 'tools\gvesp-windows-x86_64.exe') --out $Image --size $SizeMB `
    --add (Join-Path $PSScriptRoot 'EFI') --add (Join-Path $PSScriptRoot 'gvwin-data.tar.xz')
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Write-Host ""
Write-Host "Write $Image to the whole USB stick or disk (Rufus: DD image mode), then boot the PC from it (Secure Boot off)."
