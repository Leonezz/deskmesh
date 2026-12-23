$ErrorActionPreference = "Stop"

$Repo = if ($env:DESKMESH_REPO) { $env:DESKMESH_REPO } else { "Leonezz/deskmesh" }
$InstallDir = if ($env:DESKMESH_INSTALL_DIR) { $env:DESKMESH_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "DeskMesh\bin" }

if ($env:DESKMESH_VERSION) {
  $Tag = $env:DESKMESH_VERSION
} else {
  $Latest = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest" -Headers @{ "User-Agent" = "deskmesh-installer" }
  $Tag = $Latest.tag_name
}

$Archive = "deskmesh-$Tag-x86_64-pc-windows-msvc.zip"
$BaseUrl = "https://github.com/$Repo/releases/download/$Tag"
$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("deskmesh-install-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force $TmpDir | Out-Null

try {
  $ArchivePath = Join-Path $TmpDir $Archive
  $SumsPath = Join-Path $TmpDir "SHA256SUMS.txt"

  Write-Host "Downloading DeskMesh $Tag (x86_64-pc-windows-msvc)..."
  Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath
  Invoke-WebRequest -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath

  $ExpectedLine = Get-Content $SumsPath | Where-Object { $_ -match "\s$([regex]::Escape($Archive))$" } | Select-Object -First 1
  if (-not $ExpectedLine) {
    throw "Could not find checksum for $Archive in SHA256SUMS.txt"
  }
  $ExpectedHash = ($ExpectedLine -split '\s+')[0].ToLowerInvariant()
  $ActualHash = (Get-FileHash -Algorithm SHA256 $ArchivePath).Hash.ToLowerInvariant()
  if ($ActualHash -ne $ExpectedHash) {
    throw "SHA-256 mismatch for $Archive (expected $ExpectedHash, got $ActualHash)"
  }

  New-Item -ItemType Directory -Force $InstallDir | Out-Null
  Expand-Archive -Path $ArchivePath -DestinationPath $InstallDir -Force

  $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
  if (-not $UserPath -or ($UserPath.Split(';') -notcontains $InstallDir)) {
    $NewPath = if ($UserPath) { "$UserPath;$InstallDir" } else { $InstallDir }
    [Environment]::SetEnvironmentVariable("Path", $NewPath, "User")
    Write-Host "Added $InstallDir to User PATH (restart terminal to apply)."
  }

  Write-Host "Installed DeskMesh $Tag to $InstallDir"
  & (Join-Path $InstallDir "deskmesh.exe") --version
} finally {
  Remove-Item -Recurse -Force $TmpDir -ErrorAction SilentlyContinue
}
