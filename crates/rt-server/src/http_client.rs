//! Cliente HTTP saliente (espejo y alertas): rustls con ring y los certificados del sistema.

use std::sync::Once;
use std::time::Duration;

static PROVIDER: Once = Once::new();

/// Instala ring como proveedor de rustls (una vez por proceso).
pub fn tls() {
    PROVIDER.call_once(|| {
        // ring en vez de aws-lc: compila sin C ni cmake y deja la imagen más chica. rustls lo marca obsoleto porque no
        // trae algoritmos poscuánticos; para webhooks y el espejo basta.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

pub fn builder(timeout: Duration) -> reqwest::ClientBuilder {
    tls();
    reqwest::Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(5))
        .user_agent(concat!("rabbit-tracer/", env!("CARGO_PKG_VERSION")))
}

/// Solo falla si no se puede iniciar TLS, y eso es un error de arranque: el proceso se detiene con el motivo.
pub fn client(timeout: Duration) -> reqwest::Client {
    builder(timeout).build().expect("no se pudo iniciar el cliente HTTPS")
}
