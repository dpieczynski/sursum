# SPDX-License-Identifier: GPL-3.0-or-later
# Helpers for the scripts that use the Windows SDK's tools (msix.ps1, msix-smoke.ps1); dot-source
# this file. Works in Windows PowerShell 5.1 and in PowerShell 7.

# The newest installed Windows SDK's x64 tool of this name (makeappx.exe, makepri.exe,
# signtool.exe).
function Find-SdkTool([string] $Name) {
    $bin = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    $tool = Get-ChildItem -Path $bin -Filter $Name -Recurse -ErrorAction SilentlyContinue |
        Where-Object { $_.Directory.Name -eq 'x64' -and $_.Directory.Parent.Name -match '^10\.\d+\.\d+\.\d+$' } |
        Sort-Object { [version] $_.Directory.Parent.Name } -Descending |
        Select-Object -First 1
    if (-not $tool) { throw "$Name not found under $bin (install the Windows SDK)" }
    $tool.FullName
}

# Runs a tool and fails if it does.
function Invoke-Tool([string] $Tool, [string[]] $Arguments) {
    & $Tool @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$(Split-Path -Leaf $Tool) failed with exit code $LASTEXITCODE" }
}
