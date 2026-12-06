# Builds the DroidBox keyboard (assets\droidbox-ime.apk) without Gradle.
# Needs JDK 17 and, in the Android SDK, "build-tools;35.0.0" and "platforms;android-35":
#   sdkmanager "build-tools;35.0.0" "platforms;android-35"
#   powershell -ExecutionPolicy Bypass -File .\ime\build-apk.ps1
# Keep -VersionCode in step with VERSION in src/ime.rs.
param(
    [int]$VersionCode = 3,
    [string]$Out = (Join-Path $PSScriptRoot "..\assets\droidbox-ime.apk")
)

function Invoke-Tool {
    & $args[0] $args[1..($args.Count - 1)]
    if ($LASTEXITCODE -ne 0) { throw "$(Split-Path $args[0] -Leaf) failed ($LASTEXITCODE)" }
}

$sdk = @($env:ANDROID_HOME, $env:ANDROID_SDK_ROOT, "$env:LOCALAPPDATA\Android\Sdk") | Where-Object { $_ -and (Test-Path "$_\build-tools") } | Select-Object -First 1
if (-not $sdk) { throw "Android SDK with build-tools not found" }
$bt = Get-ChildItem "$sdk\build-tools" -Directory | Sort-Object { [version]($_.Name -replace '-.*', '') } | Select-Object -Last 1
$jar = Get-ChildItem "$sdk\platforms\*\android.jar" | Sort-Object FullName | Select-Object -Last 1
if (-not $bt -or -not $jar) { throw "need build-tools and a platform (android.jar)" }
Write-Host "build-tools $($bt.Name), $($jar.Directory.Name)"

$src = $PSScriptRoot
$work = Join-Path $env:TEMP "droidbox-ime-build"
if (Test-Path $work) { Remove-Item -Recurse -Force $work }
New-Item -ItemType Directory -Force "$work\classes", "$work\dex" | Out-Null

# 1) resources + manifest
Invoke-Tool "$($bt.FullName)\aapt2.exe" compile --dir "$src\res" -o "$work\res.zip"
Invoke-Tool "$($bt.FullName)\aapt2.exe" link -o "$work\base.apk" -I $jar.FullName --manifest "$src\AndroidManifest.xml" `
    --min-sdk-version 24 --target-sdk-version 35 --version-code $VersionCode --version-name "$VersionCode.0" "$work\res.zip"

# 2) code -> classes.dex
$java = Get-ChildItem "$src\src" -Recurse -Filter *.java | ForEach-Object { $_.FullName }
& javac --release 11 -encoding UTF-8 -classpath $jar.FullName -d "$work\classes" $java
if ($LASTEXITCODE -ne 0) { throw "javac failed" }
$classes = Get-ChildItem "$work\classes" -Recurse -Filter *.class | ForEach-Object { $_.FullName }
& "$($bt.FullName)\d8.bat" --release --min-api 24 --lib $jar.FullName --output "$work\dex" $classes
if ($LASTEXITCODE -ne 0) { throw "d8 failed" }

# 3) add classes.dex to the apk
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::Open("$work\base.apk", "Update")
[System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, "$work\dex\classes.dex", "classes.dex") | Out-Null
$zip.Dispose()

# 4) align + sign (local key, created on first build; DroidBox reinstalls if the key changes)
Invoke-Tool "$($bt.FullName)\zipalign.exe" -f -p 4 "$work\base.apk" "$work\aligned.apk"
$ks = Join-Path $src "droidbox-ime.keystore"
if (-not (Test-Path $ks)) {
    & keytool -genkeypair -keystore $ks -alias droidbox -keyalg RSA -keysize 2048 -validity 10000 `
        -storepass droidbox -keypass droidbox -dname "CN=DroidBox Keyboard"
    if ($LASTEXITCODE -ne 0) { throw "keytool failed" }
}
Invoke-Tool "$($bt.FullName)\apksigner.bat" sign --ks $ks --ks-pass pass:droidbox --key-pass pass:droidbox --out $Out "$work\aligned.apk"
Remove-Item -Force "$Out.idsig" -ErrorAction SilentlyContinue
Write-Host "apk: $((Resolve-Path $Out).Path) ($((Get-Item $Out).Length) bytes)"
