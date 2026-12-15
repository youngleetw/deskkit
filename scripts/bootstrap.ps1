# Pure ASCII, BOM-free DeskKit bootstrap installer for Windows PowerShell 5.1 and PowerShell 7+.
# Downloads install.ps1 to a temporary file and runs it with -File to avoid irm | iex encoding/BOM issues.
# Usage:
#   irm https://github.com/youngleetw/deskkit/releases/latest/download/bootstrap.ps1 | iex
$ErrorActionPreference = "Stop"
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

$repo = if ($env:DESKKIT_REPO) { $env:DESKKIT_REPO } else { "youngleetw/deskkit" }
$version = if ($env:DESKKIT_VERSION) { $env:DESKKIT_VERSION } else { "latest" }
$baseUrl = if ($version -eq "latest") {
    "https://github.com/$repo/releases/latest/download"
} else {
    $tag = "v" + $version.TrimStart("v")
    "https://github.com/$repo/releases/download/$tag"
}

$tmpDir = Join-Path ([IO.Path]::GetTempPath()) ("deskkit-bootstrap-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null
try {
    $installer = Join-Path $tmpDir "install.ps1"
    $headers = @{ "User-Agent" = "deskkit-bootstrap" }
    if ($env:GITHUB_TOKEN) { $headers["Authorization"] = "Bearer $($env:GITHUB_TOKEN)" }

    Write-Host "==> Downloading DeskKit installer ($repo, $version)..." -ForegroundColor Cyan
    Invoke-WebRequest -Uri "$baseUrl/install.ps1" -Headers $headers -OutFile $installer -UseBasicParsing

    $psExe = (Get-Process -Id $PID).Path
    $psArgs = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", $installer, "-Repo", $repo, "-Version", $version)
    if ($env:DESKKIT_INSTALL_DIR) { $psArgs += @("-InstallDir", $env:DESKKIT_INSTALL_DIR) }
    if ($env:DESKKIT_AUTOSTART -eq "1") { $psArgs += "-Autostart" }
    if ($env:DESKKIT_NO_LAUNCH -eq "1") { $psArgs += "-NoLaunch" }

    & $psExe @psArgs
    if ($LASTEXITCODE -ne 0) {
        throw "DeskKit installer exited with code $LASTEXITCODE."
    }
}
finally {
    if (Test-Path $tmpDir) {
        Remove-Item -Recurse -Force $tmpDir -ErrorAction SilentlyContinue
    }
}
