"""Arma la tabla de docs/COMPATIBILIDAD.md a partir de compat/results/compat-<fecha>.jsonl (la última corrida de cada
fuente). Uso: python3 compat/tools/matrix_md.py compat/results/compat-2026-12-07.jsonl"""
import json
import sys

COLS = [("status_2xx", "Respuestas 2xx"), ("eventos", "Eventos guardados"), ("escenarios", "Escenarios"),
        ("campos", "Nivel, release, entorno, usuario"), ("feedback", "Feedback"), ("sin_reintentos", "Sin reintentos"),
        ("sdk_sin_errores", "SDK sin errores"), ("respeta_429", "Respeta 429")]
last = {}
for line in open(sys.argv[1]):
    r = json.loads(line)
    last[r["fuente"]] = r
print("| SDK (corpus) | " + " | ".join(c for _, c in COLS) + " |")
print("|---|" + "---|" * len(COLS))
for src, r in last.items():
    cells = []
    for k, _ in COLS:
        c = r["checks"].get(k)
        if c is None:
            cells.append("no aplica")
        else:
            d = c["detalle"]
            d = d if isinstance(d, str) else (", ".join(f"{a}: {b}" for a, b in d.items()) if isinstance(d, dict) else "; ".join(d))
            cells.append(("ok" if c["ok"] else "**FALLA**") + (f" ({d})" if d and k in ("eventos", "escenarios", "feedback", "respeta_429") or not c["ok"] else ""))
    print(f"| {src} ({r['corpus']}) | " + " | ".join(cells) + " |")
print()
for src, r in last.items():
    res = sorted(r["resultados"], key=lambda x: (x["c"], x["o"], x["r"]))
    print(f"- **{src}**: " + ", ".join(f"{x['c']} {x['o']}{'/' + x['r'] if x['r'] else ''} × {x['n']}" for x in res))
