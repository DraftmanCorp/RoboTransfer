#Requires -Version 5.1
<#
.SYNOPSIS
    Installa RoboTransfer per l'utente corrente e aggiunge i verbi a Esplora file.

.DESCRIPTION
    Copia RoboTransfer.exe e rt.exe in %LOCALAPPDATA%\Programs\RoboTransfer e
    registra, solo per l'utente corrente (HKCU\Software\Classes), i verbi:

      - "Copia con RoboTransfer" / "Taglia con RoboTransfer" su file e cartelle
        (scrivono gli elementi negli appunti come Ctrl+C / Ctrl+X di Esplora file)
      - "Incolla con RoboTransfer" sullo sfondo delle cartelle, sul desktop,
        sulle cartelle e sulle unita (legge gli appunti e apre la finestra di trasferimento)

    Non richiede privilegi di amministratore e non modifica impostazioni di sistema.

.PARAMETER SourceDir
    Cartella che contiene RoboTransfer.exe. Se omessa, viene cercata in ..\dist
    rispetto a questo script.

.PARAMETER InstallDir
    Cartella di installazione (predefinita: %LOCALAPPDATA%\Programs\RoboTransfer).

.PARAMETER NoContextMenu
    Copia solo i file senza registrare i verbi di Esplora file.

.PARAMETER NoTray
    Non avvia l'icona di RoboTransfer nell'area di notifica al termine dell'installazione.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\install.ps1
#>
[CmdletBinding()]
param(
    [string]$SourceDir,
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\RoboTransfer'),
    [switch]$NoContextMenu,
    [switch]$NoTray
)

$ErrorActionPreference = 'Stop'

function Write-Step([string]$Message) { Write-Host "==> $Message" -ForegroundColor Cyan }
function Fail([string]$Message) { Write-Host "ERRORE: $Message" -ForegroundColor Red; exit 1 }

# --- 1. Piattaforma ---------------------------------------------------------
if ([Environment]::OSVersion.Version.Major -lt 10) {
    Fail 'RoboTransfer richiede Windows 10 o Windows 11.'
}

# --- 2. File sorgente -------------------------------------------------------
if (-not $SourceDir) {
    $scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
    $candidates = @(
        (Join-Path $scriptDir '..\dist'),
        (Join-Path $scriptDir '..'),
        $scriptDir
    )
    foreach ($c in $candidates) {
        if (Test-Path -LiteralPath (Join-Path $c 'RoboTransfer.exe') -PathType Leaf) {
            $SourceDir = (Resolve-Path -LiteralPath $c).Path
            break
        }
    }
}
if (-not $SourceDir -or -not (Test-Path -LiteralPath (Join-Path $SourceDir 'RoboTransfer.exe') -PathType Leaf)) {
    Fail 'RoboTransfer.exe non trovato. Esegui prima scripts\build.ps1 oppure indica -SourceDir <cartella che contiene RoboTransfer.exe>.'
}
$SourceDir = (Resolve-Path -LiteralPath $SourceDir).Path
$sourceExe = Join-Path $SourceDir 'RoboTransfer.exe'
$sourceRt = Join-Path $SourceDir 'rt.exe'

if (-not $InstallDir -or ($InstallDir -match '^[A-Za-z]:\\?$') -or ($InstallDir -match '^\\\\[^\\]+\\?$')) {
    Fail "Cartella di installazione non valida: $InstallDir"
}
$InstallDir = [IO.Path]::GetFullPath($InstallDir)

Write-Step "Sorgente:    $SourceDir"
Write-Step "Destinazione: $InstallDir"

# --- 3. Copia i file --------------------------------------------------------
if (-not (Test-Path -LiteralPath $InstallDir -PathType Container)) {
    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
}
$targetExe = Join-Path $InstallDir 'RoboTransfer.exe'
$targetRt = Join-Path $InstallDir 'rt.exe'

# Ferma eventuali istanze avviate da questa cartella, per poter sovrascrivere l'exe.
Get-Process -Name 'RoboTransfer' -ErrorAction SilentlyContinue | ForEach-Object {
    try {
        if ($_.Path -and ($_.Path -ieq $targetExe)) {
            Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue
        }
    } catch { }
}

try {
    Copy-Item -LiteralPath $sourceExe -Destination $targetExe -Force
    if (Test-Path -LiteralPath $sourceRt -PathType Leaf) {
        Copy-Item -LiteralPath $sourceRt -Destination $targetRt -Force
    }
} catch {
    Fail "Copia dei file non riuscita: $($_.Exception.Message)"
}
Write-Step 'File copiati.'

# --- 4. Verbi di Esplora file (solo utente corrente: HKCU) ------------------
if ($NoContextMenu) {
    Write-Host 'Verbi di Esplora file non registrati (-NoContextMenu).' -ForegroundColor Yellow
} else {
    # Etichette dei verbi nella lingua dell'interfaccia di Windows (italiano o inglese).
    $uiLang = ''
    try { $uiLang = [System.Globalization.CultureInfo]::InstalledUICulture.TwoLetterISOLanguageName } catch { }
    if ($uiLang -ieq 'it') {
        $lblCopy = 'Copia con RoboTransfer'
        $lblCut = 'Taglia con RoboTransfer'
        $lblPaste = 'Incolla con RoboTransfer'
    } else {
        $lblCopy = 'Copy with RoboTransfer'
        $lblCut = 'Cut with RoboTransfer'
        $lblPaste = 'Paste with RoboTransfer'
    }
    $verbs = @(
        @{ Key = '*\shell\RoboTransfer.Copy';                    Label = $lblCopy;  Args = 'shell-copy "%1"'; Multi = 'Player' },
        @{ Key = '*\shell\RoboTransfer.Cut';                     Label = $lblCut;   Args = 'shell-cut "%1"';  Multi = 'Player' },
        @{ Key = 'Directory\shell\RoboTransfer.Copy';            Label = $lblCopy;  Args = 'shell-copy "%1"'; Multi = 'Player' },
        @{ Key = 'Directory\shell\RoboTransfer.Cut';             Label = $lblCut;   Args = 'shell-cut "%1"';  Multi = 'Player' },
        @{ Key = 'Directory\Background\shell\RoboTransfer.Paste'; Label = $lblPaste; Args = 'paste "%V"';     Multi = '' },
        @{ Key = 'Directory\shell\RoboTransfer.Paste';           Label = $lblPaste; Args = 'paste "%V"';      Multi = 'Single' },
        @{ Key = 'DesktopBackground\shell\RoboTransfer.Paste';   Label = $lblPaste; Args = 'paste "%V"';      Multi = '' },
        @{ Key = 'Drive\shell\RoboTransfer.Paste';               Label = $lblPaste; Args = 'paste "%V"';      Multi = 'Single' }
    )

    $hKCU = [Microsoft.Win32.Registry]::CurrentUser
    $iconValue = '"' + $targetExe + '",0'
    try {
        foreach ($v in $verbs) {
            $full = 'Software\Classes\' + $v.Key
            $key = $hKCU.CreateSubKey($full)
            if ($null -eq $key) { throw "chiave non creata: HKCU\$full" }
            $key.SetValue('MUIVerb', [string]$v.Label, [Microsoft.Win32.RegistryValueKind]::String)
            $key.SetValue('Icon', [string]$iconValue, [Microsoft.Win32.RegistryValueKind]::String)
            if ($v.Multi) {
                $key.SetValue('MultiSelectModel', [string]$v.Multi, [Microsoft.Win32.RegistryValueKind]::String)
            } else {
                $key.DeleteValue('MultiSelectModel', $false)
            }
            $cmd = $key.CreateSubKey('command')
            $cmd.SetValue('', [string]('"' + $targetExe + '" ' + $v.Args), [Microsoft.Win32.RegistryValueKind]::String)
            $cmd.Close()
            $key.Close()
        }
    } catch {
        Fail "Registrazione dei verbi non riuscita: $($_.Exception.Message)"
    }
    Write-Step "Registrati $($verbs.Count) verbi in HKCU\Software\Classes."
}

# --- 5. Icona nell'area di notifica ----------------------------------------
if ($NoTray) {
    Write-Host 'Icona di notifica non avviata (-NoTray).' -ForegroundColor Yellow
} else {
    try {
        Start-Process -FilePath $targetExe -ArgumentList 'tray' | Out-Null
        Write-Step 'Icona di RoboTransfer avviata nell''area di notifica.'
    } catch {
        Write-Host "  Impossibile avviare l'icona di notifica: $($_.Exception.Message)" -ForegroundColor Yellow
        Write-Host '  Puoi avviarla aprendo RoboTransfer dal menu Start o con RoboTransfer.exe settings.' -ForegroundColor Yellow
    }
}

# --- 6. Riepilogo -----------------------------------------------------------
Write-Host ''
Write-Host 'RoboTransfer installato per l''utente corrente.' -ForegroundColor Green
Write-Host "  Programma : $targetExe"
if (Test-Path -LiteralPath $targetRt -PathType Leaf) {
    Write-Host "  Console   : $targetRt  (es. rt.exe copy --dest D:\Backup C:\Foto)"
}
Write-Host ''
Write-Host 'Impostazioni: fai clic (o clic destro) sull''icona di RoboTransfer nell''area di notifica.'
Write-Host '  Da li puoi scegliere colore di barra e grafico, comportamento della casella'
Write-Host '  checksum, chiusura automatica della finestra e avvio automatico con Windows.'
Write-Host '  Per aprire le impostazioni senza icona: RoboTransfer.exe settings'
Write-Host ''
Write-Host 'Come si usa da Esplora file:'
Write-Host '  1. Seleziona i file o le cartelle e premi Ctrl+C (copia) o Ctrl+X (taglia).'
Write-Host '  2. Apri la cartella di destinazione, fai clic destro su uno spazio vuoto'
Write-Host '     e scegli "Incolla con RoboTransfer".'
Write-Host '  In alternativa, dal menu contestuale degli elementi: "Copia con RoboTransfer"'
Write-Host '  o "Taglia con RoboTransfer", poi "Incolla con RoboTransfer" nella destinazione.'
Write-Host ''
Write-Host 'Nota Windows 11: i verbi aggiunti da questo script compaiono nel menu classico'
Write-Host '(sotto "Mostra altre opzioni", oppure subito con Maiusc+F10).'
Write-Host 'Per rimuovere tutto: powershell -ExecutionPolicy Bypass -File scripts\uninstall.ps1'
