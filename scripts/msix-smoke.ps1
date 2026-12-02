# SPDX-License-Identifier: GPL-3.0-or-later
# Smoke test of the MSIX package (ADR 0033) on a Windows CI runner: signs a copy with a throwaway
# certificate, installs it, starts the program the way Start does and waits until the remote in
# its window has connected to the server. That shows what the Store's package will do on a PC:
#   - the WebView2 window of a packaged full-trust program reaches the server on 127.0.0.1
#     without a loopback exemption;
#   - the library is written to the real %USERPROFILE%\Sursum, not into the package.
# It reads the program's log, never the screen. Changes the machine (a trusted certificate, an
# installed package, a user environment variable): for throwaway CI runners only.
#
# Usage (Windows PowerShell 5.1, which has the Appx module): scripts/msix-smoke.ps1 -Package <file.msix>
param(
    [Parameter(Mandatory)] [string] $Package
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
. (Join-Path $PSScriptRoot 'windows-sdk.ps1')

$manifest = [xml] (Get-Content -Raw (Join-Path $PSScriptRoot '..\crates\sursum-desktop\msix\AppxManifest.xml'))
$identity = $manifest.Package.Identity
$Package = (Resolve-Path -LiteralPath $Package).Path

# A code-signing certificate whose subject is the manifest's publisher, trusted for packages.
$cert = New-SelfSignedCertificate -Type Custom -KeyUsage DigitalSignature -CertStoreLocation 'Cert:\CurrentUser\My' `
    -TextExtension @('2.5.29.37={text}1.3.6.1.5.5.7.3.3', '2.5.29.19={text}') `
    -Subject $identity.Publisher -FriendlyName 'sursum CI MSIX test'
$cer = Join-Path $env:TEMP 'sursum-msix-test.cer'
Export-Certificate -Cert $cert -FilePath $cer | Out-Null
Import-Certificate -FilePath $cer -CertStoreLocation 'Cert:\LocalMachine\TrustedPeople' | Out-Null
$signed = Join-Path (Split-Path -Parent $Package) 'sursum-test-signed.msix'
Copy-Item -LiteralPath $Package -Destination $signed -Force
Invoke-Tool (Find-SdkTool 'signtool.exe') @('sign', '/fd', 'SHA256', '/sha1', $cert.Thumbprint, '/s', 'My', $signed)

Add-AppxPackage -Path $signed
$installed = Get-AppxPackage -Name $identity.Name
Write-Output "installed $($installed.PackageFullName)"

# The package's process gets its environment from the user's, not from this shell.
[Environment]::SetEnvironmentVariable('RUST_LOG', 'info,sursum_server::ws=debug', 'User')
$library = Join-Path $env:USERPROFILE 'Sursum'
if (Test-Path $library) { Remove-Item -Recurse -Force $library }
$log = Join-Path $library 'sursum.log'
try {
    Start-Process "shell:AppsFolder\$($installed.PackageFamilyName)!Sursum"
    $connected = $false
    for ($i = 0; $i -lt 60 -and -not $connected; $i++) {
        Start-Sleep -Seconds 1
        $connected = (Test-Path $log) -and (Select-String -Path $log -Pattern 'client connected.*role=Remote' -Quiet)
    }
} finally {
    Get-Process -Name sursum -ErrorAction SilentlyContinue | Stop-Process -Force
    [Environment]::SetEnvironmentVariable('RUST_LOG', $null, 'User')
}

if (Test-Path $log) {
    Get-Content $log
} else {
    $redirected = Join-Path $env:LOCALAPPDATA "Packages\$($installed.PackageFamilyName)"
    Write-Output "no log in $library; files in the package's own folder:"
    Get-ChildItem -Recurse -ErrorAction SilentlyContinue $redirected | Select-Object -ExpandProperty FullName
    throw 'the packaged program wrote no log to %USERPROFILE%\Sursum'
}
if (-not $connected) { throw 'the remote in the packaged program did not connect' }
Write-Output 'MSIX smoke test passed: the packaged program wrote to %USERPROFILE%\Sursum and its remote connected over loopback'
