#Requires -Version 5.1
<#
.SYNOPSIS
    Compila RoboTransfer (release), esegue i test e aggiorna dist\.

.DESCRIPTION
    Esegue i test della libreria, compila RoboTransfer.exe e rt.exe in
    modalita release e li copia in dist\. Usa l'icona assets\robotransfer.ico.
    Richiede Rust (https://rustup.rs) e gli strumenti di compilazione MSVC.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\build.ps1
#>
[CmdletBinding()]
param(
    [switch]$SkipTests,
    [switch]$NoSetup
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Push-Location -LiteralPath $root
try {
    $cargoCmd = Get-Command cargo -ErrorAction SilentlyContinue
    if ($cargoCmd) {
        $cargoExe = $cargoCmd.Source
    } else {
        $candidate = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            $cargoExe = $candidate
        } else {
            throw 'cargo non trovato: installa Rust da https://rustup.rs'
        }
    }

    if (-not $SkipTests) {
        Write-Host '==> Test' -ForegroundColor Cyan
        & $cargoExe test --lib
        if ($LASTEXITCODE -ne 0) { throw "Test falliti (codice $LASTEXITCODE)" }
    }

    Write-Host '==> Build release' -ForegroundColor Cyan
    & $cargoExe build --release --bins
    if ($LASTEXITCODE -ne 0) { throw "Build fallita (codice $LASTEXITCODE)" }

    $targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }
    $dist = Join-Path $root 'dist'
    New-Item -ItemType Directory -Path $dist -Force | Out-Null
    foreach ($name in @('RoboTransfer.exe', 'rt.exe')) {
        $src = Join-Path $targetDir "release\$name"
        if (-not (Test-Path -LiteralPath $src -PathType Leaf)) { throw "File non trovato: $src" }
        Copy-Item -LiteralPath $src -Destination (Join-Path $dist $name) -Force
    }

    if (-not $NoSetup) {
        Write-Host '==> Setup' -ForegroundColor Cyan
        & (Join-Path $root 'scripts\build-setup.ps1') -SkipIfMissing
    }

    Write-Host ''
    Write-Host "Pronto: $dist" -ForegroundColor Green
    Get-ChildItem -LiteralPath $dist | ForEach-Object {
        Write-Host ("  {0}  {1:N2} MB" -f $_.Name, ($_.Length / 1MB))
    }
    Write-Host 'Per installare: esegui dist\RoboTransfer-Setup-*.exe oppure scripts\install.ps1'
} finally {
    Pop-Location
}
