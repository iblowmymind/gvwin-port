# Windows package: one standalone gvwin .exe with the GVWin installation archive (from
# scripts/make-payload.sh) appended to it, unpacked into %APPDATA%\gvwin-port on first run
# (docs/packaging.md). After the archive come its length (u64 little-endian) and "GVWPAYL1".
#
#   pwsh -File scripts/package-windows.ps1 [PAYLOAD] [LABEL]
#
# PAYLOAD defaults to dist/gvwin-data.tar.xz, LABEL (the version in the file name) to the
# version in Cargo.toml.
param([string]$Payload = 'dist/gvwin-data.tar.xz', [string]$Label)
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
if (-not (Test-Path $Payload)) { throw "${Payload}: missing (scripts/build-disk.sh, then scripts/make-payload.sh)" }
$Payload = (Resolve-Path $Payload).Path
New-Item -ItemType Directory -Force target/packaging, dist | Out-Null
$version = ((cargo metadata --no-deps --format-version 1 | ConvertFrom-Json).packages | Where-Object name -eq 'gvwin').version
if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed' }
if (-not $Label) { $Label = $version }
$icon = (Resolve-Path packaging/icon.ico).Path.Replace('\', '/')
$resource = Join-Path (Get-Location) 'target/packaging/gvwin.res'
$rc = @"
1 ICON "$icon"
1 VERSIONINFO
FILEVERSION $($version.Replace('.',',')),0
PRODUCTVERSION $($version.Replace('.',',')),0
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "FileDescription", "GlobalView\0"
      VALUE "ProductName", "GlobalView (gvwin-port)\0"
      VALUE "FileVersion", "$version\0"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"@
Set-Content target/packaging/gvwin.rc $rc -Encoding ascii
$rcTool = Get-Command rc.exe -ErrorAction SilentlyContinue
if ($rcTool) { $compiler = $rcTool.Source } else {
  $compiler = Get-ChildItem "${env:ProgramFiles(x86)}/Windows Kits/10/bin/*/x64/rc.exe" | Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
}
if (-not $compiler) { throw 'Windows SDK rc.exe is required (Visual Studio C++ build tools).' }
& $compiler /nologo "/fo$resource" target/packaging/gvwin.rc
if ($LASTEXITCODE -ne 0) { throw 'Windows resource compilation failed' }
# Statically link the MSVC runtime so the EXE needs no VC redistributable.
$previousFlags = $env:RUSTFLAGS
$previousEncodedFlags = $env:CARGO_ENCODED_RUSTFLAGS
try {
  $flags = @()
  if ($previousEncodedFlags) { $flags += $previousEncodedFlags.Split([char]31) }
  elseif ($previousFlags) { $flags += $previousFlags.Split(' ', [System.StringSplitOptions]::RemoveEmptyEntries) }
  $flags += @('-C', 'target-feature=+crt-static', '-C', "link-arg=$resource")
  $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]31
  cargo build --locked --release --target x86_64-pc-windows-msvc --bin gvwin
  if ($LASTEXITCODE -ne 0) { throw 'Windows release build failed' }
} finally { $env:RUSTFLAGS = $previousFlags; $env:CARGO_ENCODED_RUSTFLAGS = $previousEncodedFlags }
$out = "dist/gvwin-$Label-windows-x86_64.exe"
Copy-Item target/x86_64-pc-windows-msvc/release/gvwin.exe $out -Force
# append the archive and its trailer
$data = [System.IO.File]::ReadAllBytes($Payload)
$stream = [System.IO.File]::Open((Resolve-Path $out).Path, [System.IO.FileMode]::Append)
try {
  $stream.Write($data, 0, $data.Length)
  $len = [System.BitConverter]::GetBytes([UInt64]$data.Length)
  if (-not [System.BitConverter]::IsLittleEndian) { [Array]::Reverse($len) }
  $stream.Write($len, 0, 8)
  $magic = [System.Text.Encoding]::ASCII.GetBytes('GVWPAYL1')
  $stream.Write($magic, 0, 8)
} finally { $stream.Close() }
Write-Host "Built $out"
