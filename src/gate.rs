//! Coordinamento tra interfaccia grafica e thread di trasferimento:
//! pausa/ripresa, annullamento e scelta in caso di conflitti.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};

/// Cancello di pausa/annullamento condiviso tra UI, motore e verifica.
pub struct Gate {
    paused: AtomicBool,
    cancelled: AtomicBool,
    lock: Mutex<()>,
    cv: Condvar,
}

impl Default for Gate {
    fn default() -> Self {
        Self::new()
    }
}

impl Gate {
    pub fn new() -> Self {
        Self {
            paused: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            lock: Mutex::new(()),
            cv: Condvar::new(),
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub fn set_paused(&self, paused: bool) {
        if self.cancelled.load(Ordering::SeqCst) {
            return;
        }
        self.paused.store(paused, Ordering::SeqCst);
        if !paused {
            let _guard = self.lock.lock().unwrap();
            self.cv.notify_all();
        }
    }

    /// Inverte lo stato di pausa e restituisce il nuovo stato.
    pub fn toggle_paused(&self) -> bool {
        let next = !self.paused.load(Ordering::SeqCst);
        self.set_paused(next);
        next
    }

    /// Richiede l'annullamento e sblocca eventuali thread in attesa.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.paused.store(false, Ordering::SeqCst);
        let _guard = self.lock.lock().unwrap();
        self.cv.notify_all();
    }

    /// Se il trasferimento è in pausa, blocca il thread finché non viene ripreso.
    /// Restituisce `true` se nel frattempo è stato annullato.
    pub fn wait_if_paused(&self) -> bool {
        if self.cancelled.load(Ordering::SeqCst) {
            return true;
        }
        if !self.paused.load(Ordering::SeqCst) {
            return false;
        }
        let mut guard = self.lock.lock().unwrap();
        while self.paused.load(Ordering::SeqCst) && !self.cancelled.load(Ordering::SeqCst) {
            guard = self.cv.wait(guard).unwrap();
        }
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Attende (senza considerare la pausa) che venga soddisfatta una condizione,
    /// svegliandosi comunque se arriva un annullamento.
    pub fn sleep_interruptible(&self, duration: std::time::Duration) {
        let guard = self.lock.lock().unwrap();
        let _ = self.cv.wait_timeout(guard, duration);
    }

    /// Notifica i thread in attesa (usato dal monitor per svegliarsi rapidamente).
    pub fn wake_all(&self) {
        let _guard = self.lock.lock().unwrap();
        self.cv.notify_all();
    }
}

/// Decisione dell'utente quando esistono conflitti in destinazione.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictDecision {
    Overwrite,
    Skip,
    /// Copia con un nuovo nome (es. « - Copia») nella stessa cartella.
    Rename,
    Cancel,
}

/// Casella condivisa su cui la UI deposita la decisione sui conflitti.
pub struct DecisionSlot {
    lock: Mutex<Option<ConflictDecision>>,
    cv: Condvar,
}

impl Default for DecisionSlot {
    fn default() -> Self {
        Self::new()
    }
}

impl DecisionSlot {
    pub fn new() -> Self {
        Self {
            lock: Mutex::new(None),
            cv: Condvar::new(),
        }
    }

    pub fn set(&self, decision: ConflictDecision) {
        let mut guard = self.lock.lock().unwrap();
        if guard.is_none() {
            *guard = Some(decision);
        }
        self.cv.notify_all();
    }

    /// Azzera la decisione per una nuova domanda (es. conflitti e poi stesso percorso).
    pub fn reset(&self) {
        let mut guard = self.lock.lock().unwrap();
        *guard = None;
    }

    /// Attende una decisione; restituisce `None` se nel frattempo è stato annullato.
    pub fn wait(&self, gate: &Gate) -> Option<ConflictDecision> {
        let mut guard = self.lock.lock().unwrap();
        loop {
            if let Some(d) = *guard {
                return Some(d);
            }
            if gate.is_cancelled() {
                return None;
            }
            let (g, _timeout) = self
                .cv
                .wait_timeout(guard, std::time::Duration::from_millis(150))
                .unwrap();
            guard = g;
        }
    }
}
