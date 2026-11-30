# Runs against the installed native DLLs on an interactive Windows desktop.
# Zig supplies the historical Direct3D 8 headers as well as the Windows import libraries.
[CmdletBinding()]
param([string] $Zig = 'zig', [string] $OutputDirectory = (Join-Path $env:TEMP 'ringdx-references'))

$ErrorActionPreference = 'Stop'
$compiler = (Get-Command $Zig -ErrorAction Stop).Source
New-Item -Path $OutputDirectory -ItemType Directory -Force | Out-Null
$fixtures = [ordered]@{
    d3d8   = @('-luser32')
    d3d9   = @('-ld3d9', '-luser32')
    d3d9ex = @('-ld3d9', '-ldxguid', '-luser32')
}

$failed = @()
foreach ($name in $fixtures.Keys) {
    $source = Join-Path $PSScriptRoot "${name}_reference.c"
    $exe = Join-Path $OutputDirectory "${name}_reference.exe"
    $libraries = $fixtures[$name]
    & $compiler cc -O2 $source -o $exe @libraries
    if ($LASTEXITCODE -ne 0) {
        $failed += "$name build ($LASTEXITCODE)"
        continue
    }
    & $exe
    if ($LASTEXITCODE -ne 0) {
        $failed += "$name run ($LASTEXITCODE)"
    }
}
if ($failed.Count) {
    throw ("Failed native references: " + ($failed -join ', '))
}
