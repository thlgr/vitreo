param(
    [string]$Fxc = 'C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\fxc.exe'
)

$ErrorActionPreference = 'Stop'
$directory = Split-Path -Parent $MyInvocation.MyCommand.Path
$source = Join-Path $directory 'quad.hlsl'
$vertex = Join-Path $directory 'quad_vs_10.0.26100.cso'
$pixel = Join-Path $directory 'quad_ps_10.0.26100.cso'

& $Fxc /nologo /T vs_5_0 /E vs_main /Fo $vertex $source
if ($LASTEXITCODE -ne 0) { throw "FXC vertex shader compilation failed: $LASTEXITCODE" }

& $Fxc /nologo /T ps_5_0 /E ps_main /Fo $pixel $source
if ($LASTEXITCODE -ne 0) { throw "FXC pixel shader compilation failed: $LASTEXITCODE" }

foreach ($name in 'picture', 'kernel') {
    & $Fxc /nologo /T ps_5_0 /E "ps_$name" /Fo (Join-Path $directory "${name}_ps_10.0.26100.cso") $source
    if ($LASTEXITCODE -ne 0) { throw "FXC $name shader compilation failed: $LASTEXITCODE" }
}
