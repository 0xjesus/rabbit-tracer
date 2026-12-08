"""Compara la salida de probe.py contra GlitchTip 6.2.6 (criterio de la fase 1: 100 % igual salvo PLAN 3.13).

Uso: python3 compat/diff/compare_responses.py compat/diff/glitchtip-6.2.6.json salida-rabbit.json [--prefijos envelope,store]
Sale con código 1 si hay una diferencia que no está en la lista de divergencias aprobadas.
"""
import json
import sys

# Caso -> divergencia de PLAN 3.13 que lo explica.
DIVERGENCIAS = {
    "envelope_dsn_in_header_only": "2: acepta el DSN de la cabecera del envelope (modo túnel)",
    "envelope_no_trailing_slash": "3: acepta la ruta sin barra final",
    "store_no_trailing_slash": "3: acepta la ruta sin barra final",
    "store_ok_x_sentry_auth": "14: store responde {id, event_id}",
    "store_ok_query_key": "14: store responde {id, event_id}",
    "store_ok_dashed_key": "14: store responde {id, event_id}",
    "store_gzip": "14: store responde {id, event_id}",
    "store_bearer_key": "14: store responde {id, event_id}",
}
INGESTA = ("envelope", "store", "security", "hdr_")


def norm(r):
    b = r["body_json"]
    if isinstance(b, dict):
        b = {k: ("<hex>" if k in ("id", "event_id") and isinstance(v, str) and len(v) == 32 else v) for k, v in b.items()}
    return r["status"], r["headers"], b, r["body_text"]


def main():
    gt = json.load(open(sys.argv[1]))["cases"]
    rt = json.load(open(sys.argv[2]))["cases"]
    prefijos = INGESTA
    if "--prefijos" in sys.argv:
        prefijos = tuple(sys.argv[sys.argv.index("--prefijos") + 1].split(","))
    iguales, esperadas, malas = 0, [], []
    for k in sorted(set(gt) | set(rt)):
        if not k.startswith(prefijos):
            continue
        if k not in gt or k not in rt:
            malas.append(f"{k}: falta en {'rabbit-tracer' if k in gt else 'GlitchTip'}")
            continue
        a, b = norm(gt[k]["response"]), norm(rt[k]["response"])
        if a == b:
            iguales += 1
        elif k in DIVERGENCIAS:
            esperadas.append(f"{k}: divergencia {DIVERGENCIAS[k]}")
        else:
            malas.append(f"{k}:\n    GlitchTip:     {a}\n    rabbit-tracer: {b}")
    print(f"{iguales} iguales, {len(esperadas)} divergencias aprobadas, {len(malas)} diferencias sin explicar")
    for line in esperadas:
        print("  =", line)
    for line in malas:
        print("  !", line)
    sys.exit(1 if malas else 0)


main()
