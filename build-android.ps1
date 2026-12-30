# Builds the Rust code for Android arm64 (API 26+, AAudio needs 26).
#   .\build-android.ps1            -> cargo ndk check
#   .\build-android.ps1 build      -> debug build
#   .\build-android.ps1 build --release
# Needs: Android SDK + NDK in %LOCALAPPDATA%\Android\Sdk, `rustup target add aarch64-linux-android`,
# `cargo install cargo-ndk`, CMake. Output: target\android\aarch64-linux-android\...
param([string]$cmd = "check", [Parameter(ValueFromRemainingArguments = $true)][string[]]$rest)

$sdk = if ($env:ANDROID_HOME) { $env:ANDROID_HOME } else { "$env:LOCALAPPDATA\Android\Sdk" }
$ndk = Get-ChildItem "$sdk\ndk" -Directory | Sort-Object Name | Select-Object -Last 1 -ExpandProperty FullName
if (-not $ndk) { Write-Error "No NDK in $sdk\ndk"; exit 1 }
$tc = "$ndk\toolchains\llvm\prebuilt\windows-x86_64"
$api = 26

# Everything below changes only this run's environment; restored at the end.
$names = "ANDROID_HOME", "ANDROID_NDK_HOME", "ANDROID_NDK", "LIBCLANG_PATH", "CMAKE_GENERATOR", "Path", "BINDGEN_EXTRA_CLANG_ARGS_aarch64-linux-android"
$saved = @{}; foreach ($n in $names) { $saved[$n] = [Environment]::GetEnvironmentVariable($n, "Process") }

$env:ANDROID_HOME = $sdk
$env:ANDROID_NDK_HOME = $ndk
$env:ANDROID_NDK = $ndk
# rquickjs-sys generates its bindings with bindgen on Android; the NDK ships libclang.dll.
$env:LIBCLANG_PATH = "$tc\bin"
$clangVer = Get-ChildItem "$tc\lib\clang" -Directory | Select-Object -Last 1 -ExpandProperty Name
$s = $tc -replace '\\', '/'
[Environment]::SetEnvironmentVariable("BINDGEN_EXTRA_CLANG_ARGS_aarch64-linux-android",
    "--target=aarch64-linux-android$api --sysroot=$s/sysroot -isystem $s/lib/clang/$clangVer/include", "Process")
# libopus is built with CMake. The default Windows generator (Visual Studio) can't target Android;
# use Makefiles with the make.exe that ships in the NDK.
$env:CMAKE_GENERATOR = "Unix Makefiles"
$env:Path = "C:\Program Files\CMake\bin;$ndk\prebuilt\windows-x86_64\bin;$tc\bin;$env:Path"

$cargo = "$env:USERPROFILE\.cargo\bin\cargo.exe"
try {
    $targetDir = if ($env:YTMUSIC_ANDROID_TARGET) { $env:YTMUSIC_ANDROID_TARGET } else { "target\android" }
    & $cargo ndk -t arm64-v8a -P $api $cmd --target-dir $targetDir @rest
    $code = $LASTEXITCODE
} finally {
    foreach ($n in $names) { [Environment]::SetEnvironmentVariable($n, $saved[$n], "Process") }
}
exit $code
