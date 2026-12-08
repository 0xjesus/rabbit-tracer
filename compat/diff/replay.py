"""Reproduce el corpus grabado (compat/corpus/sdk) contra un servidor y guarda la respuesta de cada caso.

Cada caso se manda tal como lo mandó el SDK: método, ruta, query, cabeceras y cuerpo crudo (comprimido si llegó
comprimido). Solo cambia el host. Sirve para sembrar el GlitchTip local con el corpus (fase 0) y, corrido contra
GlitchTip y contra rabbit-tracer, para la prueba diferencial de ingesta (PLAN 6.2).

Uso: python3 -I compat/diff/replay.py --base http://127.0.0.1:7289 --out respuestas.json [--corpus compat/corpus/sdk]
"""
import argparse
import base64
import json
import pathlib
import urllib.error
import urllib.request

SKIP_HEADERS = {"host", "content-length", "connection", "accept-encoding", "transfer-encoding"}

ap = argparse.ArgumentParser()
ap.add_argument("--base", required=True)
ap.add_argument("--out", required=True)
ap.add_argument("--corpus", default="compat/corpus/sdk")
args = ap.parse_args()
base = args.base.rstrip("/")

results = {}
for f in sorted(pathlib.Path(args.corpus).rglob("*.json")):
    case = json.loads(f.read_text())
    path = case["path"]
    if path == "/tunnel":
        # El modo túnel lo atiende la app del cliente, no el servidor; se omite.
        continue
    url = base + path + (f"?{case['query']}" if case.get("query") else "")
    body = base64.b64decode(case["body_b64"])
    req = urllib.request.Request(url, data=body, method=case["method"])
    for k, v in case["headers"].items():
        if k not in SKIP_HEADERS:
            req.add_header(k, v)
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            status, text = resp.status, resp.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as e:
        status, text = e.code, e.read().decode("utf-8", "replace")
    except OSError as e:
        status, text = None, f"{type(e).__name__}: {e}"
    results[f"{f.parent.name}/{f.name}"] = {"status": status, "body": text[:500]}

with open(args.out, "w") as fh:
    json.dump(results, fh, indent=1, ensure_ascii=False, sort_keys=True)
by_status = {}
for r in results.values():
    by_status[r["status"]] = by_status.get(r["status"], 0) + 1
print(f"{len(results)} casos reproducidos; estados: {by_status}")
