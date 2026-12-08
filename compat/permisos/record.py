"""Matriz de aislamiento y scopes (PLAN 8, fase 2): cada ruta de /api/0/ y cada herramienta del MCP, llamada
1) con el token de la otra organización sobre recursos ajenos (en las dos direcciones, y mezclando ruta propia con id
   ajeno), y
2) con tokens a los que les falta un scope (sin org:*, sin project:*, sin event:*, sin event:write).

Graba lo mismo en GlitchTip y en rabbit-tracer (compare.py los compara) y, aparte del oráculo, revisa que ninguna
respuesta de una llamada cruzada contenga datos de la organización víctima (títulos, shortId, nombres de proyecto,
mensajes): si aparece uno, la grabación lo marca en `fugas` y el comparador falla aunque GlitchTip haga lo mismo.

Uso: python3 -I compat/permisos/record.py --base http://127.0.0.1:7286 --out permisos.json
Los tokens extra se crean con run.sh (rabbit-tracer) y con seed_glitchtip.py (GlitchTip).
"""
import argparse
import json
import urllib.error
import urllib.request

FULL, OTHER = "b" * 64, "c" * 64
# Tokens del usuario bench con todo menos una familia de scopes.
SIN = {"sin org": "e" * 64, "sin project": "f" * 64, "sin event": "a" * 64, "sin event:write": "9" * 64}


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a, **k):
        return None


class Client:
    def __init__(self, base):
        self.base = base.rstrip("/")
        self.opener = urllib.request.build_opener(NoRedirect)

    def raw(self, token, method, path, body=None, accept="application/json"):
        headers = {"Accept": accept, "Authorization": f"Bearer {token}"}
        data = None
        if body is not None:
            data = json.dumps(body).encode()
            headers["Content-Type"] = "application/json"
        r = urllib.request.Request(self.base + path, data=data, headers=headers, method=method)
        try:
            with self.opener.open(r, timeout=30) as resp:
                status, ctype, text = resp.status, resp.headers.get("content-type") or "", resp.read().decode()
        except urllib.error.HTTPError as e:
            status, ctype, text = e.code, e.headers.get("content-type") or "", e.read().decode()
        if ctype.startswith("text/event-stream"):
            text = "".join(l[5:].strip() for l in text.splitlines() if l.startswith("data:"))
        return status, text

    def get(self, token, path):
        status, text = self.raw(token, "GET", path)
        assert status == 200, (path, status, text[:200])
        return json.loads(text)

    def tool(self, token, name, arguments):
        body = {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}}
        return self.raw(token, "POST", "/mcp", body, accept="application/json, text/event-stream")


def org_data(c, token, org):
    """Ids y marcas de texto de una organización, leídos con su propio token."""
    issues = c.get(token, f"/api/0/organizations/{org}/issues/?limit=100")
    projects = c.get(token, f"/api/0/organizations/{org}/projects/")
    issue = issues[0]
    project = next(p for p in projects if p["slug"] == issue["project"]["slug"])
    events = c.get(token, f"/api/0/issues/{issue['id']}/events/")
    keys = c.get(token, f"/api/0/projects/{org}/{project['slug']}/keys/")
    marks = {p["name"] for p in projects} | {i["title"] for i in issues} | {i["shortId"] for i in issues}
    marks |= {k["public"] for k in keys}
    return {
        "org": org,
        "project": project["slug"],
        "project_id": str(project["id"]),
        "issue": issue["id"],
        "event": events[0]["id"],
        "event_sdk": events[0].get("eventID") or events[0]["event_id"],
        "key": keys[0]["id"],
        # El slug de la organización sale en los mensajes de error («Organization 'x' not found»): no es marca.
        "marks": sorted(m for m in marks if len(m) >= 5 and m != org),
    }


def routes(v):
    """Las rutas de /api/0/ con los ids de `v`: (nombre, método, ruta, cuerpo)."""
    o, p, i, e, k = v["org"], v["project"], v["issue"], v["event"], v["key"]
    return [
        ("org", "GET", f"/api/0/organizations/{o}/", None),
        ("proyectos de org", "GET", f"/api/0/organizations/{o}/projects/", None),
        ("issues de org", "GET", f"/api/0/organizations/{o}/issues/", None),
        ("issue de org", "GET", f"/api/0/organizations/{o}/issues/{i}/", None),
        ("actualizar issue de org", "PUT", f"/api/0/organizations/{o}/issues/{i}/", {"status": "resolved"}),
        ("eventos de issue de org", "GET", f"/api/0/organizations/{o}/issues/{i}/events/", None),
        ("evento de issue de org", "GET", f"/api/0/organizations/{o}/issues/{i}/events/{e}/", None),
        ("último evento de issue de org", "GET", f"/api/0/organizations/{o}/issues/{i}/events/latest/", None),
        ("json de evento", "GET", f"/api/0/organizations/{o}/issues/{i}/events/{e}/json/", None),
        ("proyecto", "GET", f"/api/0/projects/{o}/{p}/", None),
        ("llaves", "GET", f"/api/0/projects/{o}/{p}/keys/", None),
        ("llave", "GET", f"/api/0/projects/{o}/{p}/keys/{k}/", None),
        ("issues de proyecto", "GET", f"/api/0/projects/{o}/{p}/issues/", None),
        ("eventos de proyecto", "GET", f"/api/0/projects/{o}/{p}/events/", None),
        ("evento de proyecto", "GET", f"/api/0/projects/{o}/{p}/events/{e}/", None),
        ("issue", "GET", f"/api/0/issues/{i}/", None),
        ("actualizar issue", "PUT", f"/api/0/issues/{i}/", {"status": "resolved"}),
        ("eventos de issue", "GET", f"/api/0/issues/{i}/events/", None),
        ("evento de issue", "GET", f"/api/0/issues/{i}/events/{e}/", None),
        ("evento de issue por id del sdk", "GET", f"/api/0/issues/{i}/events/{v['event_sdk']}/", None),
        ("último evento de issue", "GET", f"/api/0/issues/{i}/events/latest/", None),
    ]


GLOBAL = [
    ("organizaciones", "GET", "/api/0/organizations/", None),
    ("proyectos", "GET", "/api/0/projects/", None),
]


def tools(v):
    o, i = v["org"], v["issue"]
    return [
        ("list_organizations", {}),
        ("list_projects", {"organization_slug": o}),
        ("list_issues", {"organization_slug": o}),
        ("list_issues con proyecto", {"organization_slug": o, "project_slug": v["project"]}),
        ("get_issue", {"issue_id": int(i)}),
        ("get_latest_event", {"issue_id": int(i)}),
        ("get_event", {"event_id": v["event_sdk"]}),
        ("get_event con org", {"event_id": v["event_sdk"], "organization_slug": o}),
        ("update_issue", {"issue_id": int(i), "status": "resolved"}),
        ("list_alerts", {"organization_slug": o}),
        ("list_monitors", {"organization_slug": o}),
        ("list_transaction_groups", {"organization_slug": o}),
        ("get_transaction_group", {"organization_slug": o, "group_id": 1}),
        ("list_transaction_spans", {"organization_slug": o, "group_id": 1}),
        ("list_span_groups", {"organization_slug": o}),
        ("detect_n_plus_one", {"organization_slug": o}),
        ("get_transaction_trend", {"organization_slug": o, "group_id": 1}),
        ("list_logs", {"organization_slug": o}),
        ("get_log", {"organization_slug": o, "log_id": "0191e3a2-7a4c-7d38-9a55-2c4ff4fa1b2c"}),
    ]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", required=True)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()
    c = Client(args.base)
    bench, otra = org_data(c, FULL, "bench"), org_data(c, OTHER, "otra")
    calls, leaks = [], []

    def rec(group, caller, token, label, method, path, body=None, victim=None, tool=None):
        if tool:
            status, text = c.tool(token, tool[0].split(" ")[0], tool[1])
        else:
            status, text = c.raw(token, method, path, body)
        try:
            parsed = json.loads(text) if text else None
        except ValueError:
            parsed = {"__texto__": text[:200]}
        if victim:
            for m in victim["marks"]:
                if m in text:
                    leaks.append({"label": f"{group} · {caller} · {label}", "marca": m})
        calls.append({"label": f"{group} · {caller} · {label}", "method": method, "path": path, "status": status,
                      "body": parsed})

    # 1) Aislamiento: el token de una organización sobre los recursos de la otra, y ruta propia con id ajeno.
    for caller, token, victim in (("otra→bench", OTHER, bench), ("bench→otra", FULL, otra)):
        for label, method, path, body in routes(victim):
            rec("aislamiento", caller, token, label, method, path, body, victim)
        for label, method, path, body in GLOBAL:
            rec("aislamiento", caller, token, label, method, path, body, victim)
        for name, arguments in tools(victim):
            rec("aislamiento", caller, token, name, "MCP", name, victim=victim, tool=(name, arguments))
    mixed = {**bench, "issue": otra["issue"], "event": otra["event"], "event_sdk": otra["event_sdk"], "key": otra["key"]}
    for label, method, path, body in routes(mixed):
        rec("aislamiento", "bench con ids de otra", FULL, label, method, path, body, otra)
    for name, arguments in tools(mixed):
        rec("aislamiento", "bench con ids de otra", FULL, name, "MCP", name, victim=otra, tool=(name, arguments))

    # 2) Scopes: cada ruta y herramienta de bench con un token de bench al que le falta una familia de scopes.
    for caller, token in SIN.items():
        for label, method, path, body in routes(bench) + GLOBAL:
            rec("scopes", caller, token, label, method, path, body)
        for name, arguments in tools(bench):
            rec("scopes", caller, token, name, "MCP", name, tool=(name, arguments))

    with open(args.out, "w") as f:
        json.dump({"calls": calls, "fugas": leaks, "ids": {"bench": bench, "otra": otra}}, f, ensure_ascii=False,
                  indent=1)
    print(f"{len(calls)} llamadas grabadas en {args.out}; fugas: {len(leaks)}")


if __name__ == "__main__":
    main()
