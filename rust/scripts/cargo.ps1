# 用法：pwsh rust/scripts/cargo.ps1 <cargo 参数...>（环境变量 FAI_TOOLCHAIN=gnu|msvc 可强制工具链）
# 默认优先 MSVC（装了 VS Build Tools 时），否则用 GNU + msys64 mingw64。
$CargoArgs = $args
$Toolchain = if ($env:FAI_TOOLCHAIN) { $env:FAI_TOOLCHAIN } else { 'auto' }
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$hasMsvc = $false
if (Test-Path $vswhere) {
  $inst = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null
  if ($inst) { $hasMsvc = $true }
}
if ($Toolchain -eq 'auto') { $Toolchain = if ($hasMsvc) { 'msvc' } else { 'gnu' } }
if ($Toolchain -eq 'gnu') {
  $env:PATH = "C:\msys64\mingw64\bin;$env:PATH"
  $env:CARGO_TARGET_DIR = "$root\target-gnu"
  & cargo "+stable-x86_64-pc-windows-gnu" @CargoArgs
} else {
  $env:CARGO_TARGET_DIR = "$root\target"
  if (-not $env:RUSTFLAGS -and -not $env:CARGO_ENCODED_RUSTFLAGS -and -not $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS) {
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = '-Ctarget-feature=+crt-static'
  }
  & cargo "+stable-x86_64-pc-windows-msvc" @CargoArgs
}
exit $LASTEXITCODE
