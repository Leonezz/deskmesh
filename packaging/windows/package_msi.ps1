param(
  [Parameter(Mandatory = $true)][string]$Tag,
  [Parameter(Mandatory = $true)][string]$BinDir,
  [Parameter(Mandatory = $true)][string]$OutDir
)

$ErrorActionPreference = "Stop"
$Version = $Tag.TrimStart("v")
$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..\..")
$WxsPath = Join-Path $PSScriptRoot "deskmesh.wxs"
$IconPath = Join-Path $RepoRoot "packaging\assets\deskmesh.ico"
$ResolvedBin = (Resolve-Path $BinDir).Path

New-Item -ItemType Directory -Force $OutDir | Out-Null
$ResolvedOut = (Resolve-Path $OutDir).Path

$ZipOut = Join-Path $ResolvedOut "deskmesh-$Tag-x86_64-pc-windows-msvc.zip"
Compress-Archive -Force `
  -Path (Join-Path $ResolvedBin "deskmesh.exe"), (Join-Path $ResolvedBin "deskmesh-desktop.exe") `
  -DestinationPath $ZipOut
Write-Host "Created $ZipOut"

$MsiOut = Join-Path $ResolvedOut "DeskMesh-$Tag-x86_64-pc-windows-msvc.msi"
wix build $WxsPath `
  -arch x64 `
  -d Version="$Version" `
  -d BinDir="$ResolvedBin" `
  -d IconPath="$IconPath" `
  -o $MsiOut
$PdbOut = [System.IO.Path]::ChangeExtension($MsiOut, ".wixpdb")
if (Test-Path $PdbOut) { Remove-Item -Force $PdbOut }
Write-Host "Created $MsiOut"
