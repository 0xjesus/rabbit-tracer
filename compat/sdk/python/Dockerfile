# Los tres sentry-sdk de compat/sdk/python en una imagen, para grabar el corpus desde una ruta neutra (compat/record-all.sh).
# brotli solo con 3.0.2, como en los entornos de uv: así 3.0.2 comprime con brotli y las otras con gzip.
FROM python:3.12-slim-bookworm
RUN python -m venv /opt/venv-3.0.2 && /opt/venv-3.0.2/bin/pip install --no-cache-dir -q "sentry-sdk==3.0.2" brotli && \
    for v in 2.77.0 1.45.1; do python -m venv /opt/venv-$v && /opt/venv-$v/bin/pip install --no-cache-dir -q "sentry-sdk==$v"; done
