//! Lettura incrementale dei log Unicode (UTF-16LE) prodotti da Robocopy.
//!
//! Il formato dei log di Robocopy è localizzato (es. "Nuovo file" in italiano,
//! "New File" in inglese), quindi il parser non dipende dai nomi dei verbi:
//! individua il primo token numerico (la dimensione in byte, grazie a `/BYTES`)
//! e considera il resto della riga come percorso completo (grazie a `/FP`).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub struct LogTail {
    path: PathBuf,
    file: Option<File>,
    position: u64,
    carry: Option<u8>,
    pending: String,
}

impl LogTail {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            file: None,
            position: 0,
            carry: None,
            pending: String::new(),
        }
    }

    fn try_open(&mut self) {
        if self.file.is_some() {
            return;
        }
        if let Ok(mut f) = File::open(&self.path) {
            if f.seek(SeekFrom::Start(self.position)).is_ok() {
                self.file = Some(f);
            }
        }
    }

    /// Legge i nuovi byte scritti nel frattempo e restituisce le righe complete.
    pub fn poll(&mut self) -> Vec<String> {
        self.try_open();
        let Some(file) = self.file.as_mut() else {
            return Vec::new();
        };
        let mut fresh = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => fresh.extend_from_slice(&buf[..n]),
                Err(_) => break,
            }
        }
        if fresh.is_empty() {
            return Vec::new();
        }
        self.position += fresh.len() as u64;

        let mut bytes = Vec::with_capacity(fresh.len() + 1);
        if let Some(b) = self.carry.take() {
            bytes.push(b);
        }
        bytes.extend_from_slice(&fresh);
        if bytes.len() % 2 == 1 {
            self.carry = bytes.pop();
        }
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        self.pending.push_str(&String::from_utf16_lossy(&units));
        self.take_lines()
    }

    /// Ultima riga ancora senza ritorno a capo.
    ///
    /// Robocopy scrive ogni voce del log come `\r\n<testo>`: finché non arriva la
    /// voce successiva l'ultima riga resta in sospeso, ma è già completa e va
    /// mostrata (è il file che si sta copiando in questo momento).
    pub fn pending_line(&self) -> Option<String> {
        let t = self
            .pending
            .trim_end_matches(['\r', '\n'])
            .trim_start_matches('\u{feff}')
            .trim();
        if t.is_empty() {
            None
        } else {
            Some(t.to_string())
        }
    }

    /// Svuota eventuali righe rimaste in sospeso (senza newline finale).
    pub fn finish(&mut self) -> Vec<String> {
        let mut lines = self.poll();
        let pending = std::mem::take(&mut self.pending);
        if !pending.trim().is_empty() {
            lines.push(self.clean_line(&pending));
        }
        lines
    }

    fn clean_line(&self, line: &str) -> String {
        line.trim_end_matches(['\r', '\n'])
            .trim_start_matches('\u{feff}')
            .to_string()
    }

    fn take_lines(&mut self) -> Vec<String> {
        let mut lines = Vec::new();
        while let Some(idx) = self.pending.find('\n') {
            let raw: String = self.pending.drain(..=idx).collect();
            lines.push(self.clean_line(&raw));
        }
        lines
    }
}

/// Estrae (dimensione, percorso) da una riga di file del log di Robocopy.
/// Restituisce `None` per righe di intestazione, cartelle, errori, ecc.
pub fn parse_file_line(line: &str) -> Option<(u64, PathBuf)> {
    for token in line.split_whitespace() {
        if !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit()) {
            let Ok(size) = token.parse::<u64>() else {
                continue;
            };
            let start = token.as_ptr() as usize - line.as_ptr() as usize + token.len();
            let rest = line.get(start..)?.trim_start();
            if rest.is_empty() {
                continue;
            }
            let path = PathBuf::from(rest);
            if path.is_absolute() {
                return Some((size, path));
            }
        }
    }
    None
}

/// Legge l'intero log e restituisce i percorsi di origine delle righe di file.
/// Include anche righe per file già identici o saltati, se presenti.
pub fn read_source_paths(log_path: &Path) -> Vec<PathBuf> {
    let Ok(bytes) = std::fs::read(log_path) else {
        return Vec::new();
    };
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let text = String::from_utf16_lossy(&units);
    text.lines()
        .filter_map(parse_file_line)
        .map(|(_, p)| p)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_localized_file_lines() {
        // Riga reale di Robocopy italiano con /BYTES /FP
        let it = "\t    Nuovo file\t\t3221225472\tC:\\Temp\\src\\grande.bin";
        let (size, path) = parse_file_line(it).unwrap();
        assert_eq!(size, 3_221_225_472);
        assert_eq!(path, PathBuf::from(r"C:\Temp\src\grande.bin"));

        let en = "  New File  \t       12345\tC:\\My Folder\\accento è.txt";
        let (size, path) = parse_file_line(en).unwrap();
        assert_eq!(size, 12345);
        assert_eq!(path, PathBuf::from(r"C:\My Folder\accento è.txt"));

        // righe non di file
        assert!(parse_file_line("").is_none());
        assert!(parse_file_line("\t    Nuova cartella\t\tC:\\Temp\\dst\\Sub").is_none());
        assert!(parse_file_line("   Byte totali : 12345").is_none());
    }

    #[test]
    fn reads_reallog_format_with_leading_crlf_and_pending_line() {
        // Robocopy /UNILOG scrive BOM, poi ogni voce come "\r\n<testo>" senza newline finale.
        let dir = std::env::temp_dir().join(format!(
            "robotransfer-test-logtail-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("robocopy.log");
        let enc = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect() };
        let line1 = "\t    Nuovo file\t\t100\tC:\\Src\\primo.bin";
        let line2 = "\t    Nuovo file\t\t200\tC:\\Src\\secondo.bin";

        let mut content = enc("\u{feff}\r\n");
        content.extend(enc(line1));
        std::fs::write(&log, &content).unwrap();

        let mut tail = LogTail::new(&log);
        let lines = tail.poll();
        // La prima riga (vuota, solo BOM) è terminata; la seconda è in sospeso ma completa.
        assert_eq!(lines.len(), 1);
        assert!(parse_file_line(&lines[0]).is_none());
        let pending = tail.pending_line().unwrap();
        let (size, path) = parse_file_line(&pending).unwrap();
        assert_eq!(size, 100);
        assert_eq!(path, PathBuf::from(r"C:\Src\primo.bin"));

        // Arriva la voce successiva: la prima viene emessa, la seconda resta in sospeso.
        let mut f = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
        use std::io::Write;
        f.write_all(&enc("\r\n")).unwrap();
        f.write_all(&enc(line2)).unwrap();
        f.flush().unwrap();
        let lines = tail.poll();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("primo.bin"));
        let pending = tail.pending_line().unwrap();
        let (size, path) = parse_file_line(&pending).unwrap();
        assert_eq!(size, 200);
        assert_eq!(path, PathBuf::from(r"C:\Src\secondo.bin"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
