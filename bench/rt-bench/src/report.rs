//! Agregación de las muestras de un contenedor durante un segmento.

use crate::cgroup::Reading;
use serde::Serialize;

/// Lo medido de un contenedor (o de la suma de varios) en un segmento. Memoria en MiB.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Usage {
    pub cpu_seconds: f64,
    pub anon_before_mib: f64,
    pub anon_peak_mib: f64,
    /// Mediana durante la segunda mitad del envío: la memoria "asentada" bajo carga.
    pub anon_settled_mib: f64,
    pub anon_end_mib: f64,
    pub current_peak_mib: f64,
}

/// `samples` son `(segundos desde el inicio, lectura)`, en orden. El envío ocurre en `[send_start, send_end]`.
/// La primera muestra es "antes" y la última es "al final".
pub fn usage(samples: &[(f64, Reading)], send_start: f64, send_end: f64) -> Usage {
    let mib = |b: u64| b as f64 / (1024.0 * 1024.0);
    let (Some(first), Some(last)) = (samples.first(), samples.last()) else {
        return Usage::default();
    };
    let half = send_start + (send_end - send_start) / 2.0;
    let mut settled: Vec<u64> = samples
        .iter()
        .filter(|(t, _)| (half..=send_end).contains(t))
        .map(|(_, r)| r.anon)
        .collect();
    settled.sort_unstable();
    Usage {
        cpu_seconds: last.1.cpu_usec.saturating_sub(first.1.cpu_usec) as f64 / 1e6,
        anon_before_mib: mib(first.1.anon),
        anon_peak_mib: mib(samples.iter().map(|(_, r)| r.anon).max().unwrap_or(0)),
        anon_settled_mib: settled.get(settled.len() / 2).map_or(0.0, |b| mib(*b)),
        anon_end_mib: mib(last.1.anon),
        current_peak_mib: mib(samples.iter().map(|(_, r)| r.current).max().unwrap_or(0)),
    }
}

/// Suma lecturas simultáneas de varios contenedores (mismas marcas de tiempo, mismo orden).
pub fn sum_series(series: &[Vec<(f64, Reading)>]) -> Vec<(f64, Reading)> {
    let Some(first) = series.first() else { return Vec::new() };
    (0..first.len())
        .map(|i| {
            let mut acc = Reading::default();
            for s in series {
                acc.cpu_usec += s[i].1.cpu_usec;
                acc.anon += s[i].1.anon;
                acc.current += s[i].1.current;
            }
            (first[i].0, acc)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    fn r(cpu_s: u64, anon_mib: u64) -> Reading {
        Reading {
            cpu_usec: cpu_s * 1_000_000,
            anon: anon_mib * MIB,
            current: (anon_mib + 1) * MIB,
        }
    }

    #[test]
    fn usage_over_a_segment() {
        let s = vec![
            (0.0, r(10, 100)),
            (1.0, r(11, 150)),
            (2.0, r(13, 300)),
            (3.0, r(15, 200)),
            (4.0, r(16, 220)),
            (5.0, r(16, 120)),
        ];
        let u = usage(&s, 0.0, 4.0);
        assert_eq!(u.cpu_seconds, 6.0);
        assert_eq!(u.anon_before_mib, 100.0);
        assert_eq!(u.anon_peak_mib, 300.0);
        // Segunda mitad del envío: t en [2, 4] → 300, 200, 220 → mediana 220.
        assert_eq!(u.anon_settled_mib, 220.0);
        assert_eq!(u.anon_end_mib, 120.0);
        assert_eq!(u.current_peak_mib, 301.0);
    }

    #[test]
    fn sums_containers() {
        let a = vec![(0.0, r(1, 10)), (1.0, r(2, 20))];
        let b = vec![(0.0, r(3, 30)), (1.0, r(4, 40))];
        let sum = sum_series(&[a, b]);
        assert_eq!(
            sum[0],
            (
                0.0,
                Reading {
                    cpu_usec: 4_000_000,
                    anon: 40 * MIB,
                    current: 42 * MIB
                }
            )
        );
        assert_eq!(
            sum[1],
            (
                1.0,
                Reading {
                    cpu_usec: 6_000_000,
                    anon: 60 * MIB,
                    current: 62 * MIB
                }
            )
        );
    }
}
