//! Internazionalizzazione: rileva la lingua dell'interfaccia di Windows e
//! fornisce le stringhe in italiano o in inglese (con ripiego sull'inglese).
//!
//! Le traduzioni sono inline con la macro [`crate::tr!`]:
//!
//! ```ignore
//! tr!("Completato", "Completed")
//! tr!("Copia di {} file…", "Copying {} files…", n)
//! ```
//!
//! La lingua attiva è globale per il processo (un trasferimento o una finestra
//! di impostazioni usano una sola lingua) e viene inizializzata all'avvio da
//! `main` in base a `settings.json` o alla lingua di Windows.

use std::sync::atomic::{AtomicU8, Ordering};

use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Lang {
    It = 0,
    En = 1,
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::It => "it",
            Lang::En => "en",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code.trim().to_ascii_lowercase().as_str() {
            "it" | "it-it" | "italian" | "italiano" => Some(Lang::It),
            "en" | "en-us" | "en-gb" | "english" | "inglese" => Some(Lang::En),
            _ => None,
        }
    }

    /// Converte un LCID (es. `0x0410` = italiano) nella lingua supportata.
    /// Tutte le lingue diverse dall'italiano usano l'inglese.
    pub fn from_lcid(lcid: u16) -> Self {
        let primary = lcid & 0x03ff;
        match primary {
            0x10 => Lang::It,
            _ => Lang::En,
        }
    }

    /// Lingua configurata nell'interfaccia di Windows per l'utente corrente.
    pub fn detect_system() -> Self {
        let lcid = unsafe { GetUserDefaultUILanguage() };
        Lang::from_lcid(lcid)
    }
}

/// Lingua attiva. Il valore 0 (italiano) è anche il predefinito dei test.
static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn lang() -> Lang {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Lang::En,
        _ => Lang::It,
    }
}

pub fn set_lang(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

/// Restituisce la stringa italiana o inglese in base alla lingua attiva.
pub fn pick(it: &'static str, en: &'static str) -> &'static str {
    match lang() {
        Lang::It => it,
        Lang::En => en,
    }
}

/// Traduzione con formattazione: `tr!("Ciao {}", "Hello {}", nome)`.
#[macro_export]
macro_rules! tr {
    ($it:literal, $en:literal $(,)?) => {
        $crate::i18n::pick($it, $en)
    };
    ($it:literal, $en:literal, $($arg:tt)+) => {{
        if $crate::i18n::lang() == $crate::i18n::Lang::It {
            format!($it, $($arg)+)
        } else {
            format!($en, $($arg)+)
        }
    }};
}

/// Traduzione con formattazione, anche con variabili catturate inline
/// (`trf!("Errore: {e}", "Error: {e}")`) oppure con argomenti posizionali
/// (`trf!("{} file", "{} files", n)`). Restituisce sempre una `String`.
#[macro_export]
macro_rules! trf {
    ($it:literal, $en:literal $(, $($arg:tt)+)?) => {{
        if $crate::i18n::lang() == $crate::i18n::Lang::It {
            format!($it $(, $($arg)+)?)
        } else {
            format!($en $(, $($arg)+)?)
        }
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_windows_languages() {
        assert_eq!(Lang::from_lcid(0x0410), Lang::It); // it-IT
        assert_eq!(Lang::from_lcid(0x0810), Lang::It); // de-CH? in realtà italiano (CH)
        assert_eq!(Lang::from_lcid(0x0409), Lang::En); // en-US
        assert_eq!(Lang::from_lcid(0x0809), Lang::En); // en-GB
        assert_eq!(Lang::from_lcid(0x0407), Lang::En); // de-DE -> ripiego inglese
        assert_eq!(Lang::from_lcid(0x040c), Lang::En); // fr-FR -> ripiego inglese
    }

    #[test]
    fn parses_language_codes() {
        assert_eq!(Lang::from_code("it"), Some(Lang::It));
        assert_eq!(Lang::from_code("EN-us"), Some(Lang::En));
        assert_eq!(Lang::from_code("fr"), None);
        assert_eq!(Lang::It.code(), "it");
        assert_eq!(Lang::En.code(), "en");
    }

    #[test]
    fn picks_strings_in_current_language() {
        assert_eq!(pick("Ciao", "Hello"), "Ciao");
        assert_eq!(tr!("Completato", "Completed"), "Completato");
        assert_eq!(tr!("{} file", "{} files", 3), "3 file");
    }
}
