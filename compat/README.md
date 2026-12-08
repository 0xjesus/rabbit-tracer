# Compatibilidad con SDK reales

- `sdk/<sdk>/`: cada SDK instalado con su gestor de paquetes y un guion de escenarios.
  - `node/`: `@sentry/node` 11.23.0, 8.55.2 y 7.120.4 (`npm install`; `record-all.sh`).
  - `browser/`: `@sentry/browser` y `@sentry/vue` 11.23.0 y 7.120.4 con DOM simulado (happy-dom).
  - `python/`: `sentry-sdk` 3.0.2 (con `brotli`), 2.77.0 y 1.45.1 (`Dockerfile` para grabar; `.venv-<versión>` de `uv`
    para `run-compat.sh`).
  - `custom-store/` (opcional, no siempre está): un cliente propio que manda por `/store/`.
- `record.sh <fuente> <comando>`: levanta el grabador (`rt-bench record`, puerto `REC_PORT`, 7361 por defecto) y graba
  en `corpus/sdk/<fuente>/` cada petición tal como la manda el SDK.
- `record-all.sh [fuente...]`: graba todas las fuentes corriendo los escenarios en contenedores, con el repo montado en
  `/work/rabbit-tracer`, para que las rutas de los stack traces no dependan de la máquina.
- `corpus/glitchtip/`: fixtures de GlitchTip v6.2.6 (MIT, ver `NOTICE.md`).
- `tools/corpus_summary.py`: resumen por fuente (rutas, compresión y tipos de ítem).

Cada caso grabado es un JSON con `source`, `method`, `path`, `query`, `headers` y `body_b64` (cuerpo crudo, comprimido
si llegó comprimido). Los datos son inventados; los stack traces llevan rutas bajo `/work/rabbit-tracer`.

Reproducir:

```bash
(cd compat/sdk/node && npm ci) && (cd compat/sdk/browser && npm ci)
REC_PORT=7289 compat/record-all.sh
```

Después hay que regenerar los esperados de agrupación contra un GlitchTip 6.2.6 local
(`compat/diff/grouping_golden.py`).
