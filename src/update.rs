//! Controllo degli aggiornamenti tramite le release GitHub.
//!
//! La versione più recente viene letta dall'API pubblica di GitHub
//! (`/releases/latest`, campo `tag_name`) usando `curl.exe`, incluso in
//! Windows 10 e 11. Non servono librerie HTTP aggiuntive.

use std::os::windows::process::CommandExt;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::settings::Settings;
use crate::{tr, trf};

/// Pagina delle release mostrata all'utente.
pub const RELEASES_URL: &str = "https://github.com/DraftmanCorp/RoboTransfer/releases";
/// API che restituisce l'ultima release pubblicata.
pub const LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/DraftmanCorp/RoboTransfer/releases/latest";
/// Intervallo tra due controlli automatici (24 ore).
pub const CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Versione dell'eseguibile in uso.
pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Secondi passati dall'epoca Unix.
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Converte `0.1.5` (o `v0.1.5`) in componenti numeriche.
pub fn parse_version(text: &str) -> Option<Vec<u64>> {
    let s = text.trim().trim_start_matches(['v', 'V']);
    if s.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for part in s.split('.') {
        if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        parts.push(part.parse::<u64>().ok()?);
    }
    Some(parts)
}

/// Vero se `candidate` è più recente di `current` (confronto numerico).
pub fn is_newer(candidate: &str, current: &str) -> bool {
    let (Some(a), Some(b)) = (parse_version(candidate), parse_version(current)) else {
        return false;
    };
    let len = a.len().max(b.len());
    for i in 0..len {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return x > y;
        }
    }
    false
}

/// Estrae il numero di versione (`tag_name`, altrimenti `name`) dal JSON
/// della release GitHub.
pub fn parse_release_json(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let text = value
        .get("tag_name")
        .and_then(|v| v.as_str())
        .or_else(|| value.get("name").and_then(|v| v.as_str()))?
        .trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

/// Interroga GitHub e restituisce il numero di versione dell'ultima release.
pub fn fetch_latest_version() -> Result<String, String> {
    let output = Command::new("curl.exe")
        .args([
            "-fsSL",
            "--max-time",
            "10",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: RoboTransfer",
            LATEST_RELEASE_API,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| {
            trf!(
                "Impossibile avviare curl.exe: {e}",
                "Cannot start curl.exe: {e}"
            )
        })?;
    if !output.status.success() {
        return Err(trf!(
            "Controllo non riuscito (errore di rete o curl.exe non disponibile, codice {:?}).",
            "Update check failed (network error or curl.exe not available, code {:?}).",
            output.status.code()
        ));
    }
    let body = String::from_utf8_lossy(&output.stdout);
    parse_release_json(&body).ok_or_else(|| {
        tr!(
            "Risposta di GitHub non valida.",
            "Invalid response from GitHub."
        )
        .to_string()
    })
}

/// Vero se il controllo automatico è attivo e l'ultimo controllo è vecchio
/// di almeno 24 ore (oppure non è mai stato fatto).
pub fn auto_check_due(settings: &Settings) -> bool {
    if !settings.check_updates {
        return false;
    }
    settings.last_update_check == 0
        || now_secs().saturating_sub(settings.last_update_check) >= CHECK_INTERVAL_SECS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_versions() {
        assert_eq!(parse_version("0.1.5"), Some(vec![0, 1, 5]));
        assert_eq!(parse_version(" v1.2 "), Some(vec![1, 2]));
        assert_eq!(parse_version(""), None);
        assert_eq!(parse_version("1.x"), None);
    }

    #[test]
    fn compares_versions_numerically() {
        assert!(is_newer("0.1.6", "0.1.5"));
        assert!(is_newer("0.1.10", "0.1.9"));
        assert!(is_newer("0.2", "0.1.9"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(!is_newer("0.1.5", "0.1.5"));
        assert!(!is_newer("0.1.5.0", "0.1.5"));
        assert!(!is_newer("0.1.4", "0.1.5"));
        assert!(!is_newer("non-valida", "0.1.5"));
    }

    #[test]
    fn extracts_tag_from_release_json() {
        let body = r#"{"name":"0.1.6","tag_name":"0.1.6","assets":[]}"#;
        assert_eq!(parse_release_json(body).as_deref(), Some("0.1.6"));
        let only_name = r#"{"name":"0.1.7"}"#;
        assert_eq!(parse_release_json(only_name).as_deref(), Some("0.1.7"));
        assert_eq!(parse_release_json(r#"{"message":"Not Found"}"#), None);
        assert_eq!(parse_release_json("non json"), None);
    }
}
