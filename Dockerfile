# Imagen de rabbit-tracer: binario estático (musl) sobre `scratch`, con los certificados raíz para los webhooks HTTPS.
#   docker build -t rabbit-tracer .
# Corre como usuario sin privilegios; los datos (spool) van en /data.
FROM rust:1.100-alpine AS build
RUN apk add --no-cache musl-dev ca-certificates
WORKDIR /src
COPY . .
ARG JOBS=4
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --locked --release -j "$JOBS" -p rt-server \
 && cp target/release/rabbit-tracer /rabbit-tracer
RUN mkdir -p /out/data && chown 65532:65532 /out/data

FROM scratch
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=build /rabbit-tracer /rabbit-tracer
COPY --from=build --chown=65532:65532 /out/data /data
ENV RT_LISTEN=0.0.0.0:8770 RT_DATA_DIR=/data SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt
USER 65532:65532
EXPOSE 8770
VOLUME ["/data"]
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s CMD ["/rabbit-tracer", "healthcheck"]
ENTRYPOINT ["/rabbit-tracer"]
CMD ["serve"]
