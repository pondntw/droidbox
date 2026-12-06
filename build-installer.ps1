# Builds droidbox.exe, then the installer that embeds it:
#   dist\DroidBox-Setup-<version>.exe
#   powershell -ExecutionPolicy Bypass -File .\build-installer.ps1
Set-Location $PSScriptRoot
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $PSScriptRoot "target" }

cargo build --release -p droidbox
if ($LASTEXITCODE -ne 0) { throw "build droidbox failed" }

cargo build --release -p droidbox-setup
if ($LASTEXITCODE -ne 0) { throw "build installer failed" }

# installer = [setup stub][droidbox.exe]["DBXPAYLD"][u64 LE length of droidbox.exe]
$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
New-Item -ItemType Directory -Force dist | Out-Null
$out = Join-Path $PSScriptRoot "dist\DroidBox-Setup-$version.exe"
$stub = [IO.File]::ReadAllBytes((Join-Path $target "release\droidbox-setup.exe"))
$app = [IO.File]::ReadAllBytes((Join-Path $target "release\droidbox.exe"))
$fs = [IO.File]::Create($out)
$fs.Write($stub, 0, $stub.Length)
$fs.Write($app, 0, $app.Length)
$magic = [Text.Encoding]::ASCII.GetBytes("DBXPAYLD")
$fs.Write($magic, 0, 8)
$fs.Write([BitConverter]::GetBytes([UInt64]$app.Length), 0, 8)
$fs.Close()
Write-Host "installer: $out"
