//! Todo el camino de un cuerpo de ingesta: descompresión con tope, framing, cabecera, y por cada ítem `event`,
//! normalización, `gt1`, tags y la fila a guardar. El primer byte elige la codificación.
//!
//! Un asignador que cuenta separa la memoria del código de rabbit-tracer (heap de Rust) de la de libFuzzer (C++):
//! cada vez que el pico del heap de Rust sube 1 MiB se imprime `heap-pico-mib`.
#![no_main]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use libfuzzer_sys::fuzz_target;
use rt_server::process::{Incoming, Kind, prepare};

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static REPORTED: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            let now = LIVE.fetch_add(l.size(), Ordering::Relaxed) + l.size();
            PEAK.fetch_max(now, Ordering::Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) };
        LIVE.fetch_sub(l.size(), Ordering::Relaxed);
    }
}

#[global_allocator]
static A: Counting = Counting;

const ENCODINGS: [Option<&str>; 5] = [None, Some("gzip"), Some("deflate"), Some("br"), Some("zstd")];

fuzz_target!(|data: &[u8]| {
    run(data);
    let peak_mib = PEAK.load(Ordering::Relaxed) >> 20;
    if peak_mib > REPORTED.load(Ordering::Relaxed) {
        REPORTED.store(peak_mib, Ordering::Relaxed);
        eprintln!("heap-pico-mib: {peak_mib} (vivo ahora: {} KiB)", LIVE.load(Ordering::Relaxed) >> 10);
    }
});

fn run(data: &[u8]) {
    let Some((&first, body)) = data.split_first() else { return };
    let encoding = ENCODINGS[usize::from(first) % ENCODINGS.len()];
    let max = rt_protocol::envelope::DEFAULT_MAX_UNZIPPED;
    let Ok(env) = rt_protocol::envelope::parse(encoding, body, max, rt_protocol::envelope::DEFAULT_MAX_ITEMS) else {
        return;
    };
    if let Ok(h) = serde_json::from_slice::<serde_json::Value>(&env.header) {
        let _ = rt_protocol::header::validate(&h);
    }
    for item in env.items {
        let kind = match item.item_type.as_deref() {
            Some("event") => Kind::Event,
            Some("security") => Kind::Csp,
            _ => continue,
        };
        let incoming = Incoming {
            kind,
            project_id: 1,
            organization_id: 1,
            received: chrono::DateTime::from_timestamp(1_796_605_323, 0).unwrap(),
            payload: item.payload,
            event_id: uuid::Uuid::nil(),
            client_ip: None,
        };
        let _ = prepare(&incoming);
    }
}
