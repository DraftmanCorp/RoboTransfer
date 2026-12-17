//! Impostazioni persistenti e percorsi dati dell'applicazione.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::i18n::Lang;

/// Comportamento della casella «Verifica checksum dopo la copia».
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChecksumMode {
    /// Sempre spuntata all'avvio di un trasferimento.
    AlwaysOn,
    /// Sempre vuota all'avvio di un trasferimento.
    AlwaysOff,
    /// Usa l'ultima scelta fatta dall'utente nella finestra di trasferimento.
    RememberLast,
}

impl Default for ChecksumMode {
    fn default() -> Self {
        ChecksumMode::AlwaysOn
    }
}

/// Lingua dell'interfaccia: automatica (lingua di Windows) oppure forzata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LanguageSetting {
    Auto,
    It,
    En,
}

impl Default for LanguageSetting {
    fn default() -> Self {
        LanguageSetting::Auto
    }
}

/// Impostazioni lette da `%LOCALAPPDATA%\RoboTransfer\settings.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Numero di thread Robocopy (`/MT:1..128`).
    pub threads: u32,
    /// Comportamento della casella di verifica checksum.
    pub checksum_mode: ChecksumMode,
    /// Ultima scelta fatta dall'utente nella casella checksum (per `RememberLast`).
    pub last_checksum_choice: Option<bool>,
    /// Chiude automaticamente la finestra di trasferimento al termine.
    pub auto_close_on_finish: bool,
    /// Riproduce un suono al termine del trasferimento.
    pub sound_enabled: bool,
    /// Nome del file `.wav` (in `%WINDIR%\Media`); `None` = predefinito di Windows.
    pub sound_file: Option<String>,
    /// Colore personalizzato di barra di avanzamento e grafico (`#RRGGBB`).
    /// `None` = colore predefinito del tema.
    pub accent_color: Option<String>,
    /// Lingua dell'interfaccia (`auto` = lingua di Windows).
    pub language: LanguageSetting,
    /// Tentativi di Robocopy su file bloccati (`/R`).
    pub retries: u32,
    /// Attesa tra i tentativi in secondi (`/W`).
    pub retry_wait_secs: u32,
    /// I/O non bufferizzato di Robocopy (`/J`), utile per file molto grandi.
    pub unbuffered_io: bool,
    /// Thread usati per la verifica BLAKE3 (0 = automatico).
    pub verify_threads: u32,
    /// Mostra nel grafico la linea della media mobile della velocità.
    pub speed_average: bool,
    /// Mostra nel popup la riga con i dischi e la qualità del trasferimento.
    pub disk_info: bool,
    /// Mostra l'icona nell'area di notifica (tray). Il processo resta comunque
    /// in esecuzione in background.
    pub show_tray_icon: bool,
    /// Controlla automaticamente gli aggiornamenti una volta al giorno.
    pub check_updates: bool,
    /// Secondi dall'epoca Unix dell'ultimo controllo aggiornamenti riuscito
    /// (0 = mai eseguito).
    pub last_update_check: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            threads: 16,
            checksum_mode: ChecksumMode::AlwaysOn,
            last_checksum_choice: Some(true),
            auto_close_on_finish: true,
            sound_enabled: true,
            sound_file: None,
            accent_color: None,
            language: LanguageSetting::Auto,
            retries: 2,
            retry_wait_secs: 2,
            unbuffered_io: true,
            verify_threads: 0,
            speed_average: false,
            disk_info: true,
            show_tray_icon: true,
            check_updates: true,
            last_update_check: 0,
        }
    }
}

impl Settings {
    pub fn sanitized(mut self) -> Self {
        self.threads = self.threads.clamp(1, 128);
        self.retries = self.retries.min(20);
        self.retry_wait_secs = self.retry_wait_secs.clamp(1, 60);
        self.verify_threads = self.verify_threads.min(64);
        self.accent_color = self
            .accent_color
            .as_deref()
            .and_then(parse_hex_color)
            .map(|(r, g, b)| format_hex_color(r, g, b));
        self.sound_file = self
            .sound_file
            .as_deref()
            .and_then(|name| crate::sound::sanitize_choice(Some(name)));
        self
    }

    /// Valore iniziale della casella checksum nella finestra grafica.
    pub fn checksum_for_gui(&self) -> bool {
        match self.checksum_mode {
            ChecksumMode::AlwaysOn => true,
            ChecksumMode::AlwaysOff => false,
            ChecksumMode::RememberLast => self.last_checksum_choice.unwrap_or(true),
        }
    }

    /// Valore predefinito per la riga di comando (dove non c'è una casella).
    pub fn checksum_default(&self) -> bool {
        self.checksum_for_gui()
    }

    /// Colore personalizzato come tripletta RGB, se valido.
    pub fn accent_rgb(&self) -> Option<(u8, u8, u8)> {
        self.accent_color.as_deref().and_then(parse_hex_color)
    }

    /// Lingua effettiva dell'interfaccia in base a `language`.
    pub fn resolved_language(&self) -> Lang {
        match self.language {
            LanguageSetting::Auto => Lang::detect_system(),
            LanguageSetting::It => Lang::It,
            LanguageSetting::En => Lang::En,
        }
    }

    pub fn load() -> Self {
        let path = settings_path();
        if let Some(settings) = Self::load_from(&path) {
            return settings;
        }
        let defaults = Settings::default();
        if !path.exists() {
            // Scrive il file di default per rendere evidenti le opzioni.
            let _ = defaults.save();
        }
        defaults
    }

    /// Legge le impostazioni da un file; `None` se manca o non è leggibile.
    pub fn load_from(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        serde_json::from_str::<Settings>(&text)
            .ok()
            .map(Settings::sanitized)
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_to(&settings_path())
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                crate::trf!(
                    "Impossibile creare {}: {e}",
                    "Cannot create {}: {e}",
                    parent.display()
                )
            })?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| {
            crate::trf!(
                "Impossibile serializzare le impostazioni: {e}",
                "Cannot serialize the settings: {e}"
            )
        })?;
        std::fs::write(path, json).map_err(|e| {
            crate::trf!(
                "Impossibile salvare {}: {e}",
                "Cannot save {}: {e}",
                path.display()
            )
        })
    }

    /// Ricorda l'ultima scelta della casella checksum, rileggendo il file per
    /// non sovrascrivere altre impostazioni modificate nel frattempo.
    pub fn remember_checksum_choice(value: bool) {
        let path = settings_path();
        let mut settings = Self::load_from(&path).unwrap_or_default();
        if settings.last_checksum_choice == Some(value) {
            return;
        }
        settings.last_checksum_choice = Some(value);
        let _ = settings.save_to(&path);
    }

    /// Registra la data/ora dell'ultimo controllo aggiornamenti riuscito,
    /// rileggendo il file per non sovrascrivere altre impostazioni.
    pub fn record_update_check(secs: u64) {
        let path = settings_path();
        let mut settings = Self::load_from(&path).unwrap_or_default();
        if settings.last_update_check == secs {
            return;
        }
        settings.last_update_check = secs;
        let _ = settings.save_to(&path);
    }
}

/// Converte `#RRGGBB` (o `RRGGBB`) in una tripletta RGB.
pub fn parse_hex_color(text: &str) -> Option<(u8, u8, u8)> {
    let hex = text.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some((r, g, b))
}

/// Formatta una tripletta RGB come `#RRGGBB`.
pub fn format_hex_color(r: u8, g: u8, b: u8) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// Cartella dati dell'utente: `%LOCALAPPDATA%\RoboTransfer`.
pub fn data_dir() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        PathBuf::from(local).join("RoboTransfer")
    } else {
        std::env::temp_dir().join("RoboTransfer")
    }
}

/// File delle impostazioni.
pub fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

/// Cartella dei log delle operazioni.
pub fn logs_dir() -> PathBuf {
    data_dir().join("logs")
}

/// Giorni di conservazione dei log delle operazioni.
pub const LOG_RETENTION_DAYS: u64 = 7;

/// Elimina le cartelle `run-*` più vecchie di `LOG_RETENTION_DAYS` giorni.
/// Restituisce il numero di cartelle rimosse. Gli errori vengono ignorati.
pub fn cleanup_expired_logs() -> usize {
    cleanup_old_logs_in(
        &logs_dir(),
        Duration::from_secs(LOG_RETENTION_DAYS * 24 * 60 * 60),
    )
}

/// Data dell'elemento più recente dentro una cartella di log (per non
/// cancellare trasferimenti ancora in corso). `None` se non si legge.
fn newest_mtime(dir: &Path) -> Option<SystemTime> {
    let mut newest: Option<SystemTime> = None;
    let mut any = false;
    let rd = std::fs::read_dir(dir).ok()?;
    for entry in rd.flatten() {
        let Ok(meta) = entry.metadata() else {
            return None;
        };
        any = true;
        if let Ok(m) = meta.modified() {
            if newest.map(|n| m > n).unwrap_or(true) {
                newest = Some(m);
            }
        }
    }
    if !any {
        return std::fs::metadata(dir).ok().and_then(|m| m.modified().ok());
    }
    newest
}

fn cleanup_old_logs_in(root: &Path, max_age: Duration) -> usize {
    let Ok(rd) = std::fs::read_dir(root) else {
        return 0;
    };
    let now = SystemTime::now();
    let mut removed = 0usize;
    for entry in rd.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("run-") || !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let path = entry.path();
        let Some(newest) = newest_mtime(&path) else {
            continue;
        };
        let expired = now
            .duration_since(newest)
            .map(|age| age > max_age)
            .unwrap_or(false);
        if expired && std::fs::remove_dir_all(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_file(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "robotransfer-test-settings-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("settings.json")
    }

    #[test]
    fn checksum_modes_choose_the_initial_value() {
        let mut s = Settings::default();
        s.checksum_mode = ChecksumMode::AlwaysOn;
        s.last_checksum_choice = Some(false);
        assert!(s.checksum_for_gui());

        s.checksum_mode = ChecksumMode::AlwaysOff;
        s.last_checksum_choice = Some(true);
        assert!(!s.checksum_for_gui());

        s.checksum_mode = ChecksumMode::RememberLast;
        s.last_checksum_choice = Some(false);
        assert!(!s.checksum_for_gui());
        s.last_checksum_choice = Some(true);
        assert!(s.checksum_for_gui());
        s.last_checksum_choice = None;
        assert!(s.checksum_for_gui());
    }

    #[test]
    fn parses_and_formats_hex_colors() {
        assert_eq!(parse_hex_color("#4CC2FF"), Some((0x4c, 0xc2, 0xff)));
        assert_eq!(parse_hex_color("ff8800"), Some((0xff, 0x88, 0x00)));
        assert_eq!(parse_hex_color("#GG0000"), None);
        assert_eq!(parse_hex_color("#12345"), None);
        assert_eq!(format_hex_color(0x4c, 0xc2, 0xff), "#4CC2FF");
    }

    #[test]
    fn saves_and_loads_json_roundtrip() {
        let path = temp_file("roundtrip");
        let mut s = Settings::default();
        s.threads = 8;
        s.checksum_mode = ChecksumMode::RememberLast;
        s.last_checksum_choice = Some(false);
        s.auto_close_on_finish = false;
        s.sound_enabled = false;
        s.sound_file = Some("chimes.wav".into());
        s.accent_color = Some("#ff8800".into());
        s.language = LanguageSetting::En;
        s.speed_average = false;
        s.disk_info = false;
        s.show_tray_icon = false;
        s.check_updates = false;
        s.last_update_check = 12345;
        s.save_to(&path).unwrap();

        let loaded = Settings::load_from(&path).unwrap();
        assert_eq!(loaded.threads, 8);
        assert_eq!(loaded.checksum_mode, ChecksumMode::RememberLast);
        assert_eq!(loaded.last_checksum_choice, Some(false));
        assert!(!loaded.auto_close_on_finish);
        assert!(!loaded.sound_enabled);
        assert_eq!(loaded.sound_file.as_deref(), Some("chimes.wav"));
        assert_eq!(loaded.accent_color.as_deref(), Some("#FF8800"));
        assert_eq!(loaded.language, LanguageSetting::En);
        assert!(!loaded.speed_average);
        assert!(!loaded.disk_info);
        assert!(!loaded.show_tray_icon);
        assert!(!loaded.check_updates);
        assert_eq!(loaded.last_update_check, 12345);
        assert!(!loaded.checksum_for_gui());

        // I valori fuori intervallo vengono corretti.
        let mut bad = loaded.clone();
        bad.threads = 0;
        bad.accent_color = Some("non-un-colore".into());
        bad.retry_wait_secs = 0;
        bad.sound_file = Some(r"..\evil.wav".into());
        let bad = bad.sanitized();
        assert_eq!(bad.threads, 1);
        assert_eq!(bad.accent_color, None);
        assert_eq!(bad.retry_wait_secs, 1);
        assert_eq!(bad.sound_file, None);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn old_logs_are_removed_and_recent_kept() {
        let dir = temp_file("logs").parent().unwrap().to_path_buf();
        let root = dir.join("logs");
        let old = root.join("run-20200101-000000-1");
        let recent = root.join("run-20990101-000000-2");
        let other = root.join("note");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&recent).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let old_file = old.join("report.txt");
        std::fs::write(&old_file, "old").unwrap();
        let past = SystemTime::now() - Duration::from_secs(8 * 24 * 60 * 60);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&old_file)
            .unwrap()
            .set_modified(past)
            .unwrap();
        std::fs::write(recent.join("report.txt"), "new").unwrap();

        let removed = cleanup_old_logs_in(&root, Duration::from_secs(7 * 24 * 60 * 60));
        assert_eq!(removed, 1);
        assert!(!old.exists());
        assert!(recent.exists());
        assert!(other.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_fields_use_defaults() {
        let path = temp_file("partial");
        std::fs::write(&path, r#"{"threads": 4}"#).unwrap();
        let loaded = Settings::load_from(&path).unwrap();
        assert_eq!(loaded.threads, 4);
        assert_eq!(loaded.checksum_mode, ChecksumMode::AlwaysOn);
        assert!(loaded.auto_close_on_finish);
        assert!(loaded.sound_enabled);
        assert_eq!(loaded.sound_file, None);
        assert!(loaded.unbuffered_io);
        assert_eq!(loaded.language, LanguageSetting::Auto);
        assert!(!loaded.speed_average);
        assert!(loaded.disk_info);
        assert!(loaded.show_tray_icon);
        assert!(loaded.check_updates);
        assert_eq!(loaded.last_update_check, 0);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
