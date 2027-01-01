# Installs the built add-on, ReShade and NVIDIA's DLSS and Streamline runtimes into ModEngine3's profile folder.
# Nothing is written to the game folder.
#   -Target main  natives\EldenRingDLSS with the release DLSS DLL, added to the everyday `eldenring-default`
#                 profile (Start menu "ELDEN RING (me3)") after UnlockTheFps.
#   -Target dev   natives\EldenRingDLSS-dev with NVIDIA's developer DLSS DLL, in its own `eldenring-dlss-dev`
#                 profile, so test builds never touch the everyday setup.
param(
  [Parameter(Mandatory)][ValidateSet('main', 'dev')][string]$Target,
  [string]$ReShadeDll
)
$ErrorActionPreference = 'Stop'

$root = Resolve-Path (Join-Path $PSScriptRoot '..')
$profiles = Join-Path $env:LOCALAPPDATA 'garyttierney\me3\config\profiles'
$folder = if ($Target -eq 'main') { 'EldenRingDLSS' } else { 'EldenRingDLSS-dev' }
$dlssBuild = if ($Target -eq 'main') { 'rel' } else { 'dev' }
$dst = Join-Path $profiles "natives\$folder"
if (Get-Process -Name eldenring -ErrorAction SilentlyContinue) { throw 'Close Elden Ring before deploying.' }
if (!$ReShadeDll) { $ReShadeDll = Join-Path $profiles 'natives\EldenRingDLSS\ReShade64.asi' }
if (!(Test-Path -LiteralPath $ReShadeDll -PathType Leaf)) {
  throw 'Pass -ReShadeDll with the path to ReShade64.dll from ReShade 6.9.1 with full add-on support.'
}
$source = Get-Item -LiteralPath $ReShadeDll
$info = $source.VersionInfo
if ($info.ProductName -ne 'ReShade' -or $info.FileVersionRaw -lt [version]'6.9.1.0') {
  throw 'Use ReShade 6.9.1 or newer with full add-on support. Upgrade 6.9.0 before deploying.'
}
New-Item -ItemType Directory -Force $dst | Out-Null
# The .asi name makes ReShade use its own folder as base path while still hooking D3D12 and DXGI.
$asi = Join-Path $dst 'ReShade64.asi'
if ($source.FullName -ne $asi) { Copy-Item -LiteralPath $source.FullName -Destination $asi -Force }
Copy-Item (Join-Path $root 'build\EldenRingDLSS.addon64') $dst -Force
Copy-Item (Join-Path $root "third_party\dlss\bin\$dlssBuild\nvngx_dlss.dll") $dst -Force
# Ray Reconstruction (RayReconstruction=1 in the add-on's ini)
$rr = Join-Path $root "third_party\dlss\bin\$dlssBuild\nvngx_dlssd.dll"
if (Test-Path $rr) { Copy-Item $rr $dst -Force }
# Frame generation (FrameGeneration in the add-on's ini): Streamline's signed DLLs and DLSS-G's runtime, which has to
# lie next to nvngx_dlss.dll.
foreach ($dll in 'sl.interposer.dll', 'sl.common.dll', 'sl.dlss_g.dll', 'sl.reflex.dll', 'sl.pcl.dll', 'nvngx_dlssg.dll') {
  Copy-Item (Join-Path $root "third_party\streamline\bin\$dll") $dst -Force
}

$reshadeIni = Join-Path $dst 'ReShade.ini'
if (-not (Test-Path $reshadeIni)) {
  @'
[GENERAL]
EffectSearchPaths=.\reshade-shaders\Shaders\**
TextureSearchPaths=.\reshade-shaders\Textures\**
PresetPath=.\ReShadePreset.ini
PerformanceMode=1

[INPUT]
KeyOverlay=36,0,0,0

[OVERLAY]
TutorialProgress=4
'@ | Set-Content -Path $reshadeIni -Encoding ascii
}
$addonIni = Join-Path $dst 'EldenRingDLSS.ini'
if (-not (Test-Path $addonIni)) {
  "[EldenRingDLSS]`r`nEnabled=1`r`nGameSharpening=0`r`nGameExposure=1`r`n" | Set-Content -Path $addonIni -Encoding ascii
}

$native = @"
[[natives]]
enabled = true
load_early = true
path = 'natives/$folder/ReShade64.asi'
"@

if ($Target -eq 'dev') {
  @"
profileVersion = "v1"
start_online = false

[[supports]]
game = "eldenring"

[[natives]]
enabled = true
load_early = true
initializer = { function = "unlock_the_fps_init" }
path = 'natives/UnlockTheFps/UnlockTheFps.dll'

$native
"@ | Set-Content -Path (Join-Path $profiles 'eldenring-dlss-dev.me3') -Encoding utf8NoBOM
} else {
  $profile = Join-Path $profiles 'eldenring-default.me3'
  $text = Get-Content $profile -Raw
  if ($text -notmatch [regex]::Escape("natives/$folder/ReShade64.asi")) {
    Copy-Item $profile "$profile.bak-$(Get-Date -Format yyyyMMdd-HHmmss)"
    # Insert before the trailing [debug_properties] table if there is one, so the natives stay together.
    $text = if ($text -match '(?m)^\[debug_properties\]') {
      $text -replace '(?m)^\[debug_properties\]', "$native`r`n`r`n[debug_properties]"
    } else {
      $text.TrimEnd() + "`r`n`r`n$native`r`n"
    }
    Set-Content -Path $profile -Value $text -Encoding utf8NoBOM -NoNewline
  }
}

Get-ChildItem $dst -File | Select-Object Name, Length, LastWriteTime
