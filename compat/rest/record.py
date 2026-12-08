"""Graba respuestas de la API REST `/api/0/` de un servidor (GlitchTip o rabbit-tracer) sobre el conjunto de
compat/mcp/dataset.py: código, cabeceras de paginación y cuerpo.

Uso: python3 -I compat/rest/record.py --base http://127.0.0.1:7289 --out rest-glitchtip.json
Tokens (seed): b*64 usuario bench con todos los scopes; d*64 usuario bench solo org:read; c*64 usuario de «otra».
Las rutas se guardan con marcadores (`{issue:<título>}`, `{server:<id del SDK>}`, `{key:<proyecto>}`) para que
compare.py pueda cotejar servidores con ids distintos.
"""
import argparse
import json
import time
import urllib.error
import urllib.request

FULL, READ_ONLY, OTHER = "b" * 64, "d" * 64, "c" * 64
TOKENS = {FULL: "full", READ_ONLY: "org_read", OTHER: "otra", None: "ninguno", "x" * 64: "malo"}
HEADERS = ("content-type", "link", "x-hits", "x-max-hits", "x-sentry-direct-hit")


class Client:
    def __init__(self, base):
        self.base = base.rstrip("/")

    def req(self, token, method, path, body=None):
        headers = {"Accept": "application/json"}
        data = None
        if body is not None:
            data = json.dumps(body).encode()
            headers["Content-Type"] = "application/json"
        if token:
            headers["Authorization"] = f"Bearer {token}"
        r = urllib.request.Request(self.base + path, data=data, headers=headers, method=method)
        opener = urllib.request.build_opener(NoRedirect)
        try:
            with opener.open(r, timeout=30) as resp:
                status, hdrs, text = resp.status, resp.headers, resp.read().decode()
        except urllib.error.HTTPError as e:
            status, hdrs, text = e.code, e.headers, e.read().decode()
        try:
            parsed = json.loads(text) if text else None
        except ValueError:
            parsed = {"__texto__": text[:200]}
        return {"status": status, "headers": {h: hdrs.get(h) for h in HEADERS if hdrs.get(h) is not None},
                "body": parsed}


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a, **k):
        return None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", required=True)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()
    c = Client(args.base)

    for _ in range(120):
        issues = c.req(FULL, "GET", "/api/0/organizations/bench/issues/?limit=100")["body"]
        other = c.req(OTHER, "GET", "/api/0/organizations/otra/issues/?limit=100")["body"]
        if isinstance(issues, list) and len(issues) == 7 and len(other) == 1 and \
                sum(int(i["count"]) for i in issues) == 9:
            break
        time.sleep(0.5)
    else:
        raise SystemExit("el conjunto no terminó de procesarse")
    ids = {i["title"]: i["id"] for i in issues + other}
    keys = {p: c.req(FULL if p != "secreto" else OTHER, "GET",
                     f"/api/0/projects/{'otra' if p == 'secreto' else 'bench'}/{p}/keys/")["body"][0]["id"]
            for p in ("bench", "web-nandu", "secreto")}
    out = {"issue_ids": ids, "keys": keys, "calls": []}

    def sub(path):
        shown = path
        for t, i in sorted(ids.items(), key=lambda x: -len(x[1])):
            shown = shown.replace(f"/{i}/", f"/{{issue:{t}}}/")
        for p, k in keys.items():
            shown = shown.replace(k, f"{{key:{p}}}")
        return shown

    def rec(label, token, method, path, body=None, shown=None):
        out["calls"].append({"label": label, "token": TOKENS[token], "method": method,
                             "path": shown or sub(path), "body_in": body, "response": c.req(token, method, path, body)})

    V = ids["ValueError: invalid literal for int() with base 10: 'abc'"]
    K = ids["KeyError: 'precio'"]
    S = ids["dato secreto de otra organización"]

    rec("raíz sin token", None, "GET", "/api/0/")
    rec("raíz", FULL, "GET", "/api/0/")
    rec("raíz token malo", "x" * 64, "GET", "/api/0/")
    rec("ruta desconocida", FULL, "GET", "/api/0/nada/")
    rec("orgs sin token", None, "GET", "/api/0/organizations/")
    rec("orgs token malo", "x" * 64, "GET", "/api/0/organizations/")
    rec("orgs", FULL, "GET", "/api/0/organizations/")
    rec("orgs org:read", READ_ONLY, "GET", "/api/0/organizations/")
    rec("orgs otra", OTHER, "GET", "/api/0/organizations/")
    rec("org detalle", FULL, "GET", "/api/0/organizations/bench/")
    rec("org detalle org:read", READ_ONLY, "GET", "/api/0/organizations/bench/")
    rec("org ajena", FULL, "GET", "/api/0/organizations/otra/")
    rec("org inexistente", FULL, "GET", "/api/0/organizations/nope/")
    rec("proyectos", FULL, "GET", "/api/0/projects/")
    rec("proyectos org:read", READ_ONLY, "GET", "/api/0/projects/")
    rec("proyectos de org", FULL, "GET", "/api/0/organizations/bench/projects/")
    rec("proyectos de org ajena", FULL, "GET", "/api/0/organizations/otra/projects/")
    rec("proyecto", FULL, "GET", "/api/0/projects/bench/web-nandu/")
    rec("proyecto ajeno", FULL, "GET", "/api/0/projects/otra/secreto/")
    rec("proyecto org:read", READ_ONLY, "GET", "/api/0/projects/bench/bench/")
    rec("llaves", FULL, "GET", "/api/0/projects/bench/bench/keys/")
    rec("llave", FULL, "GET", f"/api/0/projects/bench/bench/keys/{keys['bench']}/")
    rec("llaves ajenas", FULL, "GET", "/api/0/projects/otra/secreto/keys/")
    rec("llaves org:read", READ_ONLY, "GET", "/api/0/projects/bench/bench/keys/")

    base = "/api/0/organizations/bench/issues/"
    for label, q in [
        ("issues", ""), ("issues -last_seen", "?sort=-last_seen"), ("issues first_seen", "?sort=first_seen"),
        ("issues -count", "?sort=-count"), ("issues priority", "?sort=priority"), ("issues sort malo", "?sort=nombre"),
        ("issues limit 2", "?sort=-last_seen&limit=2"), ("issues limit 500", "?limit=500"),
        ("issues query is:unresolved", "?query=is%3Aunresolved"), ("issues level", "?query=level%3Awarning"),
        ("issues tag", "?query=customer%3Aacme&sort=-last_seen"), ("issues texto", "?query=ValueError"),
        ("issues comodín", "?query=Fall%2A"), ("issues environment", "?environment=staging"),
        ("issues project", "?project=2"), ("issues id", f"?id={V}&id={K}&sort=first_seen"),
        ("issues evento sdk", "?query=a1b2c3d4e5f64890abcdef1234567890"),
        ("issues start", "?start=now-30d&sort=first_seen"), ("issues fecha mala", "?start=ayer"),
    ]:
        rec(label, FULL, "GET", base + q)
    first = c.req(FULL, "GET", base + "?sort=-last_seen&limit=2")["headers"].get("link", "")
    nxt = [p for p in first.split(", ") if 'rel="next"' in p]
    if nxt:
        url = nxt[0].split(">")[0].lstrip("<")
        path = url[url.index("/api/0/"):]
        rec("issues página 2", FULL, "GET", path, shown="{link next de issues limit 2}")
        second = c.req(FULL, "GET", path)["headers"].get("link", "")
        prev = [p for p in second.split(", ") if 'rel="previous"' in p and 'results="true"' in p]
        if prev:
            url = prev[0].split(">")[0].lstrip("<")
            rec("issues página 2 previous", FULL, "GET", url[url.index("/api/0/"):],
                shown="{link previous de issues página 2}")
    rec("issues org:read", READ_ONLY, "GET", base)
    rec("issues org ajena", FULL, "GET", "/api/0/organizations/otra/issues/")
    rec("issues de proyecto", FULL, "GET", "/api/0/projects/bench/bench/issues/?sort=-last_seen")
    rec("issues de proyecto ajeno", FULL, "GET", "/api/0/projects/otra/secreto/issues/")

    for title, i in sorted(ids.items()):
        tok = OTHER if i == S else FULL
        rec(f"issue {title}", tok, "GET", f"/api/0/issues/{i}/")
        rec(f"eventos {title}", tok, "GET", f"/api/0/issues/{i}/events/")
        rec(f"último evento {title}", tok, "GET", f"/api/0/issues/{i}/events/latest/")
    rec("issue de org", FULL, "GET", f"/api/0/organizations/bench/issues/{V}/")
    rec("issue de org equivocada", FULL, "GET", f"/api/0/organizations/otra/issues/{V}/")
    rec("issue ajena", FULL, "GET", f"/api/0/issues/{S}/")
    rec("eventos ajenos", FULL, "GET", f"/api/0/issues/{S}/events/")
    rec("issue inexistente", FULL, "GET", "/api/0/issues/999999/")
    rec("issue org:read", READ_ONLY, "GET", f"/api/0/issues/{V}/")
    rec("eventos de org", FULL, "GET", f"/api/0/organizations/bench/issues/{V}/events/?limit=2")
    rec("evento por id sdk", FULL, "GET", f"/api/0/issues/{V}/events/a1b2c3d4e5f64890abcdef1234567891/")
    rec("evento por id sdk con guiones", FULL, "GET",
        f"/api/0/issues/{V}/events/a1b2c3d4-e5f6-4890-abcd-ef1234567892/")
    rec("evento de otra issue", FULL, "GET", f"/api/0/issues/{K}/events/a1b2c3d4e5f64890abcdef1234567891/")
    rec("eventos de proyecto", FULL, "GET", "/api/0/projects/bench/bench/events/")
    rec("evento de proyecto", FULL, "GET", "/api/0/projects/bench/bench/events/c1b2c3d4e5f64890abcdef1234567890/")
    rec("evento de proyecto ajeno", FULL, "GET",
        "/api/0/projects/otra/secreto/events/f1b2c3d4e5f64890abcdef1234567890/")
    rec("evento json", FULL, "GET",
        f"/api/0/organizations/bench/issues/{V}/events/a1b2c3d4e5f64890abcdef1234567890/json/")

    for label, i, body in [
        ("resolver en release", V, {"status": "resolved", "statusDetails": {"inRelease": "1.1.0"}}),
        ("ignorar", K, {"status": "ignored"}),
        ("resolver en la siguiente", K, {"status": "resolved", "statusDetails": {"inNextRelease": True}}),
        ("estado malo", V, {"status": "closed"}),
        ("resolver sin token de escritura", V, {"status": "resolved"}),
        ("resolver ajena", S, {"status": "resolved"}),
    ]:
        tok = READ_ONLY if "sin token" in label else FULL
        rec(label, tok, "PUT", f"/api/0/issues/{i}/", body)
    rec("issues is:resolved", FULL, "GET", base + "?query=is%3Aresolved&sort=-last_seen")
    rec("reabrir por org", FULL, "PUT", f"/api/0/organizations/bench/issues/{V}/", {"status": "unresolved"})
    rec("issue reabierta", FULL, "GET", f"/api/0/issues/{V}/")

    with open(args.out, "w") as f:
        json.dump(out, f, ensure_ascii=False, indent=1)
    print(f"{len(out['calls'])} llamadas grabadas en {args.out}")


if __name__ == "__main__":
    main()
