"""Tabla Markdown de resultados de rt-bench (JSONL). Uso: python3 -I bench/tools/report.py resultados.jsonl"""
import json, sys

rows = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]


def f(x, d=1):
    return "—" if x is None else f"{x:.{d}f}"


print("| Sistema | Perfil | Peticiones | Estados | Eventos aceptados | Envío (s) | Pet/s | p50 ms | p99 ms | "
      "Cola vacía tras (s) | CPU app (s) | CPU total (s) | CPU total / 10k ev (s) | RSS app antes / asentado / pico / final (MiB) | "
      "Postgres pico `memory.current` (MiB) | Aux pico (MiB) | load avg inicio |")
print("|" + "---|" * 17)
for r in rows:
    s, roles = r["send"], r["roles"]
    app, db, aux = roles.get("app", {}), roles.get("db", {}), roles.get("aux", {})
    prof = r["profile"] + (f" @{r['rate']:.0f}/s" if r.get("rate") else (f" c={r['concurrency']}" if r["profile"] in ("prodmix", "burst") else ""))
    statuses = ", ".join(f"{k}:{v}" for k, v in s["statuses"].items()) or "—"
    print(f"| {r['label']} | {prof} | {s['requests']} | {statuses} | {s['accepted_events']} | {f(s['send_seconds'])} | "
          f"{f(s['rps'])} | {f(s['p50_ms'])} | {f(s['p99_ms'])} | {f(r['drain_seconds'])}{'' if r['drained'] else ' (no se vació)'} | "
          f"{f(app.get('cpu_seconds'))} | {f(r['total']['cpu_seconds'])} | "
          f"{f(r['cpu_s_per_10k_events_total']) if s['accepted_events'] else '—'} | "
          f"{f(app.get('anon_before_mib'),0)} / {f(app.get('anon_settled_mib'),0)} / {f(app.get('anon_peak_mib'),0)} / {f(app.get('anon_end_mib'),0)} | "
          f"{f(db.get('current_peak_mib'),0) if db else '—'} | {f(aux.get('current_peak_mib'),0) if aux else '—'} | {r['loadavg_start']} |")
