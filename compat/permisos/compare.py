"""Compara dos grabaciones de compat/permisos/record.py (GlitchTip de referencia contra rabbit-tracer).

Uso: python3 -I compat/permisos/compare.py compat/diff/permisos-glitchtip-6.2.6.json <grabación de rabbit-tracer>
Sale con 1 si hay fugas en la grabación de rabbit-tracer o alguna diferencia.

Se compara el status y, en los errores, el cuerpo completo (con los ids de cada servidor cambiados por su nombre).
En las respuestas buenas se compara la forma: largo de la lista o claves del objeto; el contenido lo comparan
compat/rest y compat/mcp. En el MCP, lo mismo sobre el JSON del texto de la herramienta.
"""
import json
import sys


def ids_map(rec):
    out = {}
    for org, v in rec["ids"].items():
        for k in ("issue", "event", "event_sdk", "key", "project_id"):
            out[str(v[k])] = "{%s:%s}" % (org, k)
    return out


def replace(v, m):
    if isinstance(v, dict):
        return {replace(k, m): replace(x, m) for k, x in v.items()}
    if isinstance(v, list):
        return [replace(x, m) for x in v]
    if isinstance(v, str):
        for a, b in sorted(m.items(), key=lambda kv: -len(kv[0])):
            v = v.replace(a, b)
        return v
    return v


def shape(v):
    if isinstance(v, list):
        return ("lista", len(v))
    if isinstance(v, dict):
        return ("objeto", sorted(v))
    return ("valor", v)


def summary(call, m):
    body = call["body"]
    if call["method"] == "MCP":
        if not isinstance(body, dict):
            return (call["status"], replace(body, m))
        if "error" in body:
            return (call["status"], "rpc", replace(body["error"], m))
        res = body.get("result") or {}
        text = "".join(c.get("text", "") for c in res.get("content", []))
        try:
            inner = json.loads(text)
        except ValueError:
            return (call["status"], res.get("isError"), replace(text, m))
        if isinstance(inner, dict) and "error" in inner:
            return (call["status"], res.get("isError"), replace(inner, m))
        return (call["status"], res.get("isError"), shape(inner))
    if call["status"] >= 300:
        return (call["status"], replace(body, m))
    return (call["status"], shape(body))


def main():
    gt, rt = json.load(open(sys.argv[1])), json.load(open(sys.argv[2]))
    gm, rm = ids_map(gt), ids_map(rt)
    rcalls = {c["label"]: c for c in rt["calls"]}
    problems, equal = [], 0
    counts = {}
    for g in gt["calls"]:
        r = rcalls.get(g["label"])
        if r is None:
            problems.append((g["label"], "falta", None))
            continue
        a, b = summary(g, gm), summary(r, rm)
        key = (g["label"].split(" · ")[0], r["status"] if r["method"] != "MCP" else "mcp")
        counts[key] = counts.get(key, 0) + 1
        if a != b:
            problems.append((g["label"], a, b))
        else:
            equal += 1
    for f in rt["fugas"]:
        print("FUGA en rabbit-tracer:", f["label"], "→", f["marca"])
    if gt["fugas"]:
        print(f"(GlitchTip tiene {len(gt['fugas'])} fugas; no cuentan contra rabbit-tracer)")
        for f in gt["fugas"]:
            print("   glitchtip:", f["label"], "→", f["marca"])
    for label, a, b in problems:
        print("DIFERENCIA:", label)
        print("     glitchtip:", json.dumps(a, ensure_ascii=False)[:400])
        print("     rabbit:   ", json.dumps(b, ensure_ascii=False)[:400])
    print("status de rabbit-tracer por grupo:", {f"{k[0]} {k[1]}": n for k, n in sorted(counts.items(), key=str)})
    print(f"iguales: {equal}; fugas: {len(rt['fugas'])}; diferencias sin explicar: {len(problems)}")
    sys.exit(1 if problems or rt["fugas"] else 0)


if __name__ == "__main__":
    main()
