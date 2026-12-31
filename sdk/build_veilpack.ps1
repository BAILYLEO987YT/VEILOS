# Builds veilpack from a copy of the VEILOS repository, in PowerShell:
#   powershell -ExecutionPolicy Bypass -File sdk\build_veilpack.ps1
# Needs Rust (https://rustup.rs). It runs cargo from an empty folder outside
# the repository, whose own cargo settings are for the kernel.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$outside = Join-Path ([IO.Path]::GetTempPath()) ("veilpack-" + [Guid]::NewGuid())
New-Item -ItemType Directory $outside | Out-Null
Push-Location $outside
try {
    cargo build --release --manifest-path (Join-Path $root 'tools\veilpack\Cargo.toml')
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} finally {
    Pop-Location
    Remove-Item $outside
}
Write-Host ("built: " + (Join-Path $root 'tools\veilpack\target\release\veilpack.exe'))
