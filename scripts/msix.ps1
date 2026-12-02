# SPDX-License-Identifier: GPL-3.0-or-later
# Packs sursum.exe into an MSIX package for the Microsoft Store (ADR 0033) with the Windows SDK's
# makepri and makeappx. The package is unsigned: the Store signs what it publishes. CI signs a
# copy with a throwaway certificate to install it on the runner (.github/workflows/ci.yml).
#
# Usage (on Windows, after `just desktop-windows`; `just msix` passes these):
#   scripts/msix.ps1 -Exe <sursum.exe> -Version <a.b.c.0> -Out <file.msix>
# The version comes from scripts/msix-version.sh.
param(
    [Parameter(Mandatory)] [string] $Exe,
    [Parameter(Mandatory)] [string] $Version,
    [Parameter(Mandatory)] [string] $Out
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

if ($Version -notmatch '^[1-9]\d*\.\d+\.\d+\.0$') {
    throw "not a version the Store accepts (first part not 0, fourth part 0): $Version"
}

. (Join-Path $PSScriptRoot 'windows-sdk.ps1')

$source = Join-Path (Split-Path -Parent $PSScriptRoot) 'crates\sursum-desktop\msix'
$Out = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Out)
$work = Join-Path (Split-Path -Parent $Out) 'msix-layout'
$layout = Join-Path $work 'package'
if (Test-Path $work) { Remove-Item -Recurse -Force $work }
New-Item -ItemType Directory -Force $layout | Out-Null

# The package's files: the program, its logos and the manifest with the version in it.
Copy-Item -LiteralPath $Exe -Destination (Join-Path $layout 'sursum.exe')
Copy-Item -Recurse -LiteralPath (Join-Path $source 'Assets') -Destination (Join-Path $layout 'Assets')
$manifest = (Get-Content -Raw -Encoding utf8 (Join-Path $source 'AppxManifest.xml')).Replace('@VERSION@', $Version)
[System.IO.File]::WriteAllText((Join-Path $layout 'AppxManifest.xml'), $manifest, [System.Text.UTF8Encoding]::new($false))

# resources.pri lets Windows pick the logo of the right scale and size (scale-*, targetsize-*).
# Without the <packaging> element makepri writes one index for one package, not resource packs
# split by scale and language for a bundle.
$makepri = Find-SdkTool 'makepri.exe'
$priconfig = Join-Path $work 'priconfig.xml'
Invoke-Tool $makepri @('createconfig', '/cf', $priconfig, '/dq', 'lang-pl-PL', '/pv', '10.0.0', '/o')
[xml] $config = Get-Content -Raw $priconfig
$packaging = $config.SelectSingleNode('/resources/packaging')
if ($packaging) { [void] $packaging.ParentNode.RemoveChild($packaging) }
$config.Save($priconfig)
Invoke-Tool $makepri @('new', '/pr', $layout, '/cf', $priconfig, '/mn', (Join-Path $layout 'AppxManifest.xml'),
    '/of', (Join-Path $layout 'resources.pri'), '/o')

# makeappx checks the manifest against its schema and that every file it names is there.
$makeappx = Find-SdkTool 'makeappx.exe'
Invoke-Tool $makeappx @('pack', '/d', $layout, '/p', $Out, '/h', 'SHA256', '/o')
Write-Output "MSIX package $Version`: $Out"
