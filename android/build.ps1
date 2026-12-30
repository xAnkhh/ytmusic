# Builds the Android app: the Rust core (libytmusic_android.so) and the APK.
#   .\android\build.ps1            -> release APK (signed with the local debug key)
#   .\android\build.ps1 debug      -> debug APK
# Output: dist\ytmusic.apk
param([string]$variant = "release")

$ErrorActionPreference = "Continue"
$root = Split-Path $PSScriptRoot -Parent
Push-Location $root
try {
    $profileArgs = @()
    $profileDir = "debug"
    if ($variant -eq "release") { $profileArgs = @("--release"); $profileDir = "release" }
    & "$root\build-android.ps1" build --manifest-path android\rust\Cargo.toml @profileArgs
    if ($LASTEXITCODE -ne 0) { Write-Error "Rust build failed"; exit 1 }

    $libs = "$root\android\app\src\main\jniLibs\arm64-v8a"
    New-Item -ItemType Directory -Force $libs | Out-Null
    $targetDir = if ($env:YTMUSIC_ANDROID_TARGET) { $env:YTMUSIC_ANDROID_TARGET } else { "$root\target\android" }
    Copy-Item "$targetDir\aarch64-linux-android\$profileDir\libytmusic_android.so" $libs -Force

    if (-not $env:JAVA_HOME) {
        $jdk = Get-ChildItem "C:\Program Files\Amazon Corretto" -Directory -ErrorAction SilentlyContinue | Sort-Object Name | Select-Object -Last 1
        if ($jdk) { $env:JAVA_HOME = $jdk.FullName }
    }
    Push-Location "$root\android"
    $task = if ($variant -eq "release") { "assembleRelease" } else { "assembleDebug" }
    & .\gradlew.bat --no-daemon -q $task
    $code = $LASTEXITCODE
    Pop-Location
    if ($code -ne 0) { Write-Error "Gradle build failed"; exit 1 }

    $apk = Get-ChildItem "$root\android\app\build\outputs\apk\$variant\*.apk" | Select-Object -First 1
    New-Item -ItemType Directory -Force "$root\dist" | Out-Null
    Copy-Item $apk.FullName "$root\dist\ytmusic.apk" -Force
    $mb = [math]::Round((Get-Item "$root\dist\ytmusic.apk").Length / 1MB, 1)
    Write-Host "dist\ytmusic.apk  $variant  $mb MB"
} finally {
    Pop-Location
}
