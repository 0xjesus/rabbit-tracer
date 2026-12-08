//! Lectura de memoria y CPU de un contenedor desde cgroup v2.

/// `usage_usec` de `cpu.stat`.
pub fn parse_cpu_usage_usec(cpu_stat: &str) -> Option<u64> {
    parse_kv(cpu_stat, "usage_usec")
}

/// Valor de una clave de `memory.stat` (por ejemplo `anon`, que es la RSS anónima).
pub fn parse_memory_stat(memory_stat: &str, key: &str) -> Option<u64> {
    parse_kv(memory_stat, key)
}

/// Archivos de cgroup con líneas `clave valor`.
fn parse_kv(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let (k, v) = line.split_once(' ')?;
        if k == key { v.trim().parse().ok() } else { None }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CPU: &str = "usage_usec 5306355\nuser_usec 4798704\nsystem_usec 507651\nnr_periods 0\n";
    const MEM: &str = "anon 189583360\nfile 4796416\nkernel 1\nanon_thp 0\nshmem 0\n";

    #[test]
    fn reads_cpu_usage() {
        assert_eq!(parse_cpu_usage_usec(CPU), Some(5306355));
    }

    #[test]
    fn reads_memory_stat_key_exactly() {
        assert_eq!(parse_memory_stat(MEM, "anon"), Some(189583360));
        assert_eq!(parse_memory_stat(MEM, "anon_thp"), Some(0));
        assert_eq!(parse_memory_stat(MEM, "missing"), None);
    }
}

/// Una lectura de un contenedor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Reading {
    pub cpu_usec: u64,
    /// Memoria anónima (RSS sin caché de archivos), en bytes.
    pub anon: u64,
    /// `memory.current`: todo lo cargado al cgroup, caché incluida.
    pub current: u64,
}

/// Lee `cpu.stat`, `memory.stat` y `memory.current` del directorio del cgroup.
pub fn read_dir(dir: &std::path::Path) -> Option<Reading> {
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).ok();
    Some(Reading {
        cpu_usec: parse_cpu_usage_usec(&read("cpu.stat")?)?,
        anon: parse_memory_stat(&read("memory.stat")?, "anon")?,
        current: read("memory.current")?.trim().parse().ok()?,
    })
}

/// Directorio del cgroup de un contenedor de Docker (cgroup v2 con systemd).
pub fn docker_dir(container_id: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(format!("/sys/fs/cgroup/system.slice/docker-{container_id}.scope"))
}

#[cfg(test)]
mod dir_tests {
    use super::*;

    #[test]
    fn reads_a_cgroup_directory() {
        let dir = std::env::temp_dir().join(format!("rt-bench-cg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("cpu.stat"), "usage_usec 42\nuser_usec 40\n").unwrap();
        std::fs::write(dir.join("memory.stat"), "anon 1000\nfile 5\n").unwrap();
        std::fs::write(dir.join("memory.current"), "2000\n").unwrap();
        assert_eq!(
            read_dir(&dir),
            Some(Reading {
                cpu_usec: 42,
                anon: 1000,
                current: 2000
            })
        );
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(read_dir(&dir), None);
    }
}
