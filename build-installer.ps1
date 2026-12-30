# Builds dist\ytmusic-setup.exe: the release app embedded in a per-user installer.
# Run from the project folder:  .\build-installer.ps1
# cargo prints progress on stderr; failures are caught through $LASTEXITCODE below.
Set-Location $PSScriptRoot
if (-not (Get-Command cmake -ErrorAction SilentlyContinue)) { $env:PATH += ";C:\Program Files\CMake\bin" }
$cargo = "$env:USERPROFILE\.cargo\bin\cargo.exe"

# Compiled code records source paths, which contain the Windows user name. Shorten them.
# This variable replaces the flags in .cargo\config.toml, so crt-static is repeated here.
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$env:USERPROFILE\.cargo" }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { "$env:USERPROFILE\.rustup" }
$env:CARGO_ENCODED_RUSTFLAGS = @(
    "-Ctarget-feature=+crt-static"
    "--remap-path-prefix=$env:USERPROFILE=home"
    "--remap-path-prefix=$rustupHome=rustup"
    "--remap-path-prefix=$cargoHome=cargo"
    "--remap-path-prefix=$PSScriptRoot=ytmusic"
) -join [char]0x1f
# The same for C code. cl.exe reads CL itself, which copes with spaces. Some crates use 8.3 names.
$fso = New-Object -ComObject Scripting.FileSystemObject
$env:CL = (@($cargoHome, $PSScriptRoot) | ForEach-Object { $_; $fso.GetFolder($_).ShortPath } | Select-Object -Unique |
    ForEach-Object { "`"/d1trimfile:$_\\`"" }) -join " "

& $cargo build --release --bin ytmusic
if ($LASTEXITCODE -ne 0) { throw "building ytmusic failed" }

$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$env:YTMUSIC_EXE = (Resolve-Path "target\release\ytmusic.exe").Path
$env:YTMUSIC_VERSION = $version
& $cargo build --release --manifest-path installer\Cargo.toml --target-dir target\installer
if ($LASTEXITCODE -ne 0) { throw "building the installer failed" }

New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item "target\installer\release\ytmusic-setup.exe" "dist\ytmusic-setup.exe" -Force
$bytes = [IO.File]::ReadAllBytes((Resolve-Path "dist\ytmusic-setup.exe").Path) # contains ytmusic.exe
foreach ($enc in [Text.Encoding]::GetEncoding(28591), [Text.Encoding]::Unicode) {
    foreach ($offset in 0, 1) {
        $text = $enc.GetString($bytes, $offset, $bytes.Length - $offset)
        foreach ($private in $env:USERPROFILE, $PSScriptRoot) {
            if ($text.IndexOf($private, [StringComparison]::OrdinalIgnoreCase) -ge 0) { throw "the build still contains the path $private" }
        }
    }
}
$size = (Get-Item "dist\ytmusic-setup.exe").Length / 1MB
"dist\ytmusic-setup.exe  version $version  {0:N1} MB" -f $size
