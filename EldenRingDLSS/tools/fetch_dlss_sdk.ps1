# Downloads the parts of NVIDIA's DLSS SDK that the add-on builds against into third_party\dlss.
# The SDK stays under NVIDIA's license (third_party\dlss\LICENSE.txt) and is not committed to this repo.
param(
  [string]$Version = 'v310.9.16',
  [string]$Destination = (Join-Path $PSScriptRoot '..\third_party\dlss')
)
$ErrorActionPreference = 'Stop'

$dst = [System.IO.Path]::GetFullPath($Destination)
$revision = if ($Version -eq 'v310.9.16') { '9981c6350dc58c0ce21f024fd65e31e851c31689' } else { $Version }
$base = "https://raw.githubusercontent.com/NVIDIA/DLSS/$revision"
# Complete include closure for the D3D12 SR/RR helpers at the pinned SDK version. No GitHub CLI or login is needed.
$headers = @(
  'nvsdk_ngx.h', 'nvsdk_ngx_defs.h', 'nvsdk_ngx_params.h', 'nvsdk_ngx_loader.h',
  'nvsdk_ngx_helpers.h', 'nvsdk_ngx_helpers_d3d.h', 'nvsdk_ngx_helpers_cuda.h',
  'nvsdk_ngx_helpers_dlssd_d3d.h', 'nvsdk_ngx_defs_dlssd.h', 'nvsdk_ngx_params_dlssd.h'
)
$files = @{
  'LICENSE.txt' = 'LICENSE.txt'
  'lib/Windows_x86_64/x64/nvsdk_ngx_s.lib' = 'lib/nvsdk_ngx_s.lib'
  'lib/Windows_x86_64/rel/nvngx_dlss.dll' = 'bin/rel/nvngx_dlss.dll'
  'lib/Windows_x86_64/dev/nvngx_dlss.dll' = 'bin/dev/nvngx_dlss.dll'
  # Ray Reconstruction (DLSS-RR), for experiments (docs/raytracing.md)
  'lib/Windows_x86_64/rel/nvngx_dlssd.dll' = 'bin/rel/nvngx_dlssd.dll'
  'lib/Windows_x86_64/dev/nvngx_dlssd.dll' = 'bin/dev/nvngx_dlssd.dll'
}
foreach ($h in $headers) { $files["include/$h"] = "include/$h" }

foreach ($src in $files.Keys) {
  $out = Join-Path $dst $files[$src]
  New-Item -ItemType Directory -Force (Split-Path $out) | Out-Null
  Invoke-WebRequest -Uri "$base/$src" -OutFile $out -UseBasicParsing
}
foreach ($name in 'nvngx_dlss.dll','nvngx_dlssd.dll') {
  $dll = Join-Path $dst "bin/rel/$name"
  $signature = Get-AuthenticodeSignature -LiteralPath $dll
  if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch 'NVIDIA Corporation') {
    throw "Invalid NVIDIA release signature on $name"
  }
  if ((Get-Item -LiteralPath $dll).VersionInfo.FileVersionRaw -ne [version]($Version.TrimStart('v') + '.0')) {
    throw "Unexpected $name file version for $Version"
  }
}
Set-Content -Path (Join-Path $dst 'VERSION') -Value $Version
Get-ChildItem $dst -Recurse -File | Select-Object @{n = 'File'; e = { $_.FullName.Substring((Resolve-Path $dst).Path.Length + 1) } }, Length
