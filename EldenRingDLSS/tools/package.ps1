# Build first with build.ps1. Only the files in this manifest can enter the release.
# ReShade is a separate download (INSTALL.txt). Leave existing test folders alone.
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).ProviderPath
$version = [regex]::Match((Get-Content (Join-Path $root 'CMakeLists.txt') -Raw), 'project\(EldenRingDLSS VERSION ([\d.]+)').Groups[1].Value
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw 'Missing project version.' }
$addon = Join-Path $root 'build\EldenRingDLSS.addon64'
if ((Get-Item -LiteralPath $addon).VersionInfo.FileVersion -ne $version) {
  throw "Build the $version add-on with build.ps1 before packaging."
}

$files = [ordered]@{
  'EldenRingDLSS.me3' = 'package/EldenRingDLSS.me3'
  'EldenRingDLSS/EldenRingDLSS.addon64' = 'build/EldenRingDLSS.addon64'
  'EldenRingDLSS/EldenRingDLSS.ini' = 'package/EldenRingDLSS.ini'
  'EldenRingDLSS/ReShade.ini' = 'package/ReShade.ini'
  'EldenRingDLSS/nvngx_dlss.dll' = 'third_party/dlss/bin/rel/nvngx_dlss.dll'
  'EldenRingDLSS/nvngx_dlssd.dll' = 'third_party/dlss/bin/rel/nvngx_dlssd.dll'
  'licenses/LICENSE.txt' = 'LICENSE'
  'licenses/NVIDIA-RTX-SDKs-LICENSE.txt' = 'third_party/dlss/LICENSE.txt'
  'licenses/ReShade-LICENSE.md' = 'third_party/reshade/LICENSE.md'
  'licenses/ImGui-LICENSE.txt' = 'third_party/imgui/LICENSE.txt'
  'licenses/miniz-LICENSE.txt' = 'third_party/miniz/LICENSE'
  'licenses/NVAPI-LICENSE.txt' = 'third_party/nvapi/License.txt'
  'licenses/Streamline-LICENSE.txt' = 'third_party/streamline/LICENSE.txt'
  'licenses/Reflex-LICENSE.txt' = 'third_party/streamline/reflex.license.txt'
}
foreach ($dll in 'sl.interposer.dll', 'sl.common.dll', 'sl.dlss_g.dll', 'sl.reflex.dll', 'sl.pcl.dll', 'nvngx_dlssg.dll') {
  $files["EldenRingDLSS/$dll"] = "third_party/streamline/bin/$dll"
}
foreach ($path in $files.Values) {
  $inputFile = Get-Item -LiteralPath (Join-Path $root $path)
  if (!$inputFile.Length) { throw "Empty input $path" }
  if ($inputFile.Name -match '^nvngx_dlss[dg]?\.dll$' -and $inputFile.VersionInfo.FileVersionRaw -ne [version]'310.9.16.0') {
    throw "Refresh the DLSS SDK and Streamline runtimes before packaging. Unexpected version at $path."
  }
  if ($inputFile.Extension -eq '.dll') {
    $signature = Get-AuthenticodeSignature -LiteralPath $inputFile.FullName
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.GetNameInfo('SimpleName', $false) -ne 'NVIDIA Corporation') {
      throw "Expected a signed NVIDIA release DLL at $path."
    }
  }
}

$dist = Join-Path $root 'dist'
New-Item -ItemType Directory -Path $dist -Force | Out-Null
if ((Get-Item -LiteralPath $dist).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Unexpected dist link.' }
$zip = Join-Path $dist "EldenRingDLSS-$version.zip"
$temp = Join-Path $dist ([IO.Path]::GetRandomFileName())
$instructions = [IO.File]::ReadAllText((Join-Path $root 'package/INSTALL.txt')).Replace('@VERSION@', $version)
try {
  $archive = [IO.Compression.ZipFile]::Open($temp, 'Create')
  try {
    foreach ($entry in $files.GetEnumerator()) {
      [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, (Join-Path $root $entry.Value), $entry.Key) | Out-Null
    }
    $writer = [IO.StreamWriter]::new($archive.CreateEntry('INSTALL.txt').Open(), [Text.UTF8Encoding]::new($false))
    try { $writer.Write($instructions) } finally { $writer.Dispose() }
  } finally { $archive.Dispose() }
  $check = [IO.Compression.ZipFile]::OpenRead($temp)
  try {
    if ($check.Entries.Count -ne ($files.Count + 1)) { throw 'Unexpected archive contents.' }
    foreach ($entry in $files.GetEnumerator()) {
      $data = $check.GetEntry($entry.Key).Open()
      try { $hash = (Get-FileHash -InputStream $data).Hash } finally { $data.Dispose() }
      if ($hash -ne (Get-FileHash -LiteralPath (Join-Path $root $entry.Value)).Hash) {
        throw "Archive verification failed for $($entry.Key)"
      }
    }
    $reader = [IO.StreamReader]::new($check.GetEntry('INSTALL.txt').Open())
    try {
      if ($reader.ReadToEnd() -cne $instructions) { throw 'INSTALL.txt verification failed.' }
    } finally { $reader.Dispose() }
  } finally { $check.Dispose() }
  [IO.File]::Move($temp, $zip, $true)
} finally {
  if (Test-Path -LiteralPath $temp -PathType Leaf) { Remove-Item -LiteralPath $temp -Force }
}
Get-Item -LiteralPath $zip | Select-Object Name, Length
(Get-FileHash -LiteralPath $zip).Hash
