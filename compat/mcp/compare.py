"""Compara dos grabaciones de record.py (GlitchTip de referencia contra rabbit-tracer).

Uso: python3 -I compat/mcp/compare.py compat/diff/mcp-glitchtip-6.2.6.json <grabación de rabbit-tracer>
Sale con 1 si hay alguna diferencia sin explicar.

Normalización (lo único que se permite distinto):
- ids de issues → `{issue:<título>}`; id del servidor de un evento → `{server:<eventId>}`; eventId generado por el
  servidor (CSP) → `{uuid}`;
- `firstSeen`, `lastSeen` y `dateCreated` → `{fecha}`, después de comprobar el formato de `isoformat()`;
- listas pedidas sin `sort`: GlitchTip no ordena; se comparan como conjunto.
Lo demás se compara tal cual, con el orden de las claves, y el texto crudo debe ser `json.dumps` de Python.
"""
import json
import re
import sys

ISO = re.compile(r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d{6})?\+00:00$")
HEX32 = re.compile(r"^[0-9a-f]{32}$")
DATASET_IDS = re.compile(r"^[a-f][0-9]b2c3d4e5f6[0-9a-f]{20}$")

# Divergencias aprobadas (PLAN 3.13 y BITACORA, fase 2).
DIVERGENCIAS = {
    "serverInfo": "rabbit-tracer se identifica como tal (nombre y versión propios)",
    "instructions": "el texto dice rabbit-tracer en lugar de GlitchTip; el aviso de seguridad es idéntico",
    "descripción get_event": "«GlitchTip UUIDv7» pasa a «Server UUIDv7» (no se usa el nombre de GlitchTip)",
}


def _priority(i):
    import datetime
    import math
    t = datetime.datetime.fromisoformat(i["lastSeen"]).timestamp()
    return math.log10(i["count"]) + t / 300000.0


SORT_KEYS = {
    s: f for k, f in {
        "last_seen": lambda i: i["lastSeen"], "first_seen": lambda i: i["firstSeen"],
        "count": lambda i: i["count"], "priority": _priority}.items() for s in (k, "-" + k)
}


def normalize(v, ids, path=""):
    if isinstance(v, dict):
        out = {}
        for k, x in v.items():
            # Un reporte CSP no trae hora: su `timestamp` es la de llegada.
            if (k in ("firstSeen", "lastSeen", "dateCreated") or (k == "timestamp" and v.get("type") == "csp")) \
                    and isinstance(x, str):
                if not ISO.match(x):
                    raise ValueError(f"{path}.{k}: formato de fecha inválido {x!r}")
                out[k] = "{fecha}"
            elif k in ("id", "issueId") and isinstance(x, str) and x.isdigit() and (
                    k == "issueId" or "title" in v):
                out[k] = ids.get(int(x), x)
            elif k == "id" and isinstance(x, str) and HEX32.match(x) and "eventId" in v:
                out[k] = "{server:" + v["eventId"] + "}" if DATASET_IDS.match(v["eventId"]) else "{server}"
            elif k == "eventId" and isinstance(x, str) and not DATASET_IDS.match(x):
                out[k] = "{uuid}"
            else:
                out[k] = normalize(x, ids, f"{path}.{k}")
        return out
    if isinstance(v, list):
        return [normalize(x, ids, path) for x in v]
    return v


def load(path):
    d = json.load(open(path))
    ids = {i: "{issue:" + t + "}" for t, i in d["issue_ids"].items()}
    return d, ids


def main():
    gt, gt_ids = load(sys.argv[1])
    rt, rt_ids = load(sys.argv[2])
    problems, approved, equal = [], [], 0

    # initialize y tools/list
    gi, ri = gt["initialize"], rt["initialize"]
    for k in ("protocolVersion", "capabilities"):
        if gi[k] != ri[k]:
            problems.append(("initialize", k, gi[k], ri[k]))
    approved += ["serverInfo", "instructions"]
    gtools = {t["name"]: t for t in gt["tools"]["tools"]}
    rtools = {t["name"]: t for t in rt["tools"]["tools"]}
    if list(gtools) != list(rtools):
        problems.append(("tools/list", "nombres", list(gtools), list(rtools)))
    for name, t in gtools.items():
        r = rtools.get(name, {})
        for k in ("inputSchema", "outputSchema"):
            if t.get(k) != r.get(k):
                problems.append(("tools/list", f"{name}.{k}", t.get(k), r.get(k)))
        if t["description"] != r.get("description"):
            if name == "get_event":
                approved.append("descripción get_event")
            else:
                problems.append(("tools/list", f"{name}.description", t["description"], r.get("description")))
    for k in ("sin_token", "token_malo"):
        g, r = gt[k], rt[k]
        gw = re.sub(r'resource_metadata="[^"]*"', 'resource_metadata="{base}"', g["www_authenticate"] or "")
        rw = re.sub(r'resource_metadata="[^"]*"', 'resource_metadata="{base}"', r["www_authenticate"] or "")
        if (g["status"], g["body"], gw) != (r["status"], r["body"], rw):
            problems.append((k, "401", g, r))
        else:
            equal += 1

    rcalls = {c["label"]: c for c in rt["calls"]}
    for g in gt["calls"]:
        label = g["label"]
        r = rcalls.get(label)
        if r is None:
            problems.append((label, "falta", None, None))
            continue
        gr, rr = g["result"], r["result"]
        if gr.get("isError") or rr.get("isError"):
            gt_text, rt_text = gr.get("text") or "", rr.get("text") or ""
            if gr.get("isError") == rr.get("isError") and gt_text == rt_text:
                equal += 1
            else:
                problems.append((label, "isError", gt_text, rt_text))
            continue
        gtext, rtext = gr["text"], rr["text"]
        try:
            gv, rv = json.loads(gtext), json.loads(rtext)
        except ValueError:
            problems.append((label, "json", gtext, rtext))
            continue
        if rtext != json.dumps(rv):
            problems.append((label, "formato json.dumps", None, rtext[:300]))
            continue
        if rr.get("structured") != {"result": rtext}:
            problems.append((label, "structuredContent", gr.get("structured"), rr.get("structured")))
            continue
        try:
            gn, rn = normalize(gv, gt_ids), normalize(rv, rt_ids)
        except ValueError as e:
            problems.append((label, "fecha", None, str(e)))
            continue
        sort = g["args"].get("sort") if g["tool"] == "list_issues" else None
        if isinstance(gn, list) and g["tool"] == "list_issues" and sort not in SORT_KEYS:
            gn = sorted(gn, key=json.dumps)
            rn = sorted(rn, key=json.dumps)
        elif isinstance(gn, list) and sort in SORT_KEYS:
            # Los empates no tienen orden definido en GlitchTip: se comparan los grupos de empate como conjuntos y se
            # comprueba que el orden de rabbit-tracer respeta la clave con sus propios valores.
            gk = [SORT_KEYS[sort](x) for x in gv]
            rk = [SORT_KEYS[sort](x) for x in rv]
            desc = sort.startswith("-")
            if rk != sorted(rk, reverse=desc):
                problems.append((label, "orden", gk, rk))
                continue
            gn = sorted(gn, key=json.dumps)
            rn = sorted(rn, key=json.dumps)
        if gn == rn and json.dumps(gn) == json.dumps(rn):
            equal += 1
        else:
            problems.append((label, "valor", gn, rn))

    print(f"iguales: {equal}; divergencias aprobadas: {len(approved)} ({', '.join(sorted(set(approved)))}); "
          f"diferencias sin explicar: {len(problems)}")
    for label, what, a, b in problems:
        print(f"\n## {label} [{what}]")
        if a is not None or b is not None:
            ga, rb = json.dumps(a, ensure_ascii=False), json.dumps(b, ensure_ascii=False)
            # Primer punto donde difieren.
            i = next((n for n, (x, y) in enumerate(zip(ga, rb)) if x != y), min(len(ga), len(rb)))
            print("  GlitchTip:", ga[max(0, i - 150): i + 250])
            print("  rabbit   :", rb[max(0, i - 150): i + 250])
    sys.exit(1 if problems else 0)


if __name__ == "__main__":
    main()
