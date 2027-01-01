# Sends one command to the dev build's remote control (remote.txt in the dev folder) and prints its answer.
#   pwsh tools/remote.ps1 "scale 0.67"
param(
  [Parameter(Mandatory)][string]$Command,
  [string]$Folder = "$env:LOCALAPPDATA\garyttierney\me3\config\profiles\natives\EldenRingDLSS-dev"
)
$ErrorActionPreference = 'Stop'
$done = Join-Path $Folder 'remote.done'
$request = Join-Path $Folder 'remote.txt'
$pending = Join-Path $Folder ("remote-" + [guid]::NewGuid().ToString('N') + ".tmp")
if (Test-Path -LiteralPath $request) { throw "The previous command is still pending in $Folder." }
if (Test-Path -LiteralPath $done) { Remove-Item -LiteralPath $done }
try {
  # The render thread polls independently. Publish only a complete line.
  [IO.File]::WriteAllText($pending, $Command + [Environment]::NewLine, [Text.Encoding]::ASCII)
  [IO.File]::Move($pending, $request)
} finally {
  if (Test-Path -LiteralPath $pending) { Remove-Item -LiteralPath $pending }
}
$timer = [Diagnostics.Stopwatch]::StartNew()
while ($timer.Elapsed.TotalSeconds -lt 30) {
  if (Test-Path -LiteralPath $done) {
    try { $line = [IO.File]::ReadAllText($done) } catch [IO.IOException] { $line = '' }
    if ($line.EndsWith([string][char]10)) { return $line.TrimEnd() }
  }
  Start-Sleep -Milliseconds 30
}
throw "No response to '$Command'. Is the game running with the add-on?"
