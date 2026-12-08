"""Compara dos grabaciones de compat/oauth/record.py (GlitchTip de referencia contra rabbit-tracer).

Uso: python3 -I compat/oauth/compare.py compat/diff/oauth-glitchtip-6.2.6.json <grabación de rabbit-tracer>
Sale con 1 si hay alguna diferencia sin explicar.

Normalización: host → `{host}`; client_id → `{cliente:N}`; secreto, tokens y códigos (64 hex) → `{hex64}` tras comprobar
el formato; `client_id_issued_at` → `{epoch}`; `?data=` del consentimiento → `{data}` (GlitchTip lo firma, rabbit-tracer
guarda el pedido con un id); en el texto de respuestas SSE solo se comparan los primeros 120 caracteres.

Divergencias aprobadas (BITACORA, fase 2): ver APROBADAS y CABECERAS_APROBADAS; las fechas dentro del texto de las
herramientas del MCP → `{fecha}` (la comparación de contenido de herramientas está en compat/mcp).
"""
import json
import re
import sys

HOSTS = re.compile(r"(localhost:7289|127\.0\.0\.1:7286)")
UUID = re.compile(r"[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}")
FECHA = re.compile(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?(\+00:00|Z)")
HEX64 = re.compile(r"\b[0-9a-f]{64}\b")
DATA = re.compile(r"(data(=|%3D))[A-Za-z0-9_\-:%]+")

# Cabeceras que difieren a propósito, por ruta: el MCP responde JSON en vez de un flujo SSE de un mensaje (divergencia
# de la fase 2, igual que en compat/mcp); las pantallas propias de consentimiento llevan `Cache-Control: no-store`.
CABECERAS_APROBADAS = {"/mcp": {"content-type", "cache-control"}, "/oauth/authorize/": {"cache-control"}}

# label → (status de GlitchTip, status de rabbit-tracer, motivo)
APROBADAS = {
    "mcp tras revocar el access": (200, 401, "revocar un access token lo invalida; en GlitchTip no hace nada"),
}


class Norm:
    def __init__(self):
        self.clients = {}

    def text(self, s):
        s = HOSTS.sub("{host}", s)
        s = DATA.sub(lambda m: m.group(1) + "{data}", s)
        s = UUID.sub(lambda m: self.clients.setdefault(m.group(0), "{cliente:%d}" % len(self.clients)), s)
        s = FECHA.sub("{fecha}", s)
        return HEX64.sub("{hex64}", s)

    def __call__(self, v):
        if isinstance(v, dict):
            out = {}
            for k, x in v.items():
                if k == "client_id_issued_at":
                    out[k] = "{epoch}" if isinstance(x, int) else x
                elif k == "client_secret":
                    out[k] = "{hex64}" if isinstance(x, str) and re.fullmatch(r"[0-9a-f]{64}", x) else x
                else:
                    out[k] = self(x)
            return out
        if isinstance(v, list):
            return [self(x) for x in v]
        if isinstance(v, str):
            return self.text(v)
        return v


def main():
    gt, rt = json.load(open(sys.argv[1])), json.load(open(sys.argv[2]))
    gn, rn = Norm(), Norm()
    rcalls = {c["label"]: c for c in rt["calls"]}
    problems, equal, approved = [], 0, 0
    for g in gt["calls"]:
        label = g["label"]
        r = rcalls.get(label)
        if r is None:
            problems.append((label, [("falta", None, None)]))
            continue
        gr, rr = g["response"], r["response"]
        if label in APROBADAS:
            gs, rs, why = APROBADAS[label]
            if (gr["status"], rr["status"]) == (gs, rs):
                approved += 1
                print(f"aprobada: {label}: {why}")
                continue
        diffs = []
        if gr["status"] != rr["status"]:
            diffs.append(("status", gr["status"], rr["status"]))
        gh, rh = gn(gr["headers"]), rn(rr["headers"])
        path = g["path"].split("?")[0].replace("http://localhost:7289", "")
        skip = CABECERAS_APROBADAS.get(path, set())
        for h in sorted((set(gh) | set(rh)) - skip):
            if gh.get(h) != rh.get(h):
                diffs.append((f"cabecera {h}", gh.get(h), rh.get(h)))
        gb, rb = gn(gr["body"]), rn(rr["body"])
        if gb != rb:
            diffs.append(("cuerpo", gb, rb))
        if diffs:
            problems.append((label, diffs))
        else:
            equal += 1
    for label, diffs in problems:
        print("DIFERENCIA:", label)
        for what, a, b in diffs:
            print(f"   {what}")
            print("     glitchtip:", json.dumps(a, ensure_ascii=False)[:500])
            print("     rabbit:   ", json.dumps(b, ensure_ascii=False)[:500])
    print(f"iguales: {equal}; aprobadas: {approved}; diferencias sin explicar: {len(problems)}")
    sys.exit(1 if problems else 0)


if __name__ == "__main__":
    main()
