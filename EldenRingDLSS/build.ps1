# Builds EldenRingDLSS.addon64 with the newest installed Visual Studio (x64, Release).
param([string]$Config = 'Release', [switch]$Tests)
$ErrorActionPreference = 'Stop'

$sdk = Join-Path $PSScriptRoot 'third_party/dlss'
if (-not (Test-Path "$sdk/lib/nvsdk_ngx_s.lib") -or
    (Get-Content "$sdk/VERSION" -ErrorAction SilentlyContinue) -ne 'v310.9.16' -or
    -not (Test-Path "$sdk/bin/rel/nvngx_dlss.dll") -or -not (Test-Path "$sdk/bin/rel/nvngx_dlssd.dll")) {
  & "$PSScriptRoot\tools\fetch_dlss_sdk.ps1" | Out-Null
}
if (-not (Test-Path "$PSScriptRoot\third_party\nvapi\amd64\nvapi64.lib")) {
  & "$PSScriptRoot\tools\fetch_nvapi.ps1" | Out-Null
}
if (-not (Test-Path "$PSScriptRoot\third_party\streamline\include\sl.h")) {
  & "$PSScriptRoot\tools\fetch_streamline.ps1" | Out-Null
}

$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (-not $vs) { throw 'Visual Studio with the C++ x64 toolset was not found.' }

$env:PATH = "$(Split-Path $vswhere);$env:PATH"
$devShell = Join-Path $vs 'Common7\Tools\Microsoft.VisualStudio.DevShell.dll'
Import-Module $devShell
Enter-VsDevShell -VsInstallPath $vs -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64' | Out-Null

Push-Location $PSScriptRoot
try {
  $buildTests = if ($Tests) { 'ON' } else { 'OFF' }
  # A Visual Studio update can remove the exact toolset Ninja cached.
  $configure = @()
  if (Test-Path -LiteralPath build/CMakeCache.txt) {
    $compiler = Select-String -LiteralPath build/CMakeCache.txt -Pattern '^CMAKE_CXX_COMPILER:FILEPATH=(.+)$'
    if ($compiler -and -not (Test-Path -LiteralPath $compiler.Matches[0].Groups[1].Value -PathType Leaf)) {
      Write-Host 'Cached compiler no longer exists. Detecting the installed toolset.'
      $configure += '--fresh'
    }
  }
  cmake @configure -S . -B build -G Ninja "-DCMAKE_BUILD_TYPE=$Config" "-DERDLSS_BUILD_TESTS=$buildTests"
  if ($LASTEXITCODE) { throw 'CMake configure failed.' }
  cmake --build build
  if ($LASTEXITCODE) { throw 'Build failed.' }
  if ($Tests) {
    ctest --test-dir build --output-on-failure
    if ($LASTEXITCODE) { throw 'Regression checks failed.' }
  }
  Get-Item build\EldenRingDLSS.addon64
} finally {
  Pop-Location
}
