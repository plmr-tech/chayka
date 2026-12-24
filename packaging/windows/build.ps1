# Builds the installer and the portable zip into dist\.
# Needs Rust with the MSVC toolchain and pnpm. Works in Windows PowerShell 5.1.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$root = (Resolve-Path "$PSScriptRoot\..\..").Path
Set-Location $root

$pins = @{}
Get-Content packaging\tor-bundle.txt | ForEach-Object { $k, $v = $_ -split ' '; $pins[$k] = $v }
$helper = 'vendor\windows\lyrebird.exe'
if (-not (Test-Path $helper) -or -not (Test-Path 'vendor\lyrebird.txt')) {
    New-Item -ItemType Directory -Force vendor\windows, vendor\tmp | Out-Null
    $name = "tor-expert-bundle-windows-x86_64-$($pins.version).tar.gz"
    Invoke-WebRequest -UseBasicParsing "https://dist.torproject.org/torbrowser/$($pins.version)/$name" -OutFile "vendor\$name"
    $hash = (Get-FileHash "vendor\$name" -Algorithm SHA256).Hash.ToLower()
    if ($hash -ne $pins.windows) { throw "Tor Expert Bundle has a wrong checksum: $hash" }
    & "$env:SystemRoot\System32\tar.exe" -xzf "vendor\$name" -C vendor\tmp
    if ($LASTEXITCODE) { throw 'cannot unpack Tor Expert Bundle' }
    Copy-Item vendor\tmp\tor\pluggable_transports\lyrebird.exe $helper
    Copy-Item vendor\tmp\docs\lyrebird.txt vendor\lyrebird.txt
}

# Keeps the name of the local user out of the program.
$env:CARGO_ENCODED_RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE\.cargo=cargo$([char]0x1f)--remap-path-prefix=$root=chayka"
$env:CFLAGS = "/d1trimfile:$env:USERPROFILE\"
Set-Location app
& pnpm dlx '@tauri-apps/cli@2.13.1' build --bundles nsis
if ($LASTEXITCODE) { throw 'build failed' }
Set-Location $root

$version = (Get-Content app\tauri.conf.json -Raw | ConvertFrom-Json).version
New-Item -ItemType Directory -Force dist | Out-Null
$setup = "Chayka-$version-windows-x64-setup.exe"
Copy-Item "target\release\bundle\nsis\Chayka_${version}_x64-setup.exe" "dist\$setup" -Force

$stage = "target\portable\Chayka"
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Force "$stage\chayka-data", "$stage\licenses" | Out-Null
Copy-Item target\release\chayka.exe "$stage\Chayka.exe"
Copy-Item $helper $stage
Copy-Item LICENSE "$stage\licenses\Chayka.txt"
Copy-Item vendor\lyrebird.txt, ui\fonts\OFL-*.txt "$stage\licenses"
Set-Content "$stage\chayka-data\README.txt" 'The profile is kept in this folder. Without it Chayka uses the user profile.' -Encoding ASCII
$zip = "Chayka-$version-windows-x64-portable.zip"
& "$env:SystemRoot\System32\tar.exe" -a -cf "dist\$zip" -C target\portable Chayka
if ($LASTEXITCODE) { throw 'cannot pack the portable zip' }

$sums = Get-ChildItem dist -File | Where-Object Name -ne 'SHA256SUMS' | ForEach-Object {
    "$((Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower())  $($_.Name)`n"
}
[IO.File]::WriteAllText("$root\dist\SHA256SUMS", -join $sums)
$sums
