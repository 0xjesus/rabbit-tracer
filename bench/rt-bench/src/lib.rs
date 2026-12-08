//! Arnés de benchmark y corpus de rabbit-tracer: generador de carga reproducible, muestreo de cgroups,
//! estadísticas y servidor de grabación.
pub mod cgroup;
pub mod load;
pub mod record;
pub mod report;
pub mod rng;
pub mod run;
pub mod stats;

/// Cliente HTTP. Al compilar junto con rt-server, reqwest trae rustls sin proveedor de cifrado: se instala ring aquí
/// (una vez; si ya hay uno, se deja).
pub fn http_client() -> reqwest::ClientBuilder {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
}
