#Requires -Version 5.1
<#
.SYNOPSIS
    Rimuove RoboTransfer: verbi di Esplora file, programma e (opzionalmente) dati.

.DESCRIPTION
    Elimina le chiavi registrate da install.ps1 sotto HKCU\Software\Classes,
    toglie l'eventuale avvio automatico (HKCU\...\Run, valore RoboTransfer),
    chiude icona di notifica e finestre di RoboTransfer, rimuove la cartella di
    installazione e, se non viene indicato -KeepData, anche
    %LOCALAPPDATA%\RoboTransfer (impostazioni, registri, dati temporanei).
    Non richiede privilegi di amministratore.

.PARAMETER InstallDir
    Cartella di installazione (predefinita: %LOCALAPPDATA%\Programs\RoboTransfer).

.PARAMETER KeepData
    Conserva %LOCALAPPDATA%\RoboTransfer (settings.json e registri delle operazioni).

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\uninstall.ps1
#>
[CmdletBinding()]
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\RoboTransfer'),
    [switch]$KeepData
)

$ErrorActionPreference = 'Stop'

function Write-Step([string]$Message) { Write-Host "==> $Message" -ForegroundColor Cyan }

$verbKeys = @(
    '*\shell\RoboTransfer.Copy',
    '*\shell\RoboTransfer.Cut',
    'Directory\shell\RoboTransfer.Copy',
    'Directory\shell\RoboTransfer.Cut',
    'Directory\shell\RoboTransfer.Paste',
    'Directory\Background\shell\RoboTransfer.Paste',
    'DesktopBackground\shell\RoboTransfer.Paste',
    'Drive\shell\RoboTransfer.Paste'
)

# --- 1. Verbi di Esplora file ----------------------------------------------
$hKCU = [Microsoft.Win32.Registry]::CurrentUser
$removed = 0
foreach ($k in $verbKeys) {
    $full = 'Software\Classes\' + $k
    try {
        $hKCU.DeleteSubKeyTree($full, $false)
        $removed++
    } catch {
        Write-Host "  Chiave non rimossa: HKCU\$full ($($_.Exception.Message))" -ForegroundColor DarkYellow
    }
}
Write-Step "Verbi rimossi: $removed su $($verbKeys.Count)."

# --- 2. Avvio automatico ----------------------------------------------------
$autostartValue = 'RoboTransfer'
try {
    $runKey = $hKCU.OpenSubKey('Software\Microsoft\Windows\CurrentVersion\Run', $true)
    if ($null -ne $runKey) {
        $hasRunValue = $false
        foreach ($name in $runKey.GetValueNames()) {
            if ($name -ieq $autostartValue) { $hasRunValue = $true }
        }
        if ($hasRunValue) {
            $runKey.DeleteValue($autostartValue, $false)
            Write-Step 'Rimosso l''avvio automatico di RoboTransfer.'
        } else {
            Write-Step 'Avvio automatico non presente.'
        }
        $runKey.Close()
    } else {
        Write-Step 'Avvio automatico non presente.'
    }
} catch {
    Write-Host "  Impossibile rimuovere l'avvio automatico: $($_.Exception.Message)" -ForegroundColor Yellow
}

# --- 3. Programma -----------------------------------------------------------
if ($InstallDir -and ($InstallDir -notmatch '^[A-Za-z]:\\?$') -and ($InstallDir -notmatch '^\\\\[^\\]+\\?$')) {
    $InstallDir = [IO.Path]::GetFullPath($InstallDir)
    $targetExe = Join-Path $InstallDir 'RoboTransfer.exe'
    Get-Process -Name 'RoboTransfer' -ErrorAction SilentlyContinue | ForEach-Object {
        try {
            if ($_.Path -and ($_.Path -ieq $targetExe)) {
                Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue
            }
        } catch { }
    }
    if (Test-Path -LiteralPath $InstallDir -PathType Container) {
        Start-Sleep -Milliseconds 300
        try {
            Remove-Item -LiteralPath $InstallDir -Recurse -Force
            Write-Step "Rimossa la cartella di installazione: $InstallDir"
        } catch {
            Write-Host "  Impossibile rimuovere $InstallDir : $($_.Exception.Message)" -ForegroundColor Yellow
            Write-Host '  Chiudi eventuali finestre di RoboTransfer ancora aperte e riprova.' -ForegroundColor Yellow
        }
    } else {
        Write-Step "Cartella di installazione gia assente: $InstallDir"
    }
} else {
    Write-Host "  Cartella di installazione non valida, ignorata: $InstallDir" -ForegroundColor Yellow
}

# --- 4. Dati utente ---------------------------------------------------------
$dataDir = Join-Path $env:LOCALAPPDATA 'RoboTransfer'
if ($KeepData) {
    Write-Step "Dati conservati (-KeepData): $dataDir"
} elseif (Test-Path -LiteralPath $dataDir -PathType Container) {
    try {
        Remove-Item -LiteralPath $dataDir -Recurse -Force
        Write-Step "Rimossi impostazioni e registri: $dataDir"
    } catch {
        Write-Host "  Impossibile rimuovere $dataDir : $($_.Exception.Message)" -ForegroundColor Yellow
    }
}

Write-Host ''
Write-Host 'RoboTransfer disinstallato.' -ForegroundColor Green
