#Requires -Version 5.1
<#
.SYNOPSIS
    Compila il programma di installazione RoboTransfer (setup.exe) con Inno Setup.

.DESCRIPTION
    Usa installer\RoboTransfer.iss e i file gia compilati in dist\
    (RoboTransfer.exe, rt.exe). Crea dist\RoboTransfer-Setup-<versione>.exe.
    Inno Setup 6 deve essere installato (https://jrsoftware.org/isdl.php).

.PARAMETER SkipIfMissing
    Non fallisce se Inno Setup non e installato: stampa un avviso ed esce.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\build-setup.ps1
#>
[CmdletBinding()]
param(
    [switch]$SkipIfMissing
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)

function Find-Iscc {
    $cmd = Get-Command iscc -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $candidates = @(
        (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe')
    )
    foreach ($c in $candidates) {
        if ($c -and (Test-Path -LiteralPath $c -PathType Leaf)) { return $c }
    }
    return $null
}

$iscc = Find-Iscc
if (-not $iscc) {
    $msg = 'Inno Setup 6 non trovato. Installalo con: winget install --id JRSoftware.InnoSetup -e'
    if ($SkipIfMissing) {
        Write-Host $msg -ForegroundColor Yellow
        exit 0
    }
    Write-Host $msg -ForegroundColor Red
    exit 1
}

$cargoToml = Join-Path $root 'Cargo.toml'
$version = $null
foreach ($line in Get-Content -LiteralPath $cargoToml) {
    if ($line -match '^\s*version\s*=\s*"([^"]+)"') {
        $version = $Matches[1]
        break
    }
}
if (-not $version) { throw "Versione non trovata in $cargoToml" }
$parts = @($version.Split('.')) + @('0', '0', '0')
$version4 = ($parts[0..3]) -join '.'

foreach ($name in @('RoboTransfer.exe', 'rt.exe')) {
    $file = Join-Path $root "dist\$name"
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
        throw "File non trovato: $file. Esegui prima scripts\build.ps1"
    }
}

$iss = Join-Path $root 'installer\RoboTransfer.iss'
Write-Host "==> Setup RoboTransfer $version" -ForegroundColor Cyan
& $iscc "/DAppVersion=$version" "/DAppVersion4=$version4" $iss
if ($LASTEXITCODE -ne 0) { throw "Compilazione del setup fallita (codice $LASTEXITCODE)" }

$setup = Join-Path $root "dist\RoboTransfer-Setup-$version.exe"
if (-not (Test-Path -LiteralPath $setup -PathType Leaf)) {
    throw "Setup non trovato: $setup"
}
Write-Host "Pronto: $setup" -ForegroundColor Green
