# Installs the official Android Emulator + an x86_64 Play Store image, and creates the "DroidBox" AVD.
# Run in a normal PowerShell window (you will be asked to accept the Android SDK license).
#   powershell -ExecutionPolicy Bypass -File .\setup-android.ps1
param(
    [string]$SdkRoot = "$env:LOCALAPPDATA\Android\Sdk",
    [string]$Api = "35",
    [string]$AvdName = "DroidBox",
    [int]$RamMB = 4096,
    [int]$Cores = 4,
    [string]$DataSize = "16G",
    [string]$ToolsZip = "commandlinetools-win-11076708_latest.zip",
    # Path to droidbox.exe to open when done (the installer passes this).
    [string]$Launch = ""
)
$ErrorActionPreference = "Stop"
# Keep the window open on errors so they can be read (the installer runs this in its own window).
trap {
    Write-Host ""
    Write-Host "Error: $_" -ForegroundColor Red
    Read-Host "Press Enter to close"
    exit 1
}

if (-not (Get-Command java -ErrorAction SilentlyContinue)) {
    throw "Java 17 or newer is required (sdkmanager needs it)"
}

$env:ANDROID_HOME = $SdkRoot
$env:ANDROID_SDK_ROOT = $SdkRoot
$bin = Join-Path $SdkRoot "cmdline-tools\latest\bin"

# 1) Android command-line tools (sdkmanager / avdmanager)
if (-not (Test-Path "$bin\sdkmanager.bat")) {
    Write-Host "== Downloading Android command-line tools ($ToolsZip)"
    New-Item -ItemType Directory -Force $SdkRoot | Out-Null
    $tmp = Join-Path $env:TEMP "droidbox-cmdline-tools"
    if (Test-Path $tmp) { Remove-Item -Recurse -Force $tmp }
    New-Item -ItemType Directory -Force $tmp | Out-Null
    $zip = Join-Path $tmp $ToolsZip
    Invoke-WebRequest "https://dl.google.com/android/repository/$ToolsZip" -OutFile $zip
    Expand-Archive $zip -DestinationPath $tmp
    New-Item -ItemType Directory -Force (Join-Path $SdkRoot "cmdline-tools") | Out-Null
    Move-Item (Join-Path $tmp "cmdline-tools") (Join-Path $SdkRoot "cmdline-tools\latest")
    Remove-Item -Recurse -Force $tmp
}

# 2) License (interactive: read it and answer y yourself)
Write-Host "== Accepting the Android SDK licenses"
& "$bin\sdkmanager.bat" --sdk_root="$SdkRoot" --licenses

# 3) Emulator, adb and a fast x86_64 image with Play Store (can run most ARM apps too)
$image = "system-images;android-$Api;google_apis_playstore;x86_64"
Write-Host "== Installing emulator, platform-tools, $image (about 2-3 GB)"
& "$bin\sdkmanager.bat" --sdk_root="$SdkRoot" "platform-tools" "emulator" $image
if ($LASTEXITCODE -ne 0) { throw "sdkmanager failed" }

# 4) Create the AVD
Write-Host "== Creating device $AvdName"
"no" | & "$bin\avdmanager.bat" create avd -n $AvdName -k $image -d pixel_6 --force
if ($LASTEXITCODE -ne 0) { throw "avdmanager failed" }

# 5) Tune it for speed
$avdHome = if ($env:ANDROID_AVD_HOME) { $env:ANDROID_AVD_HOME } else { Join-Path $env:USERPROFILE ".android\avd" }
$config = Join-Path $avdHome "$AvdName.avd\config.ini"
$settings = [ordered]@{
    "hw.ramSize"              = "$RamMB"
    "hw.cpu.ncore"            = "$Cores"
    "hw.keyboard"             = "yes"
    "hw.gpu.enabled"          = "yes"
    "hw.gpu.mode"             = "host"
    "disk.dataPartition.size" = $DataSize
    "fastboot.forceFastBoot"  = "yes"
    "showDeviceFrame"         = "no"
    # 16:9 landscape like BlueStacks, so the window can fill a 1080p monitor (F11)
    "hw.lcd.width"            = "1920"
    "hw.lcd.height"           = "1080"
    "hw.lcd.density"          = "240"
    "hw.initialOrientation"   = "landscape"
    "skin.name"               = "1920x1080"
    "skin.dynamic"            = "yes"
}
$lines = [System.Collections.Generic.List[string]](Get-Content $config)
$lines.RemoveAll({ param($l) $l -like "skin.path=*" }) | Out-Null
foreach ($key in $settings.Keys) {
    $idx = $lines.FindIndex({ param($l) $l -like "$key=*" })
    $entry = "$key=$($settings[$key])"
    if ($idx -ge 0) { $lines[$idx] = $entry } else { $lines.Add($entry) }
}
Set-Content -Path $config -Value $lines -Encoding ascii

Write-Host ""
Write-Host "Done: SDK at $SdkRoot, device $AvdName (RAM $RamMB MB, $Cores cores)"
if ($Launch -and (Test-Path $Launch)) {
    Write-Host "Starting DroidBox..."
    Start-Process $Launch
    Start-Sleep -Seconds 3
} else {
    Write-Host "You can start DroidBox now (the first boot takes longer than usual)"
    Read-Host "Press Enter to close"
}
