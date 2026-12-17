//! Formattazione di numeri, dimensioni, velocità e durate secondo la lingua attiva
//! (separatori italiani o inglesi).

use crate::i18n::{Lang, lang};

pub fn fmt_bytes(bytes: f64) -> String {
    fmt_bytes_lang(bytes, lang())
}

pub fn fmt_bytes_lang(bytes: f64, language: Lang) -> String {
    const UNITS: [&str; 5] = ["byte", "KB", "MB", "GB", "TB"];
    let byte_word = match language {
        Lang::It => "byte",
        Lang::En => "bytes",
    };
    if !bytes.is_finite() || bytes <= 0.0 {
        return format!("0 {byte_word}");
    }
    if bytes < 1024.0 {
        return format!("{} {byte_word}", fmt_int_lang((bytes.round() as u64).max(1), language));
    }
    let mut value = bytes;
    let mut idx = 0usize;
    while value >= 1024.0 && idx < UNITS.len() - 1 {
        value /= 1024.0;
        idx += 1;
    }
    let num = if value < 10.0 {
        format!("{value:.1}")
    } else {
        format!("{value:.0}")
    };
    let num = match language {
        Lang::It => num.replace('.', ","),
        Lang::En => num,
    };
    format!("{} {}", num, UNITS[idx])
}

pub fn fmt_speed(bytes_per_sec: f64) -> String {
    if !bytes_per_sec.is_finite() || bytes_per_sec < 0.0 {
        return "0 B/s".into();
    }
    if bytes_per_sec < 1024.0 {
        return format!("{:.0} B/s", bytes_per_sec);
    }
    format!("{}/s", fmt_bytes(bytes_per_sec))
}

pub fn fmt_duration(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return "00:00".into();
    }
    let total = secs.round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Intero con separatore delle migliaia (italiano: 1.234.567, inglese: 1,234,567).
pub fn fmt_int(n: u64) -> String {
    fmt_int_lang(n, lang())
}

pub fn fmt_int_lang(n: u64, language: Lang) -> String {
    let digits = n.to_string();
    let sep = match language {
        Lang::It => '.',
        Lang::En => ',',
    };
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(sep);
        }
        out.push(ch);
    }
    out
}

/// Accorcia un percorso lungo mantenendo l'inizio e la parte finale.
pub fn ellipsize_middle(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars || max_chars < 8 {
        return text.to_string();
    }
    let keep_front = max_chars / 2 - 2;
    let keep_back = max_chars - keep_front - 1;
    let front: String = text.chars().take(keep_front).collect();
    let back: String = text.chars().skip(count - keep_back).collect();
    format!("{front}…{back}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_italian_style() {
        assert_eq!(fmt_bytes_lang(0.0, Lang::It), "0 byte");
        assert_eq!(fmt_bytes_lang(1536.0, Lang::It), "1,5 KB");
        assert_eq!(fmt_bytes_lang(15.0 * 1024.0 * 1024.0, Lang::It), "15 MB");
        assert_eq!(fmt_speed(52.3 * 1024.0 * 1024.0), "52 MB/s");
        assert_eq!(fmt_duration(75.4), "01:15");
        assert_eq!(fmt_duration(3725.0), "1:02:05");
        assert_eq!(fmt_int_lang(1234567, Lang::It), "1.234.567");
        assert_eq!(fmt_int_lang(999, Lang::It), "999");
        assert_eq!(ellipsize_middle("abcdefghijklmnopqrstuvwxyz", 10), "abc…uvwxyz");
        assert_eq!(ellipsize_middle("corto", 10), "corto");
    }

    #[test]
    fn formats_english_style() {
        assert_eq!(fmt_bytes_lang(0.0, Lang::En), "0 bytes");
        assert_eq!(fmt_bytes_lang(1536.0, Lang::En), "1.5 KB");
        assert_eq!(fmt_bytes_lang(15.0 * 1024.0 * 1024.0, Lang::En), "15 MB");
        assert_eq!(fmt_int_lang(1234567, Lang::En), "1,234,567");
        assert_eq!(fmt_int_lang(999, Lang::En), "999");
    }
}
