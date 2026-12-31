# Ride CLI installer for Windows PowerShell (5.1+ and 7+).
#
# Usage:
#   irm https://raw.githubusercontent.com/sheason2019/Ride/main/scripts/install.ps1 | iex
#
# Optional environment variables:
#   $env:RIDE_VERSION        Pin a release tag or semver (e.g. v0.1.2 or 0.1.2-rc.2)
#   $env:RIDE_CHANNEL        Release channel: stable (default) or beta
#   $env:RIDE_INSTALL_DIR    Destination directory (default: $HOME\.local\bin)
#   $env:RIDE_REPO           GitHub repository (default: sheason2019/Ride)
#   $env:RIDE_NO_VERIFY      Set to 1 to skip SHA-256 verification against SHA256SUMS.txt
#   $env:RIDE_NO_MODIFY_PATH Set to 1 to skip adding RIDE_INSTALL_DIR to User PATH
#   $env:GITHUB_TOKEN        Optional GitHub API token to avoid anonymous rate limits

& {
    $ErrorActionPreference = "Stop"
    $ProgressPreference = "SilentlyContinue"

    try {
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    } catch {
        # PowerShell Core manages TLS protocols natively.
    }

    $Repo = if ($env:RIDE_REPO -and $env:RIDE_REPO.Trim()) { $env:RIDE_REPO.Trim() } else { "sheason2019/Ride" }
    $Channel = if ($env:RIDE_CHANNEL -and $env:RIDE_CHANNEL.Trim()) { $env:RIDE_CHANNEL.Trim() } else { "stable" }
    $Version = if ($env:RIDE_VERSION) { $env:RIDE_VERSION.Trim() } else { "" }
    $InstallDir = if ($env:RIDE_INSTALL_DIR -and $env:RIDE_INSTALL_DIR.Trim()) { $env:RIDE_INSTALL_DIR.Trim() } else { Join-Path $HOME ".local\bin" }
    $NoVerify = $env:RIDE_NO_VERIFY -eq "1"
    $NoModifyPath = $env:RIDE_NO_MODIFY_PATH -eq "1"

    if ($Channel -ne "stable" -and $Channel -ne "beta") {
        throw "Invalid RIDE_CHANNEL '$Channel' (expected 'stable' or 'beta')."
    }

    $Arch = ""
    try {
        $Arch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
    } catch {
        $Arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    }

    switch -Regex ($Arch) {
        "^(X64|AMD64)$" { $Target = "x86_64-pc-windows-msvc" }
        default {
            throw "No prebuilt Windows binary for '$Arch' (supported: x86_64; build with 'cargo install --locked ride-cli')."
        }
    }

    $Headers = @{
        "Accept"     = "application/vnd.github+json"
        "User-Agent" = "ride-installer"
    }
    if ($env:GITHUB_TOKEN) {
        $Headers["Authorization"] = "Bearer $($env:GITHUB_TOKEN)"
    }

    if ($Version) {
        $NormalizedVer = $Version.TrimStart('v', 'V')
        if (-not $NormalizedVer) {
            throw "Invalid RIDE_VERSION '$Version'."
        }
        $Tag = "v$NormalizedVer"
    } else {
        $ReleasesUrl = "https://api.github.com/repos/$Repo/releases?per_page=30"
        $Releases = Invoke-RestMethod -Uri $ReleasesUrl -Headers $Headers
        $AppReleases = @($Releases | Where-Object { -not $_.draft -and $_.tag_name -match '^v[0-9]' })
        if ($AppReleases.Count -eq 0) {
            throw "No published Ride CLI release found in $Repo."
        }
        if ($Channel -eq "beta") {
            $Tag = $AppReleases[0].tag_name
        } else {
            $Stable = $AppReleases | Where-Object { -not $_.prerelease } | Select-Object -First 1
            if ($Stable) {
                $Tag = $Stable.tag_name
            } else {
                $Tag = $AppReleases[0].tag_name
                Write-Host "No stable release published yet; installing latest pre-release $Tag."
            }
        }
    }

    $Archive = "ride-$Tag-$Target.zip"
    $BaseUrl = "https://github.com/$Repo/releases/download/$Tag"
    $ArchiveUrl = "$BaseUrl/$Archive"
    $SumsUrl = "$BaseUrl/SHA256SUMS.txt"

    $TmpDir = Join-Path ([IO.Path]::GetTempPath()) ("ride-install-" + [Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null

    try {
        $ArchivePath = Join-Path $TmpDir $Archive
        Write-Host "Downloading Ride CLI $Tag ($Target)..."
        Invoke-WebRequest -Uri $ArchiveUrl -OutFile $ArchivePath -UseBasicParsing

        if (-not $NoVerify) {
            $SumsPath = Join-Path $TmpDir "SHA256SUMS.txt"
            Invoke-WebRequest -Uri $SumsUrl -OutFile $SumsPath -UseBasicParsing
            $Expected = $null
            foreach ($Line in (Get-Content -Path $SumsPath)) {
                if ($Line -match '^([0-9a-fA-F]{64})\s+\*?(.+)$' -and $Matches[2].Trim() -eq $Archive) {
                    $Expected = $Matches[1].ToLowerInvariant()
                    break
                }
            }
            if (-not $Expected) {
                throw "Checksum for $Archive not found in SHA256SUMS.txt."
            }
            $Actual = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
            if ($Actual -ne $Expected) {
                throw "SHA-256 mismatch for ${Archive}: expected $Expected, got $Actual."
            }
            Write-Host "Verified SHA-256 checksum."
        }

        $ExtractDir = Join-Path $TmpDir "extract"
        Expand-Archive -Path $ArchivePath -DestinationPath $ExtractDir -Force
        $SourceBin = Join-Path $ExtractDir "ride.exe"
        if (-not (Test-Path $SourceBin)) {
            throw "Expected 'ride.exe' inside $Archive."
        }

        New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
        $DestBin = Join-Path $InstallDir "ride.exe"
        Copy-Item -Path $SourceBin -Destination $DestBin -Force

        Write-Host "Installed: $DestBin"
        & $DestBin --version
        if ($LASTEXITCODE -ne 0) {
            throw "Installed binary '$DestBin' failed to execute (exit code $LASTEXITCODE)."
        }

        if (-not $NoModifyPath) {
            $NormalizedDest = $InstallDir.TrimEnd('\')
            $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
            $UserEntries = @()
            if ($UserPath) {
                $UserEntries = @($UserPath -split ';' | Where-Object { $_ -and $_.Trim() -ne "" })
            }
            $AlreadyInUserPath = $false
            foreach ($Entry in $UserEntries) {
                if ($Entry.Trim().TrimEnd('\') -ieq $NormalizedDest) {
                    $AlreadyInUserPath = $true
                    break
                }
            }
            if (-not $AlreadyInUserPath) {
                $NewUserPath = if ($UserEntries.Count -gt 0) {
                    ($UserEntries + $InstallDir) -join ';'
                } else {
                    $InstallDir
                }
                [Environment]::SetEnvironmentVariable("Path", $NewUserPath, "User")
                Write-Host "Added $InstallDir to your User PATH (restart new terminals if needed)."
            }
            $SessionEntries = @(($env:Path -split ';') | Where-Object { $_ -and $_.Trim() -ne "" })
            $AlreadyInSession = $false
            foreach ($Entry in $SessionEntries) {
                if ($Entry.Trim().TrimEnd('\') -ieq $NormalizedDest) {
                    $AlreadyInSession = $true
                    break
                }
            }
            if (-not $AlreadyInSession) {
                $env:Path = "$InstallDir;$env:Path"
            }
        }

        $ModuleRef = if ($Tag -like '*-*') { "ghcr.io/sheason2019/ride-std-chat:nightly" } else { "ghcr.io/sheason2019/ride-std-chat" }
        Write-Host ""
        Write-Host "Next steps:"
        Write-Host "  ride central                              # start local Central"
        Write-Host "  ride module install $ModuleRef"
        Write-Host "  ride                                      # open Terminal TUI"
    } finally {
        Remove-Item -Path $TmpDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
