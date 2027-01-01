# Builds the installer and a portable zip of the app and CLI in dist\.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location "$PSScriptRoot\.."
$version = bash packaging/version.sh
# No Visual C++ runtime needed on the user's machine.
$env:RUSTFLAGS = '-C target-feature=+crt-static'
cargo build --release --locked -p packet -p packet-cli
target\release\packet-cli.exe --help | Out-Null
New-Item -ItemType Directory -Force dist | Out-Null
Compress-Archive -Force target\release\packet.exe, target\release\packet-cli.exe "dist\Packet-$version-windows-x64-portable.zip"
$iscc = (Get-Command iscc -ErrorAction SilentlyContinue)?.Source ?? "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
& $iscc /Qp "/DVersion=$version" packaging\windows.iss
