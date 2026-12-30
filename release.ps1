# Publishes a new version. Installed copies pick it up by themselves.
#   .\release.ps1 -Notes "What changed"                  next patch version
#   .\release.ps1 -Version 0.3.0 -Notes "What changed"
#   .\release.ps1 -Version 0.3.0 -BuildOnly              build and sign, publish nothing
# Needs the signing key in this Windows account (KeyName below) and a signed-in gh.
param([string]$Version, [string]$Notes, [switch]$BuildOnly)
$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot
$Repo = "xAnkhh/ytmusic"
$KeyName = "Ytmusic.Release.xAnkhh.v1"
$Utf8 = New-Object Text.UTF8Encoding $false

function Assert-Ok($what) { if ($LASTEXITCODE -ne 0) { throw "$what failed" } }

if (-not $BuildOnly -and -not $Notes) { throw "say what changed with -Notes" }
if ((git branch --show-current) -ne "main") { throw "switch to main first" }
# Windows PowerShell can treat a program's stderr as an error; exit codes decide for programs.
$ErrorActionPreference = "Continue"
git fetch -q origin main; Assert-Ok "git fetch"
git merge-base --is-ancestor origin/main HEAD; Assert-Ok "main is behind GitHub: the check"
$old = [regex]::Match([IO.File]::ReadAllText("$PSScriptRoot\Cargo.toml"), '(?m)^version = "(\d+\.\d+\.\d+)"').Groups[1].Value
if (-not $Version) { $v = [version]$old; $Version = "$($v.Major).$($v.Minor).$($v.Build + 1)" }
if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw "versions look like 1.2.3" }
if (git ls-remote --tags origin "refs/tags/v$Version") { throw "v$Version is already published" }

$ErrorActionPreference = "Stop"
foreach ($f in "Cargo.toml", "installer\Cargo.toml") {
    $p = Join-Path $PSScriptRoot $f
    $text = [regex]::new('(?m)^version = "[^"]+"').Replace([IO.File]::ReadAllText($p), "version = `"$Version`"", 1)
    [IO.File]::WriteAllText($p, $text, $Utf8)
}

$ErrorActionPreference = "Continue"
cargo test --all-targets; Assert-Ok "tests"
& .\build-installer.ps1
$ErrorActionPreference = "Stop"

$out = "$PSScriptRoot\dist\v$Version"
New-Item -ItemType Directory -Force $out | Out-Null
Copy-Item dist\ytmusic-setup.exe, target\release\ytmusic.exe $out -Force
$setup = "$out\ytmusic-setup.exe"
if ((Get-Item $setup).VersionInfo.FileVersion -ne $Version) { throw "the installer has the wrong version" }

$hash = (Get-FileHash $setup -Algorithm SHA256).Hash.ToLower()
$payload = [ordered]@{ product = "ytmusic-setup-x64"; version = $Version; size = (Get-Item $setup).Length; sha256 = $hash } | ConvertTo-Json -Compress
$bytes = $Utf8.GetBytes($payload)
$key = [Security.Cryptography.CngKey]::Open($KeyName)
$rsa = New-Object Security.Cryptography.RSACng $key
try {
    $public = [Convert]::ToBase64String($rsa.ExportParameters($false).Modulus)
    if (-not [IO.File]::ReadAllText("$PSScriptRoot\src\update.rs").Contains($public)) { throw "this is not the key the app trusts" }
    $signature = $rsa.SignData($bytes, [Security.Cryptography.HashAlgorithmName]::SHA256, [Security.Cryptography.RSASignaturePadding]::Pkcs1)
} finally { $rsa.Dispose(); $key.Dispose() }
$manifest = [ordered]@{
    about     = "For ytmusic's automatic updates. To install ytmusic, download ytmusic-setup.exe instead."
    payload   = [Convert]::ToBase64String($bytes)
    signature = [Convert]::ToBase64String($signature)
} | ConvertTo-Json -Compress
[IO.File]::WriteAllText("$out\ytmusic.json", $manifest, $Utf8)
$sums = foreach ($f in "ytmusic-setup.exe", "ytmusic.exe") { "$((Get-FileHash "$out\$f" -Algorithm SHA256).Hash.ToLower())  $f`n" }
[IO.File]::WriteAllText("$out\SHA256SUMS.txt", -join $sums, $Utf8)
"built and signed $Version in dist\v$Version"
if ($BuildOnly) { return }

# Last look for private data in exactly what gets pushed. .git\private-words.txt holds one word
# per line and is never uploaded.
$ErrorActionPreference = "Continue"
git add -A; Assert-Ok "git add"
$words = @(Split-Path $env:USERPROFILE -Leaf)
if (Test-Path .git\private-words.txt) { $words += Get-Content .git\private-words.txt | Where-Object { $_.Trim() } }
foreach ($w in $words) {
    $hit = git grep --cached -lIiF -e $w
    if ($hit) { throw "private word found in: $($hit -join ', ')" }
    foreach ($log in "$Notes", "$(git log origin/main..HEAD --format=%an%ae%cn%ce%B)") {
        if ($log.IndexOf($w, [StringComparison]::OrdinalIgnoreCase) -ge 0) { throw "private word found in the notes or a commit message" }
    }
}
if (git ls-files -- "*.apk" "*.exe" "*.pem" "*.key") { throw "a file that must not be published is staged" }
if ((git config user.email) -notlike "*@users.noreply.github.com") { throw "git would publish your email address" }

git diff --cached --quiet
if ($LASTEXITCODE -ne 0) {
    git commit -q -m "ytmusic $Version" -m $Notes; Assert-Ok "git commit"
}
git push -q origin refs/heads/main:refs/heads/main; Assert-Ok "git push"
$body = @"
**[Download ytmusic for Windows x64](https://github.com/$Repo/releases/download/v$Version/ytmusic-setup.exe)**

$Notes

Installed copies update themselves from version 0.2.0 on. **ytmusic.exe** is the same app without an installer. The files are unsigned, so Windows may show a warning. SHA256SUMS.txt has their checksums.
"@
[IO.File]::WriteAllText("$out\notes.md", $body, $Utf8)
# A draft until every file is up, so nobody sees half a release.
gh release create "v$Version" -R $Repo --draft --target (git rev-parse HEAD) --title "ytmusic $Version for Windows" --notes-file "$out\notes.md" $setup "$out\ytmusic.exe" "$out\ytmusic.json" "$out\SHA256SUMS.txt"; Assert-Ok "uploading the release"
gh release edit "v$Version" -R $Repo --draft=false --latest; Assert-Ok "publishing the release"
"published https://github.com/$Repo/releases/tag/v$Version"
