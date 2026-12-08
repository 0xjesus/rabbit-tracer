#!/usr/bin/env bash
# Graba el corpus de todos los SDK (compat/corpus/sdk/) corriendo los escenarios en contenedores, con el repo montado en
# /work/rabbit-tracer: las rutas de los stack traces no dependen de la máquina que graba. El grabador corre en el host
# (compat/record.sh); los contenedores usan la red del host para llegar a él.
#   compat/record-all.sh [fuente...]      # por defecto todas; REC_PORT elige el puerto del grabador y RT_CPUSET los
#                                         # núcleos de los contenedores
# Antes: npm ci en compat/sdk/node y compat/sdk/browser (los node_modules se usan desde el contenedor).
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT=$PWD
NODE_IMAGE=${NODE_IMAGE:-node:22-bookworm-slim}
docker build -q -t rt-compat-python compat/sdk/python >/dev/null
run() { # run <imagen> <directorio dentro de compat/sdk> <comando de shell>
  docker run --rm --network host ${RT_CPUSET:+--cpuset-cpus "$RT_CPUSET"} -e SENTRY_DSN -e RT_REC_BASE -v "$ROOT:/work/rabbit-tracer:ro" \
    -w "/work/rabbit-tracer/compat/sdk/$2" "$1" sh -c "$3"
}
export -f run; export ROOT NODE_IMAGE RT_CPUSET=${RT_CPUSET:-}
ver() { node -p "require('./compat/sdk/$1/node_modules/$2/package.json').version"; }
SOURCES=("$@")
if [ ${#SOURCES[@]} -eq 0 ]; then
  SOURCES=(node browser vue python)
  [ -d compat/sdk/custom-store ] && SOURCES+=(custom-store)   # cliente propio que usa /store/ (no siempre está)
fi
for s in "${SOURCES[@]}"; do
  case $s in
    node)
      for p in sentry-node-11 sentry-node-8 sentry-node-7; do
        compat/record.sh "node-$(ver node $p)" bash -c \
          "run $NODE_IMAGE node 'node scenarios.cjs $p main; node scenarios.cjs $p uncaught; node scenarios.cjs $p tunnel'"
      done ;;
    browser|vue)
      for p in sentry-$s-11 sentry-$s-7; do
        compat/record.sh "$s-$(ver browser $p)" bash -c "run $NODE_IMAGE browser 'node scenarios.mjs $p'"
      done ;;
    python)
      for v in 3.0.2 2.77.0 1.45.1; do
        compat/record.sh "python-$v" bash -c \
          "run rt-compat-python python '/opt/venv-$v/bin/python scenarios.py main; /opt/venv-$v/bin/python scenarios.py uncaught'"
      done ;;
    custom-store)
      compat/record.sh custom-store-1.0 bash -c "run $NODE_IMAGE custom-store 'node scenarios.mjs'" ;;
    *) echo "fuente desconocida: $s" >&2; exit 2 ;;
  esac
done
