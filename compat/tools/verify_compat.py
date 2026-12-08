"""Verifica una corrida de compat/run-compat.sh: lo que el SDK mandó en la fase 0 (corpus) contra lo que rabbit-tracer
guardó, los status que respondió, que el SDK no reporte errores ni reintente, y el modo 429.

Se corre con el Python del entorno 3.0.2 (tiene brotli). Añade una línea JSON por fuente a --out.
"""
import argparse
import base64
import collections
import datetime
import glob
import gzip
import json
import os
import re
import subprocess
import zlib

import brotli

LEVELS = {"sample": 0, "debug": 1, "info": 2, "warning": 3, "error": 4, "fatal": 5}
ap = argparse.ArgumentParser()
for a in ("--source", "--db", "--corpus", "--server", "--sdk", "--out"):
    ap.add_argument(a, required=True)
ap.add_argument("--server-429")
ap.add_argument("--sdk-429")
args = ap.parse_args()

CORPUS_DIRS = {"custom-store": "custom-store-1.0"}


def corpus_dir():
    name = CORPUS_DIRS.get(args.source)
    if name:
        return os.path.join(args.corpus, name)
    family, ver = args.source.split("-", 1)
    hits = sorted(glob.glob(os.path.join(args.corpus, f"{family}-{ver}*")))
    return hits[0] if hits else None


def decode(case):
    body = base64.b64decode(case.get("body_b64") or "")
    enc = (case.get("headers") or {}).get("content-encoding")
    if enc == "gzip":
        body = gzip.decompress(body)
    elif enc == "br":
        body = brotli.decompress(body)
    elif enc == "deflate":
        body = zlib.decompress(body)
    return body


def envelope_items(body):
    """Ítems de un envelope: (tipo, payload crudo). Respeta `length` cuando viene."""
    pos = body.find(b"\n")
    if pos < 0:
        return []
    pos += 1
    out = []
    while pos < len(body):
        nl = body.find(b"\n", pos)
        nl = len(body) if nl < 0 else nl
        line, pos = body[pos:nl], nl + 1
        if not line.strip():
            continue
        h = json.loads(line)
        if "length" in h:
            payload, pos = body[pos:pos + h["length"]], pos + h["length"]
            if body[pos:pos + 1] == b"\n":
                pos += 1
        else:
            nl = body.find(b"\n", pos)
            nl = len(body) if nl < 0 else nl
            payload, pos = body[pos:nl], nl + 1
        out.append((h.get("type"), payload))
    return out


def items(case):
    body = decode(case)
    raw = [("event", body)] if "/store/" in case["path"] else envelope_items(body)
    parsed = []
    for t, p in raw:
        try:
            parsed.append((t, json.loads(p)))
        except ValueError:
            parsed.append((t, None))
    return parsed


def expected():
    d = corpus_dir()
    exp = {"events": 0, "scenarios": {}, "reports": 0, "items": collections.Counter(), "corpus": d}
    if not d:
        return exp
    for f in sorted(glob.glob(os.path.join(d, "*.json"))):
        for t, p in items(json.load(open(f))):
            exp["items"][t] += 1
            if t == "event" and isinstance(p, dict):
                exp["events"] += 1
                tags = p.get("tags") or {}
                if isinstance(tags, list):
                    tags = dict(x for x in tags if len(x) == 2)
                sc = tags.get("scenario")
                if sc:
                    exp["scenarios"][sc] = {
                        "level": p.get("level", "error"),
                        "release": p.get("release"),
                        "environment": p.get("environment"),
                        "user.id": (p.get("user") or {}).get("id"),
                    }
            if t in ("feedback", "user_report"):
                exp["reports"] += 1
    return exp


def sql(q):
    r = subprocess.run(["docker", "exec", "rt-dev-postgres-1", "psql", "-U", "rabbit", "-d", args.db, "-qAt", "-c", q],
                       capture_output=True, text=True, check=True)
    return r.stdout.strip()


def access(path):
    reqs = []
    for line in open(path, encoding="utf-8", errors="replace"):
        m = re.match(r"acceso (\d+) (\S+) (\S+) (\d+) (\S+) ", line)
        if m:
            reqs.append({"at": int(m[1]), "method": m[2], "path": m[3], "status": int(m[4])})
    return reqs


SDK_ERROR = re.compile(r"(?i)(\[sentry\]|sentry logger|sentry_sdk|sentry\b.*(error|fail|warn|non-ok)|rate.?limit|429)")


# Avisos informativos del SDK que no son fallas de envío.
# - el aviso de la lista de configuración de sentry-sdk 3;
# - la línea de arranque del cliente propio («[Sentry] Initialized → …»);
# - los escenarios que el propio script salta porque esa versión del SDK no tiene la API («no soportado»).
SDK_INFO = re.compile(r"(?i)setup checklist|\[Sentry\] Initialized|no soportado:")


def sdk_errors(path):
    return [l.rstrip()[:200] for l in open(path, encoding="utf-8", errors="replace")
            if SDK_ERROR.search(l) and not SDK_INFO.search(l)]


exp = expected()
stored = json.loads(sql(
    "SELECT coalesce(json_agg(json_build_object('scenario', tags->>'scenario', 'title', title, 'level', level, "
    "'type', type, 'tags', tags)), '[]') FROM events") or "[]")
by_scenario = {}
for e in stored:
    if e["scenario"]:
        by_scenario.setdefault(e["scenario"], e)
reports = int(sql("SELECT count(*) FROM user_reports"))
dups = int(sql("SELECT coalesce(sum(count), 0) FROM stats_hourly WHERE reason = 'duplicate'"))
outcomes = sql("SELECT coalesce(json_agg(json_build_object('c', category, 'o', outcome, 'r', reason, 'n', count)), '[]') FROM stats_hourly")
reqs = access(args.server)
statuses = collections.Counter(r["status"] for r in reqs)

checks = {}
checks["status_2xx"] = {"ok": bool(reqs) and all(s in (200, 201) for s in statuses), "detalle": dict(statuses)}
checks["eventos"] = {"ok": len(stored) == exp["events"], "detalle": f"{len(stored)} guardados de {exp['events']} enviados"}
missing = sorted(set(exp["scenarios"]) - set(by_scenario))
checks["escenarios"] = {"ok": not missing, "detalle": f"{len(exp['scenarios']) - len(missing)} de {len(exp['scenarios'])}"
                        + (f"; faltan {missing}" if missing else "")}
bad = []
for sc, want in exp["scenarios"].items():
    got = by_scenario.get(sc)
    if not got:
        continue
    lvl = LEVELS.get(want["level"], 4) if isinstance(want["level"], str) else 4
    if got["level"] != lvl:
        bad.append(f"{sc}: nivel {got['level']} en vez de {lvl}")
    for k in ("release", "environment", "user.id"):
        if want[k] and got["tags"].get(k) != want[k]:
            bad.append(f"{sc}: {k} = {got['tags'].get(k)!r}, el SDK mandó {want[k]!r}")
checks["campos"] = {"ok": not bad, "detalle": bad[:10] or "nivel, release, environment y user.id iguales a lo enviado"}
checks["feedback"] = {"ok": reports == exp["reports"], "detalle": f"{reports} guardados de {exp['reports']} enviados"}
checks["sin_reintentos"] = {"ok": dups == 0, "detalle": f"{dups} event_id repetidos"}
errs = sdk_errors(args.sdk)
checks["sdk_sin_errores"] = {"ok": not errs, "detalle": errs[:10]}
if args.server_429:
    r429 = access(args.server_429)
    e429 = sdk_errors(args.sdk_429)
    # El escenario manda, espera la respuesta, hace una pausa de 1 s y manda 3 eventos más. Lo que ya estaba en vuelo
    # antes del primer 429 cuenta como primera ráfaga; después de la pausa no debe llegar nada.
    first = r429[0]["at"] if r429 else 0
    late = [r for r in r429 if r["at"] - first > 700]
    checks["respeta_429"] = {
        "ok": bool(r429) and all(r["status"] == 429 for r in r429) and not late,
        "detalle": f"{len(r429) - len(late)} peticiones en la primera ráfaga (todas 429), {len(late)} después de la pausa"
                   + (f"; el SDK registró: {e429[:3]}" if e429 else ""),
    }

result = {
    "fuente": args.source,
    "corpus": os.path.basename(exp["corpus"] or "") or None,
    "fecha": datetime.datetime.now().isoformat(timespec="seconds"),
    "ok": all(c["ok"] for c in checks.values()),
    "checks": checks,
    "items_enviados": dict(exp["items"]),
    "resultados": json.loads(outcomes),
}
with open(args.out, "a") as f:
    f.write(json.dumps(result, ensure_ascii=False) + "\n")
mark = lambda c: "ok" if c["ok"] else "FALLA"
print(f"{args.source}: " + ", ".join(f"{k} {mark(v)}" for k, v in checks.items()))
for k, v in checks.items():
    if not v["ok"]:
        print(f"   {k}: {v['detalle']}")
