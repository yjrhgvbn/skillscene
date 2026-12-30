<#
.SYNOPSIS
    SkillScene zero-compile installer for Windows (x86_64).
.DESCRIPTION
    Downloads the prebuilt Windows x86_64 archive and checksums.txt from GitHub Releases
    (with automatic retry & GitHub mirror fallback), verifies SHA-256, and runs `skillscene.exe init`
    to auto-detect AI tools and deploy the `skillscene` skill.
.EXAMPLE
    irm https://raw.githubusercontent.com/yjrhgvbn/skillscene/main/install.ps1 | iex
#>
param(
    [string]$Version = $env:SKILLSCENE_VERSION,
    [string]$Mirror = $env:SKILLSCENE_GITHUB_MIRROR,
    [switch]$NoMirror,
    [switch]$NoMetaSkill,
    [switch]$NoModifyPath
)

$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$Repo = 'yjrhgvbn/skillscene'
$Target = 'x86_64-pc-windows-msvc'
$DefaultFallbackMirrors = @('https://gh-proxy.com/', 'https://ghfast.top/', 'https://ghproxy.net/')

if ($env:SKILLSCENE_NO_META_SKILL -in @('1', 'true', 'TRUE', 'yes')) {
    $NoMetaSkill = $true
}
if ($env:SKILLSCENE_NO_MODIFY_PATH -in @('1', 'true', 'TRUE', 'yes')) {
    $NoModifyPath = $true
}

if (-not [string]::IsNullOrWhiteSpace($Mirror) -and $Mirror.Trim().ToLowerInvariant() -in @('off', 'none', 'direct')) {
    $NoMirror = $true
    $Mirror = ''
}

function Normalize-MirrorList {
    param([string]$Raw)
    $List = New-Object System.Collections.Generic.List[string]
    if ([string]::IsNullOrWhiteSpace($Raw)) { return $List }
    foreach ($Part in ($Raw -split ',')) {
        $Trimmed = $Part.Trim()
        if ([string]::IsNullOrWhiteSpace($Trimmed)) { continue }
        if ($Trimmed.StartsWith('https://') -or $Trimmed.StartsWith('http://')) {
            $Norm = $Trimmed.TrimEnd('/') + '/'
            if (-not $List.Contains($Norm)) { $List.Add($Norm) }
        } else {
            Write-Warning "Ignoring invalid mirror prefix '$Trimmed' (must start with http:// or https://)"
        }
    }
    return $List
}

function Apply-MirrorPrefix {
    param([string]$Candidate, [string]$Url)
    if ($Candidate -eq 'DIRECT') { return $Url }
    return "$Candidate$Url"
}

function Test-ValidTag {
    param([string]$Tag)
    return (-not [string]::IsNullOrWhiteSpace($Tag)) -and ($Tag -match '^v[0-9][^\s/?#<]*$')
}

function Test-ValidSha256 {
    param([string]$Hash)
    return (-not [string]::IsNullOrWhiteSpace($Hash)) -and ($Hash -match '^[0-9a-fA-F]{64}$')
}

function Invoke-DownloadWithRetry {
    param(
        [string]$Uri,
        [string]$OutFile,
        [int]$TimeoutSec = 90,
        [int]$Attempts = 2
    )
    for ($i = 1; $i -le $Attempts; $i++) {
        try {
            Invoke-WebRequest -Uri $Uri -OutFile $OutFile -UseBasicParsing -TimeoutSec $TimeoutSec
            return $true
        } catch {
            if ($i -lt $Attempts) { Start-Sleep -Seconds 1 }
        }
    }
    return $false
}

function Resolve-TagFromRedirect {
    param([string]$Url)
    try {
        $Req = [System.Net.HttpWebRequest]::Create($Url)
        $Req.Method = 'HEAD'
        $Req.AllowAutoRedirect = $true
        $Req.Timeout = 15000
        $Req.UserAgent = 'skillscene-installer'
        $Resp = $Req.GetResponse()
        try {
            $FinalUri = $Resp.ResponseUri.AbsoluteUri
        } finally {
            $Resp.Close()
        }
        if ($FinalUri -match '/releases/tag/(v[0-9][^/?#]+)') {
            return $Matches[1]
        }
    } catch {
        return $null
    }
    return $null
}

function Parse-ExpectedSha256 {
    param([string]$ChecksumsPath, [string]$ArchiveName)
    foreach ($Line in (Get-Content -Path $ChecksumsPath -ErrorAction SilentlyContinue)) {
        $TrimLine = $Line.Trim()
        if ([string]::IsNullOrWhiteSpace($TrimLine)) { continue }
        $Parts = $TrimLine -split '\s+'
        if ($Parts.Length -ge 2) {
            $FileName = $Parts[1].TrimStart('*')
            if ($FileName -eq $ArchiveName) {
                $Candidate = $Parts[0].ToLowerInvariant()
                if (Test-ValidSha256 $Candidate) { return $Candidate }
            }
        }
    }
    return $null
}

$UserMirrors = if ($NoMirror) { New-Object System.Collections.Generic.List[string] } else { Normalize-MirrorList $Mirror }
$Candidates = New-Object System.Collections.Generic.List[string]
if ($NoMirror) {
    $Candidates.Add('DIRECT')
} elseif ($UserMirrors.Count -gt 0) {
    foreach ($m in $UserMirrors) { $Candidates.Add($m) }
    $Candidates.Add('DIRECT')
} else {
    $Candidates.Add('DIRECT')
    foreach ($m in $DefaultFallbackMirrors) { $Candidates.Add($m) }
}

if ([string]::IsNullOrWhiteSpace($Version)) {
    Write-Host "Resolving latest SkillScene release from $Repo..."
    $Tag = $null
    foreach ($Cand in $Candidates) {
        if ($Cand -eq 'DIRECT') {
            try {
                $ReleaseApi = "https://api.github.com/repos/$Repo/releases/latest"
                $Release = Invoke-RestMethod -Uri $ReleaseApi -TimeoutSec 15 -Headers @{ 'Accept' = 'application/vnd.github+json'; 'User-Agent' = 'skillscene-installer' }
                if (Test-ValidTag $Release.tag_name) {
                    $Tag = $Release.tag_name
                    break
                }
            } catch {}
            $RedirTag = Resolve-TagFromRedirect "https://github.com/$Repo/releases/latest"
            if (Test-ValidTag $RedirTag) {
                $Tag = $RedirTag
                break
            }
        } else {
            $LatestUrl = Apply-MirrorPrefix $Cand "https://github.com/$Repo/releases/latest"
            $RedirTag = Resolve-TagFromRedirect $LatestUrl
            if (Test-ValidTag $RedirTag) {
                $Tag = $RedirTag
                break
            }
        }
    }
    if (-not (Test-ValidTag $Tag)) {
        throw "Failed to resolve latest release tag from https://github.com/$Repo/releases. Try passing -Mirror 'https://gh-proxy.com/' or -Version 'v0.4.0'."
    }
} else {
    $Trimmed = $Version.Trim()
    $Tag = if ($Trimmed.StartsWith('v')) { $Trimmed } else { "v$Trimmed" }
}

$Archive = "skillscene-$Tag-$Target.zip"
$BaseUrl = "https://github.com/$Repo/releases/download/$Tag"
$TempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("skillscene-install-" + [Guid]::NewGuid().ToString('N'))

New-Item -ItemType Directory -Path $TempDir -Force | Out-Null

try {
    $ArchivePath = Join-Path $TempDir $Archive
    $ChecksumsPath = Join-Path $TempDir 'checksums.txt'
    $DirectChecksumsPath = Join-Path $TempDir 'checksums-direct.txt'
    $ExtractDir = Join-Path $TempDir 'extract'

    Write-Host "Installing SkillScene $Tag ($Target)..."

    $DirectExpectedHash = $null
    if ($UserMirrors.Count -eq 0) {
        if (Invoke-DownloadWithRetry -Uri "$BaseUrl/checksums.txt" -OutFile $DirectChecksumsPath -TimeoutSec 15 -Attempts 1) {
            $DirectExpectedHash = Parse-ExpectedSha256 -ChecksumsPath $DirectChecksumsPath -ArchiveName $Archive
        }
    }

    $DownloadOk = $false
    $UsedCandidate = $null
    $ActualHash = $null

    foreach ($Cand in $Candidates) {
        $ArchiveUri = Apply-MirrorPrefix $Cand "$BaseUrl/$Archive"
        $ChecksumsUri = Apply-MirrorPrefix $Cand "$BaseUrl/checksums.txt"
        if ($Cand -eq 'DIRECT') {
            Write-Host "  Downloading $Archive..."
        } else {
            Write-Host "  Downloading $Archive via mirror $Cand..."
        }

        if (Test-Path $ArchivePath) { Remove-Item -Path $ArchivePath -Force -ErrorAction SilentlyContinue }
        if (Test-Path $ChecksumsPath) { Remove-Item -Path $ChecksumsPath -Force -ErrorAction SilentlyContinue }

        if (-not (Invoke-DownloadWithRetry -Uri $ArchiveUri -OutFile $ArchivePath -TimeoutSec 90 -Attempts 2)) {
            Write-Warning "Download failed from $Cand, trying next source..."
            continue
        }

        $ExpectedHash = $DirectExpectedHash
        if ([string]::IsNullOrWhiteSpace($ExpectedHash)) {
            if (-not (Invoke-DownloadWithRetry -Uri $ChecksumsUri -OutFile $ChecksumsPath -TimeoutSec 20 -Attempts 2)) {
                Write-Warning "Failed to fetch checksums.txt from $Cand, trying next source..."
                continue
            }
            $ExpectedHash = Parse-ExpectedSha256 -ChecksumsPath $ChecksumsPath -ArchiveName $Archive
            if ([string]::IsNullOrWhiteSpace($ExpectedHash)) {
                Write-Warning "Invalid checksums.txt response from $Cand, trying next source..."
                continue
            }
        }

        $ActualHash = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($ActualHash -ne $ExpectedHash) {
            Write-Warning "SHA-256 mismatch from $Cand (expected $ExpectedHash, got $ActualHash), trying next source..."
            continue
        }

        $DownloadOk = $true
        $UsedCandidate = $Cand
        break
    }

    if (-not $DownloadOk) {
        throw "Failed to download and verify $Archive from all candidate sources. Try passing -Mirror 'https://gh-proxy.com/' or download manually from https://github.com/$Repo/releases/tag/$Tag"
    }

    Write-Host "  SHA-256 verified ($ActualHash)."

    Expand-Archive -Path $ArchivePath -DestinationPath $ExtractDir -Force
    $ExtractedExe = Join-Path $ExtractDir 'skillscene.exe'
    if (-not (Test-Path -Path $ExtractedExe -PathType Leaf)) {
        throw "Archive did not contain expected 'skillscene.exe'."
    }

    if ($NoMetaSkill) {
        Write-Host "  Installing SkillScene CLI binary (-NoMetaSkill)..."
        & $ExtractedExe init --no-skill --no-sync
    } else {
        Write-Host "  Initializing SkillScene (auto-detecting AI tools & deploying skillscene skill)..."
        & $ExtractedExe init
    }

    if ($LASTEXITCODE -ne 0) {
        throw "skillscene init exited with code $LASTEXITCODE"
    }

    if ($UserMirrors.Count -gt 0) {
        $PersistMirror = ($UserMirrors -join ',')
        & $ExtractedExe settings --github-mirror $PersistMirror *> $null
        if ($LASTEXITCODE -eq 0) {
            Write-Host "  Saved GitHub mirror to SkillScene settings ($PersistMirror)."
        }
    }

    $InstallHome = if (-not [string]::IsNullOrWhiteSpace($env:SKILLSCENE_HOME)) {
        $env:SKILLSCENE_HOME
    } else {
        Join-Path $HOME '.skillscene'
    }
    $BinDir = Join-Path $InstallHome 'bin'
    $InstalledExe = Join-Path $BinDir 'skillscene.exe'

    Write-Host ""
    Write-Host "SkillScene $Tag installed successfully!"
    Write-Host "  Binary: $InstalledExe"
    if ($UserMirrors.Count -eq 0 -and $UsedCandidate -and $UsedCandidate -ne 'DIRECT') {
        Write-Host "  Tip: Direct GitHub was unavailable; downloaded via fallback mirror $UsedCandidate."
        Write-Host "       To also accelerate future skill downloads & upgrades, run:"
        Write-Host "       & `"$InstalledExe`" settings --github-mirror $UsedCandidate"
    }

    $UserPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $PathEntries = if ($UserPath) { $UserPath -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) } | ForEach-Object { $_.Trim().TrimEnd('\') } } else { @() }
    $NormalizedBin = $BinDir.TrimEnd('\')

    if ($PathEntries -notcontains $NormalizedBin) {
        $PathUpdated = $false
        if (-not $NoModifyPath) {
            try {
                $NewUserPath = if ([string]::IsNullOrWhiteSpace($UserPath)) {
                    $BinDir
                } else {
                    ($UserPath.TrimEnd(';')) + ";$BinDir"
                }
                [Environment]::SetEnvironmentVariable('Path', $NewUserPath, 'User')
                if (($env:Path -split ';' | ForEach-Object { $_.Trim().TrimEnd('\') }) -notcontains $NormalizedBin) {
                    $env:Path = "$BinDir;$env:Path"
                }
                $PathUpdated = $true
            } catch {
                $PathUpdated = $false
            }
        }

        if ($PathUpdated) {
            Write-Host ""
            Write-Host "Added '$BinDir' to your User PATH (and enabled it in this session)."
            Write-Host "Next steps:"
            Write-Host "  skillscene ui          # Launch the local Web UI (http://127.0.0.1:17320)"
            Write-Host "  skillscene status      # Inspect current skills and tool budgets"
        } else {
            Write-Host ""
            Write-Host "Note: '$BinDir' is not yet in your User PATH."
            Write-Host "Run the following command once to add it permanently (then reopen PowerShell):"
            Write-Host ""
            Write-Host "  [Environment]::SetEnvironmentVariable('Path', [Environment]::GetEnvironmentVariable('Path', 'User') + ';$BinDir', 'User')"
            Write-Host ""
            Write-Host "Or launch the local Web UI right now:"
            Write-Host "  & `"$InstalledExe`" ui"
        }
    } else {
        Write-Host ""
        Write-Host "Next steps:"
        Write-Host "  skillscene ui          # Launch the local Web UI (http://127.0.0.1:17320)"
        Write-Host "  skillscene status      # Inspect current skills and tool budgets"
    }
} finally {
    if (Test-Path -Path $TempDir) {
        Remove-Item -Path $TempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
