//! Cola en memoria acotada por ítems y por bytes. Llena = 429.

use std::sync::RwLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::mpsc::{self, Receiver, Sender};

use crate::process::Incoming;

#[derive(Debug)]
pub struct Full;

pub struct Queue {
    tx: RwLock<Option<Sender<Incoming>>>,
    bytes: AtomicUsize,
    max_bytes: usize,
    /// Eventos y reportes CSP aceptados (no cuenta los reportes de usuario).
    pub accepted: std::sync::atomic::AtomicU64,
}

impl Queue {
    pub fn new(items: usize, max_bytes: usize) -> (Queue, Receiver<Incoming>) {
        let (tx, rx) = mpsc::channel(items.max(1));
        (
            Queue {
                tx: RwLock::new(Some(tx)),
                bytes: AtomicUsize::new(0),
                max_bytes,
                accepted: Default::default(),
            },
            rx,
        )
    }

    pub fn push(&self, item: Incoming) -> Result<(), Full> {
        let size = item.payload.len();
        let counts = item.kind != crate::process::Kind::UserReport;
        if self.bytes.fetch_add(size, Ordering::AcqRel) + size > self.max_bytes {
            self.bytes.fetch_sub(size, Ordering::AcqRel);
            return Err(Full);
        }
        let sent = match &*self.tx.read().unwrap_or_else(|e| e.into_inner()) {
            Some(tx) => tx.try_send(item).is_ok(),
            None => false,
        };
        if !sent {
            self.bytes.fetch_sub(size, Ordering::AcqRel);
            return Err(Full);
        }
        if counts {
            self.accepted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(())
    }

    /// Ítems y bytes en la cola ahora.
    pub fn len(&self) -> (usize, usize) {
        let items = match &*self.tx.read().unwrap_or_else(|e| e.into_inner()) {
            Some(tx) => tx.max_capacity() - tx.capacity(),
            None => 0,
        };
        (items, self.bytes.load(Ordering::Acquire))
    }

    /// El procesador libera los bytes de lo que sacó.
    pub fn release(&self, size: usize) {
        self.bytes.fetch_sub(size, Ordering::AcqRel);
    }

    /// Deja de aceptar: el procesador vacía lo que quede y termina.
    pub fn close(&self) {
        self.tx.write().unwrap_or_else(|e| e.into_inner()).take();
    }
}
