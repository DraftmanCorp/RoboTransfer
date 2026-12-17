//! Dischi fisici coinvolti in un trasferimento: modello, lettera di unità,
//! occupazione misurata e valutazione della qualità del trasferimento.
//!
//! Su Windows le informazioni arrivano da `DeviceIoControl`:
//! - `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` per il numero del disco fisico;
//! - `IOCTL_STORAGE_QUERY_PROPERTY` per il modello del disco;
//! - `IOCTL_DISK_PERFORMANCE` per i tempi di lettura/scrittura del disco.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
    OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    DISK_PERFORMANCE, IOCTL_DISK_PERFORMANCE, IOCTL_STORAGE_QUERY_PROPERTY,
    STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_QUERY, VOLUME_DISK_EXTENTS,
};

use crate::format::fmt_speed;
use crate::{tr, trf};

const GENERIC_READ: u32 = 0x8000_0000;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
const SAMPLE_INTERVAL: Duration = Duration::from_millis(400);

/// Dati mostrati nella riga dischi del popup.
#[derive(Clone, Debug, Default)]
pub struct DiskSnapshot {
    /// Etichetta breve dell'origine, es. `D: Samsung SSD 860 QVO 2TB`.
    pub source_label: String,
    /// Etichetta breve della destinazione, es. `F: CT2000BX500SSD1`.
    pub dest_label: String,
    /// Modello della destinazione (senza lettera), per i testi estesi.
    pub dest_model: String,
    /// Modello dell'origine (senza lettera), per i testi estesi.
    pub source_model: String,
    /// Occupazione del disco di origine (0–100+).
    pub source_busy: Option<f32>,
    /// Occupazione del disco di destinazione (0–100+).
    pub dest_busy: Option<f32>,
    /// Origine e destinazione sono sullo stesso disco fisico.
    pub same_disk: bool,
}

impl DiskSnapshot {
    pub fn has_labels(&self) -> bool {
        !self.source_label.is_empty() || !self.dest_label.is_empty()
    }
}

/// Valutazione della qualità del trasferimento in base ai due dischi.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Excellent,
    Fair,
    Limited,
}

impl Quality {
    pub fn label(self) -> &'static str {
        match self {
            Quality::Excellent => tr!("Ottimo", "Excellent"),
            Quality::Fair => tr!("Migliorabile", "Fair"),
            Quality::Limited => tr!("Limitato", "Limited"),
        }
    }
}

/// Valutazione pronta per l'interfaccia.
#[derive(Clone, Debug)]
pub struct QualityReport {
    pub quality: Quality,
    pub detail: String,
}

// ---------------------------------------------------------------------------
// Monitoraggio
// ---------------------------------------------------------------------------

/// Thread che campiona l'occupazione dei due dischi.
pub struct DiskMonitor {
    shared: Arc<Mutex<DiskSnapshot>>,
    stop: Arc<AtomicBool>,
}

impl DiskMonitor {
    /// Avvia il monitoraggio per la prima origine e la destinazione indicate.
    pub fn spawn(source: Option<&Path>, dest: &Path) -> Self {
        let mut snapshot = DiskSnapshot::default();
        let src_letter = source.and_then(drive_letter);
        let dst_letter = drive_letter(dest);

        let src_disk = src_letter.and_then(disk_number);
        let dst_disk = dst_letter.and_then(disk_number);

        let src_model = src_disk.and_then(disk_model);
        let dst_model = dst_disk.and_then(disk_model);

        snapshot.source_label = drive_label(src_letter, src_model.as_deref());
        snapshot.dest_label = drive_label(dst_letter, dst_model.as_deref());
        snapshot.source_model = src_model.unwrap_or_default();
        snapshot.dest_model = dst_model.unwrap_or_default();
        snapshot.same_disk = src_disk.is_some() && src_disk == dst_disk;

        let shared = Arc::new(Mutex::new(snapshot));
        let stop = Arc::new(AtomicBool::new(false));

        // Senza numeri di disco (es. percorsi di rete) non serve campionare.
        if src_disk.is_none() && dst_disk.is_none() {
            return Self { shared, stop };
        }

        let thread_shared = shared.clone();
        let thread_stop = stop.clone();
        std::thread::Builder::new()
            .name("robotransfer-disks".into())
            .spawn(move || {
                let mut src_prev = src_disk.and_then(read_perf);
                let mut dst_prev = dst_disk.and_then(read_perf);
                let mut src_smooth: Option<f32> = None;
                let mut dst_smooth: Option<f32> = None;
                while !thread_stop.load(Ordering::Relaxed) {
                    std::thread::sleep(SAMPLE_INTERVAL);
                    if thread_stop.load(Ordering::Relaxed) {
                        break;
                    }
                    if let Some(disk) = src_disk {
                        if let Some(cur) = read_perf(disk) {
                            if snapshot_is_same_disk(&thread_shared) {
                                // Stesso disco: il campionamento della destinazione basta.
                            } else if let Some(prev) = src_prev {
                                src_smooth = Some(smooth(src_smooth, busy_percent(&prev, &cur)));
                            }
                            src_prev = Some(cur);
                        }
                    }
                    if let Some(disk) = dst_disk {
                        if let Some(cur) = read_perf(disk) {
                            if let Some(prev) = dst_prev {
                                dst_smooth = Some(smooth(dst_smooth, busy_percent(&prev, &cur)));
                            }
                            dst_prev = Some(cur);
                        }
                    }
                    if let Ok(mut s) = thread_shared.lock() {
                        if s.same_disk {
                            let v = dst_smooth.or(src_smooth);
                            s.source_busy = v;
                            s.dest_busy = v;
                        } else {
                            s.source_busy = src_smooth;
                            s.dest_busy = dst_smooth;
                        }
                    }
                }
            })
            .ok();

        Self { shared, stop }
    }

    pub fn snapshot(&self) -> DiskSnapshot {
        self.shared
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default()
    }
}

impl Drop for DiskMonitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn snapshot_is_same_disk(shared: &Arc<Mutex<DiskSnapshot>>) -> bool {
    shared.lock().map(|s| s.same_disk).unwrap_or(false)
}

fn smooth(prev: Option<f32>, next: f32) -> f32 {
    match prev {
        Some(p) => p * 0.6 + next * 0.4,
        None => next,
    }
}

// ---------------------------------------------------------------------------
// API di Windows
// ---------------------------------------------------------------------------

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn open_device(name: &str) -> Option<HANDLE> {
    let path = wide(name);
    for access in [0u32, GENERIC_READ] {
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        if handle != INVALID_HANDLE_VALUE && !handle.is_null() {
            return Some(handle);
        }
    }
    None
}

/// Lettera di unità maiuscola all'inizio di un percorso (`D:\...` → `D`).
fn drive_letter(path: &Path) -> Option<char> {
    let s = path.to_string_lossy();
    let b = s.as_bytes();
    if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        Some(b[0].to_ascii_uppercase() as char)
    } else {
        None
    }
}

fn drive_label(letter: Option<char>, model: Option<&str>) -> String {
    match (letter, model) {
        (Some(l), Some(m)) if !m.is_empty() => format!("{l}: {m}"),
        (Some(l), _) => format!("{l}:"),
        (None, Some(m)) if !m.is_empty() => m.to_string(),
        (None, _) => String::new(),
    }
}

fn disk_number(letter: char) -> Option<u32> {
    let handle = open_device(&format!(r"\\.\{}:", letter))?;
    let mut buffer = [0u64; 128]; // 1024 byte, allineati a 8 byte
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
            std::ptr::null(),
            0,
            buffer.as_mut_ptr() as *mut core::ffi::c_void,
            (buffer.len() * std::mem::size_of::<u64>()) as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    unsafe { CloseHandle(handle) };
    if ok == 0 {
        return None;
    }
    let extents = unsafe { std::ptr::read_unaligned(buffer.as_ptr() as *const VOLUME_DISK_EXTENTS) };
    if extents.NumberOfDiskExtents == 0 {
        return None;
    }
    Some(extents.Extents[0].DiskNumber)
}

fn disk_model(disk: u32) -> Option<String> {
    let handle = open_device(&format!(r"\\.\PhysicalDrive{disk}"))?;
    let mut query = STORAGE_PROPERTY_QUERY::default();
    query.PropertyId = 0; // StorageDeviceProperty
    query.QueryType = 0; // PropertyStandardQuery
    let mut buffer = [0u8; 1024];
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            &query as *const STORAGE_PROPERTY_QUERY as *const core::ffi::c_void,
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            buffer.as_mut_ptr() as *mut core::ffi::c_void,
            buffer.len() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    unsafe { CloseHandle(handle) };
    if ok == 0 {
        return None;
    }
    let desc = unsafe { std::ptr::read_unaligned(buffer.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR) };
    let read_str = |offset: u32| -> String {
        let start = offset as usize;
        if offset == 0 || start >= buffer.len() {
            return String::new();
        }
        let end = buffer[start..]
            .iter()
            .position(|&b| b == 0)
            .map(|n| start + n)
            .unwrap_or(buffer.len());
        String::from_utf8_lossy(&buffer[start..end]).trim().to_string()
    };
    let product = read_str(desc.ProductIdOffset);
    let vendor = read_str(desc.VendorIdOffset);
    let vendor_clean = vendor.trim();
    let model = if product.is_empty() {
        vendor_clean.to_string()
    } else if vendor_clean.is_empty() || vendor_clean.eq_ignore_ascii_case("ATA") {
        product
    } else {
        format!("{vendor_clean} {product}")
    };
    let model = model.split_whitespace().collect::<Vec<_>>().join(" ");
    (!model.is_empty()).then_some(model)
}

#[derive(Clone, Copy)]
struct Perf {
    read_time: i64,
    write_time: i64,
    query_time: i64,
}

fn read_perf(disk: u32) -> Option<Perf> {
    let handle = open_device(&format!(r"\\.\PhysicalDrive{disk}"))?;
    let mut perf = DISK_PERFORMANCE::default();
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_DISK_PERFORMANCE,
            std::ptr::null(),
            0,
            &mut perf as *mut DISK_PERFORMANCE as *mut core::ffi::c_void,
            std::mem::size_of::<DISK_PERFORMANCE>() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    unsafe { CloseHandle(handle) };
    (ok != 0).then_some(Perf {
        read_time: perf.ReadTime,
        write_time: perf.WriteTime,
        query_time: perf.QueryTime,
    })
}

fn busy_percent(prev: &Perf, cur: &Perf) -> f32 {
    let elapsed = cur.query_time - prev.query_time;
    if elapsed <= 0 {
        return 0.0;
    }
    let busy = (cur.read_time - prev.read_time) + (cur.write_time - prev.write_time);
    ((busy as f64 / elapsed as f64) * 100.0).clamp(0.0, 150.0) as f32
}

// ---------------------------------------------------------------------------
// Valutazione
// ---------------------------------------------------------------------------

/// Media della velocità (byte/s) sugli ultimi `window_secs` secondi di campioni.
pub fn recent_average_bps(samples: &[(f64, f64)], window_secs: f64) -> Option<f64> {
    let (last_t, _) = *samples.last()?;
    let first_t = samples.first()?.0;
    if last_t - first_t < 2.0 {
        return None;
    }
    let min_t = last_t - window_secs;
    let mut sum = 0.0;
    let mut count = 0usize;
    for &(t, bps) in samples.iter().rev() {
        if t < min_t {
            break;
        }
        sum += bps.max(0.0);
        count += 1;
    }
    (count > 0).then(|| sum / count as f64)
}

/// Valuta la qualità del trasferimento in base all'occupazione dei dischi e
/// alla velocità media recente.
pub fn evaluate(snap: &DiskSnapshot, avg_bps: f64, verify_enabled: bool) -> QualityReport {
    let avg = fmt_speed(avg_bps);
    let src_pct = snap.source_busy.map(|b| b.round().clamp(0.0, 100.0) as u32);
    let dst_pct = snap.dest_busy.map(|b| b.round().clamp(0.0, 100.0) as u32);
    let dest_name = display_name(&snap.dest_label, &snap.dest_model);
    let src_name = display_name(&snap.source_label, &snap.source_model);
    let safe = if verify_enabled {
        tr!(
            "Il trasferimento resta comunque sicuro: la verifica BLAKE3 controlla i file copiati.",
            "The transfer is safe anyway: BLAKE3 verification checks the copied files."
        )
    } else {
        tr!(
            "Il trasferimento resta comunque sicuro: Robocopy controlla ogni copia.",
            "The transfer is safe anyway: Robocopy checks every copy."
        )
    };

    // Stesso disco per origine e destinazione.
    if snap.same_disk {
        let busy = snap.dest_busy.or(snap.source_busy);
        let Some(busy) = busy else {
            return QualityReport {
                quality: Quality::Fair,
                detail: trf!(
                    "Origine e destinazione sono sullo stesso disco ({}). La velocità media è {avg}: la valutazione è indicativa. {safe}",
                    "Source and destination are on the same disk ({}). The average speed is {avg}: the rating is approximate. {safe}",
                    dest_name
                ),
            };
        };
        let pct = busy.round().clamp(0.0, 100.0) as u32;
        let avg_mb = avg_bps / (1024.0 * 1024.0);
        let quality = if avg_mb >= 250.0 {
            Quality::Excellent
        } else if avg_mb >= 120.0 {
            Quality::Fair
        } else {
            Quality::Limited
        };
        let detail = match quality {
            Quality::Excellent => trf!(
                "Origine e destinazione sono sullo stesso disco ({}), occupato al {pct}%. La velocità media è {avg}: il trasferimento sfrutta bene il disco. {safe}",
                "Source and destination are on the same disk ({}), {pct}% busy. The average speed is {avg}: the transfer uses the disk well. {safe}",
                dest_name
            ),
            Quality::Fair => trf!(
                "Origine e destinazione sono sullo stesso disco ({}), occupato al {pct}%: lettura e scrittura competono sullo stesso dispositivo. La velocità media è {avg}. Il trasferimento è vicino al limite; con due dischi diversi potrebbe essere più rapido. {safe}",
                "Source and destination are on the same disk ({}), {pct}% busy: reading and writing compete on the same device. The average speed is {avg}. The transfer is near the limit; with two different disks it could be faster. {safe}",
                dest_name
            ),
            Quality::Limited => trf!(
                "Origine e destinazione sono sullo stesso disco ({}), occupato al {pct}%: è lui a limitare il trasferimento, con una velocità media di {avg}. Il limite è fisico, per esempio scrittura sostenuta del disco o cache piena. Con due dischi diversi le prestazioni sarebbero indicativamente migliori. {safe}",
                "Source and destination are on the same disk ({}), {pct}% busy: it is the bottleneck, with an average speed of {avg}. The limit is physical, for example sustained disk write speed or a full cache. With two different disks, performance would likely be better. {safe}",
                dest_name
            ),
        };
        return QualityReport { quality, detail };
    }

    let src_busy = snap.source_busy;
    let dst_busy = snap.dest_busy;
    let avg_mb = avg_bps / (1024.0 * 1024.0);

    // Dati di occupazione non disponibili: valutazione indicativa dalla velocità.
    if src_busy.is_none() || dst_busy.is_none() {
        let (quality, detail) = if avg_mb >= 250.0 {
            (
                Quality::Excellent,
                trf!(
                    "La velocità media è {avg}: il trasferimento procede bene. Il dato di occupazione dei dischi non è disponibile, quindi la valutazione è indicativa. {safe}",
                    "The average speed is {avg}: the transfer is going well. Disk usage data is not available, so the rating is approximate. {safe}"
                ),
            )
        } else if avg_mb >= 80.0 {
            (
                Quality::Fair,
                trf!(
                    "La velocità media è {avg}. Il dato di occupazione dei dischi non è disponibile: il trasferimento può essere limitato dai dischi o dal tipo di file. {safe}",
                    "The average speed is {avg}. Disk usage data is not available: the transfer may be limited by the disks or by the type of files. {safe}"
                ),
            )
        } else {
            (
                Quality::Fair,
                trf!(
                    "La velocità media è {avg}. Il dato di occupazione dei dischi non è disponibile: la valutazione è indicativa. {safe}",
                    "The average speed is {avg}. Disk usage data is not available: the rating is approximate. {safe}"
                ),
            )
        };
        return QualityReport { quality, detail };
    }

    let src_busy = src_busy.unwrap_or(0.0);
    let dst_busy = dst_busy.unwrap_or(0.0);
    let sp = src_pct.unwrap_or(0);
    let dp = dst_pct.unwrap_or(0);
    let high = 85.0f32;

    let dest_limits = dst_busy >= high && dst_busy >= src_busy + 10.0;
    let src_limits = src_busy >= high && src_busy >= dst_busy + 10.0;
    let both_high = dst_busy >= high && src_busy >= high;

    if dest_limits || (both_high && dst_busy >= src_busy) {
        let (quality, detail) = if avg_mb >= 250.0 {
            (
                Quality::Excellent,
                trf!(
                    "Il disco di destinazione ({dest_name}) è occupato al {dp}% con una velocità media di {avg}: il trasferimento sfrutta quasi tutta la banda disponibile. {safe}",
                    "The destination disk ({dest_name}) is {dp}% busy with an average speed of {avg}: the transfer uses almost all available bandwidth. {safe}"
                ),
            )
        } else if avg_mb >= 120.0 {
            (
                Quality::Fair,
                trf!(
                    "Il disco di destinazione ({dest_name}) è occupato al {dp}% con una velocità media di {avg}: il trasferimento è vicino al limite del disco o dell'interfaccia. Con un disco di destinazione più veloce potrebbe essere più rapido. {safe}",
                    "The destination disk ({dest_name}) is {dp}% busy with an average speed of {avg}: the transfer is near the disk or interface limit. With a faster destination disk it could be faster. {safe}"
                ),
            )
        } else {
            (
                Quality::Limited,
                trf!(
                    "Il disco di destinazione ({dest_name}) è occupato al {dp}%: è lui a limitare il trasferimento, con una velocità media di {avg}. Il limite è fisico, per esempio scrittura sostenuta del disco o cache piena. Con un disco di destinazione più veloce le prestazioni sarebbero indicativamente migliori. {safe}",
                    "The destination disk ({dest_name}) is {dp}% busy: it is the bottleneck, with an average speed of {avg}. The limit is physical, for example sustained disk write speed or a full cache. With a faster destination disk, performance would likely be better. {safe}"
                ),
            )
        };
        return QualityReport { quality, detail };
    }

    if src_limits || (both_high && src_busy > dst_busy) {
        let (quality, detail) = if avg_mb >= 250.0 {
            (
                Quality::Excellent,
                trf!(
                    "Il disco di origine ({src_name}) è occupato al {sp}% con una velocità media di {avg}: il trasferimento sfrutta quasi tutta la banda disponibile. {safe}",
                    "The source disk ({src_name}) is {sp}% busy with an average speed of {avg}: the transfer uses almost all available bandwidth. {safe}"
                ),
            )
        } else if avg_mb >= 120.0 {
            (
                Quality::Fair,
                trf!(
                    "Il disco di origine ({src_name}) è occupato al {sp}% con una velocità media di {avg}: il trasferimento è vicino al limite del disco o dell'interfaccia. Con un disco di origine più veloce potrebbe essere più rapido. {safe}",
                    "The source disk ({src_name}) is {sp}% busy with an average speed of {avg}: the transfer is near the disk or interface limit. With a faster source disk it could be faster. {safe}"
                ),
            )
        } else {
            (
                Quality::Limited,
                trf!(
                    "Il disco di origine ({src_name}) è occupato al {sp}%: è lui a limitare il trasferimento, con una velocità media di {avg}. Il limite è fisico, per esempio lettura sostenuta del disco. Con un disco di origine più veloce le prestazioni sarebbero indicativamente migliori. {safe}",
                    "The source disk ({src_name}) is {sp}% busy: it is the bottleneck, with an average speed of {avg}. The limit is physical, for example sustained disk read speed. With a faster source disk, performance would likely be better. {safe}"
                ),
            )
        };
        return QualityReport { quality, detail };
    }

    // Nessun disco saturo.
    if avg_mb >= 200.0 {
        QualityReport {
            quality: Quality::Excellent,
            detail: trf!(
                "Il trasferimento procede bene: velocità media {avg}, disco di destinazione occupato al {dp}% e disco di origine al {sp}%. I dischi non mostrano limiti evidenti. {safe}",
                "The transfer is going well: average speed {avg}, destination disk {dp}% busy and source disk {sp}% busy. The disks show no clear limits. {safe}"
            ),
        }
    } else if dst_busy >= 60.0 || src_busy >= 60.0 {
        QualityReport {
            quality: Quality::Fair,
            detail: trf!(
                "I dischi sono impegnati (destinazione {dp}%, origine {sp}%) con una velocità media di {avg}. Il trasferimento può essere migliorato con dischi più veloci o meno carichi. {safe}",
                "The disks are busy (destination {dp}%, source {sp}%) with an average speed of {avg}. The transfer could improve with faster or less busy disks. {safe}"
            ),
        }
    } else {
        QualityReport {
            quality: Quality::Fair,
            detail: trf!(
                "I dischi non sono saturi (destinazione {dp}%, origine {sp}%), ma la velocità media è {avg}: il limite può dipendere da molti file piccoli o dalla latenza. {safe}",
                "The disks are not saturated (destination {dp}%, source {sp}%), but the average speed is {avg}: the limit may depend on many small files or latency. {safe}"
            ),
        }
    }
}

fn display_name(label: &str, model: &str) -> String {
    if label.is_empty() {
        model.to_string()
    } else {
        label.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{self, Lang};

    fn snapshot() -> DiskSnapshot {
        DiskSnapshot {
            source_label: "D: Samsung SSD 860 QVO 2TB".into(),
            dest_label: "F: CT2000BX500SSD1".into(),
            source_model: "Samsung SSD 860 QVO 2TB".into(),
            dest_model: "CT2000BX500SSD1".into(),
            source_busy: Some(4.0),
            dest_busy: Some(100.0),
            same_disk: false,
        }
    }

    #[test]
    fn detects_limited_destination_disk() {
        i18n::set_lang(Lang::It);
        let report = evaluate(&snapshot(), 25.0 * 1024.0 * 1024.0, true);
        assert_eq!(report.quality, Quality::Limited);
        assert_eq!(report.quality.label(), "Limitato");
        assert!(report.detail.contains("F: CT2000BX500SSD1"));
        assert!(report.detail.contains("100%"));
        assert!(report.detail.contains("25 MB/s"));
        assert!(report.detail.contains("BLAKE3"));
    }

    #[test]
    fn detects_excellent_and_same_disk() {
        i18n::set_lang(Lang::It);
        let mut s = snapshot();
        s.source_busy = Some(20.0);
        s.dest_busy = Some(40.0);
        let r = evaluate(&s, 350.0 * 1024.0 * 1024.0, false);
        assert_eq!(r.quality, Quality::Excellent);
        assert!(r.detail.contains("Robocopy"));

        let mut same = snapshot();
        same.same_disk = true;
        same.source_busy = Some(98.0);
        same.dest_busy = Some(98.0);
        let r = evaluate(&same, 30.0 * 1024.0 * 1024.0, true);
        assert_eq!(r.quality, Quality::Limited);
        assert!(r.detail.contains("stesso disco"));
    }

    #[test]
    fn recent_average_uses_last_window() {
        let samples = vec![(0.0, 100.0), (1.0, 100.0), (5.0, 10.0), (6.0, 10.0)];
        let avg = recent_average_bps(&samples, 10.0).unwrap();
        assert!((avg - 55.0).abs() < 0.01);
        let avg_short = recent_average_bps(&samples, 1.5).unwrap();
        assert!((avg_short - 10.0).abs() < 0.01);
        assert!(recent_average_bps(&samples[..2], 10.0).is_none());
    }

}
