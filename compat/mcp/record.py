"""Graba las respuestas del MCP de un servidor (GlitchTip o rabbit-tracer) sobre el conjunto de dataset.py.

Uso: python3 -I compat/mcp/record.py --base http://127.0.0.1:7289 --out mcp-glitchtip.json
Tokens (seed): b*64 usuario bench con todos los scopes; d*64 usuario bench solo org:read; c*64 usuario de «otra».
Los ids de issues y eventos cambian entre servidores: cada llamada guarda los argumentos con marcadores
(`{issue:<título>}`, `{event:<event_id>}`) y compare.py sustituye los ids reales por esos marcadores.
"""
import argparse
import json
import urllib.error
import urllib.request

FULL, READ_ONLY, OTHER = "b" * 64, "d" * 64, "c" * 64


class Client:
    def __init__(self, base):
        self.base = base.rstrip("/")
        self.next_id = 0

    def rpc(self, token, method, params=None, raw=False):
        self.next_id += 1
        body = {"jsonrpc": "2.0", "id": self.next_id, "method": method}
        if params is not None:
            body["params"] = params
        headers = {"Content-Type": "application/json", "Accept": "application/json, text/event-stream"}
        if token:
            headers["Authorization"] = f"Bearer {token}"
        req = urllib.request.Request(self.base + "/mcp", data=json.dumps(body).encode(), headers=headers,
                                     method="POST")
        try:
            with urllib.request.urlopen(req, timeout=30) as r:
                status, ctype, text = r.status, r.headers.get("content-type", ""), r.read().decode()
                hdrs = dict(r.headers)
        except urllib.error.HTTPError as e:
            status, ctype, text, hdrs = e.code, e.headers.get("content-type", ""), e.read().decode(), dict(e.headers)
        if raw:
            return {"status": status, "content_type": ctype, "www_authenticate": hdrs.get("www-authenticate"),
                    "body": text}
        if ctype.startswith("text/event-stream"):
            data = [l[5:].strip() for l in text.splitlines() if l.startswith("data:")]
            text = data[-1] if data else ""
        return json.loads(text)

    def call(self, token, name, args):
        r = self.rpc(token, "tools/call", {"name": name, "arguments": args})
        if "error" in r:
            return {"rpc_error": r["error"]}
        res = r["result"]
        content = res.get("content") or []
        return {"text": content[0]["text"] if content else None, "isError": res.get("isError", False),
                "structured": res.get("structuredContent")}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", required=True)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()
    c = Client(args.base)
    out = {"initialize": c.rpc(FULL, "initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                                     "clientInfo": {"name": "rt-compat", "version": "1"}})["result"]}
    out["tools"] = c.rpc(FULL, "tools/list")["result"]
    out["sin_token"] = c.rpc(None, "tools/list", raw=True)
    out["token_malo"] = c.rpc("x" * 64, "tools/list", raw=True)

    # Ids reales para resolver marcadores. La ingesta es asíncrona: se espera a que estén las 8 issues del conjunto.
    import time
    for _ in range(120):
        issues = json.loads(c.call(FULL, "list_issues", {"organization_slug": "bench", "limit": 100})["text"])
        other = json.loads(c.call(OTHER, "list_issues", {"organization_slug": "otra", "limit": 100})["text"])
        if len(issues) == 7 and len(other) == 1 and sum(i["count"] for i in issues) == 9:
            break
        time.sleep(0.5)
    else:
        raise SystemExit(f"el conjunto no terminó de procesarse: {len(issues)} + {len(other)} issues")
    ids = {i["title"]: int(i["id"]) for i in issues + other}
    out["issue_ids"] = ids
    calls = []
    out["calls"] = calls

    def rec(label, token, name, a, shown=None):
        calls.append({"label": label, "token": {FULL: "full", READ_ONLY: "org_read", OTHER: "otra"}[token],
                      "tool": name, "args": shown if shown is not None else a, "result": c.call(token, name, a)})

    def iss(title):
        return ids[title], f"{{issue:{title}}}"

    rec("orgs", FULL, "list_organizations", {})
    rec("orgs otra", OTHER, "list_organizations", {})
    rec("projects", FULL, "list_projects", {"organization_slug": "bench"})
    rec("projects ajena", FULL, "list_projects", {"organization_slug": "otra"})
    rec("projects inexistente", FULL, "list_projects", {"organization_slug": "nope"})
    for label, a in [
        ("issues -last_seen", {"sort": "-last_seen"}), ("issues first_seen", {"sort": "first_seen"}),
        ("issues -count", {"sort": "-count"}), ("issues count", {"sort": "count"}),
        ("issues -priority", {"sort": "-priority"}), ("issues sort malo", {"sort": "nombre"}),
        ("issues limit 0", {"limit": 0}), ("issues limit 2", {"sort": "-last_seen", "limit": 2}),
        ("issues limit 1000", {"sort": "-last_seen", "limit": 1000}),
        ("issues web", {"project_slug": "web-nandu", "sort": "-last_seen"}),
        ("issues proyecto inexistente", {"project_slug": "nope", "sort": "-last_seen"}),
        ("issues is:unresolved", {"query": "is:unresolved", "sort": "-last_seen"}),
        ("issues level:warning", {"query": "level:warning", "sort": "-last_seen"}),
        ("issues tag", {"query": "customer:acme", "sort": "-last_seen"}),
        ("issues has:", {"query": "has:customer", "sort": "-last_seen"}),
        ("issues texto", {"query": "ValueError", "sort": "-last_seen"}),
        ("issues comodín", {"query": "Fall*", "sort": "-last_seen"}),
        ("issues comillas", {"query": "\"niño\"", "sort": "-last_seen"}),
        ("issues tag + texto", {"query": "customer:acme cotizar", "sort": "-last_seen"}),
        ("issues is:Unresolved", {"query": "is:Unresolved", "sort": "-last_seen"}),
        ("issues environment", {"environment": "staging", "sort": "-last_seen"}),
        ("issues start/end", {"start": "2026-12-02T00:00:00Z", "end": "2026-12-05T00:00:00", "sort": "first_seen"}),
        ("issues start relativo", {"start": "now-30d", "sort": "first_seen"}),
        ("issues fecha mala", {"start": "ayer"}),
    ]:
        rec(label, FULL, "list_issues", {"organization_slug": "bench", **a})
    rec("issues org ajena", FULL, "list_issues", {"organization_slug": "otra", "sort": "-last_seen"})
    rec("issues org inexistente", FULL, "list_issues", {"organization_slug": "nope"})

    for title in sorted(ids):
        i, mark = iss(title)
        tok = OTHER if title in {x["title"] for x in other} else FULL
        rec(f"issue {title}", tok, "get_issue", {"issue_id": i}, {"issue_id": mark})
        rec(f"último evento {title}", tok, "get_latest_event", {"issue_id": i}, {"issue_id": mark})
    secret_title = other[0]["title"]
    i, mark = iss(secret_title)
    rec("issue ajena", FULL, "get_issue", {"issue_id": i}, {"issue_id": mark})
    rec("último evento ajeno", FULL, "get_latest_event", {"issue_id": i}, {"issue_id": mark})
    rec("issue inexistente", FULL, "get_issue", {"issue_id": 999999})
    rec("último evento inexistente", FULL, "get_latest_event", {"issue_id": 999999})

    for label, eid, org in [
        ("evento sdk", "a1b2c3d4e5f64890abcdef1234567890", None),
        ("evento sdk con guiones", "a1b2c3d4-e5f6-4890-abcd-ef1234567891", None),
        ("evento sdk con org", "c1b2c3d4e5f64890abcdef1234567890", "bench"),
        ("evento sdk org equivocada", "c1b2c3d4e5f64890abcdef1234567890", "otra"),
        ("evento web", "e1b2c3d4e5f64890abcdef1234567890", None),
        ("evento ajeno", "f1b2c3d4e5f64890abcdef1234567890", None),
        ("evento inexistente", "00000000000000000000000000000000", None),
        ("evento sdk que parece v7", "a1b2c3d4e5f67890abcdef1234567890", None),
        ("evento id malo", "xyz", None),
    ]:
        a = {"event_id": eid}
        if org:
            a["organization_slug"] = org
        rec(label, FULL, "get_event", a)
    latest = json.loads(c.call(FULL, "get_latest_event", {"issue_id": ids[
        "ValueError: invalid literal for int() with base 10: 'abc'"]})["text"])
    rec("evento por id del servidor", FULL, "get_event", {"event_id": latest["id"]}, {"event_id": "{server_id}"})

    v, vmark = iss("ValueError: invalid literal for int() with base 10: 'abc'")
    k, kmark = iss("KeyError: 'precio'")
    for label, a, shown in [
        ("resolver en release", {"issue_id": v, "status": "resolved", "in_release": "1.1.0"},
         {"issue_id": vmark, "status": "resolved", "in_release": "1.1.0"}),
        ("ignorar", {"issue_id": k, "status": "ignored"}, {"issue_id": kmark, "status": "ignored"}),
        ("resolver en la siguiente", {"issue_id": k, "status": "resolved", "in_next_release": True},
         {"issue_id": kmark, "status": "resolved", "in_next_release": True}),
        ("resolver release inexistente", {"issue_id": v, "status": "resolved", "in_release": "9.9.9"},
         {"issue_id": vmark, "status": "resolved", "in_release": "9.9.9"}),
        ("estado malo", {"issue_id": v, "status": "closed"}, {"issue_id": vmark, "status": "closed"}),
        ("update inexistente", {"issue_id": 999999, "status": "resolved"}, None),
    ]:
        rec(label, FULL, "update_issue", a, shown)
    rec("issues is:resolved", FULL, "list_issues", {"organization_slug": "bench", "query": "is:resolved",
                                                    "sort": "-last_seen"})
    rec("issues is:ignored", FULL, "list_issues", {"organization_slug": "bench", "query": "is:ignored"})
    rec("reabrir", FULL, "update_issue", {"issue_id": v, "status": "unresolved"}, {"issue_id": vmark,
                                                                                    "status": "unresolved"})
    rec("issue reabierta", FULL, "get_issue", {"issue_id": v}, {"issue_id": vmark})
    rec("update ajeno", FULL, "update_issue", {"issue_id": ids[secret_title], "status": "resolved"},
        {"issue_id": f"{{issue:{secret_title}}}", "status": "resolved"})

    for label, name, a in [
        ("alertas", "list_alerts", {"organization_slug": "bench"}),
        ("alertas proyecto", "list_alerts", {"organization_slug": "bench", "project_slug": "bench"}),
        ("alertas org inexistente", "list_alerts", {"organization_slug": "nope"}),
        ("monitores", "list_monitors", {"organization_slug": "bench"}),
        ("transacciones", "list_transaction_groups", {"organization_slug": "bench"}),
        ("transacciones org inexistente", "list_transaction_groups", {"organization_slug": "nope"}),
        ("transacción inexistente", "get_transaction_group", {"organization_slug": "bench", "group_id": 1}),
        ("spans de transacción", "list_transaction_spans", {"organization_slug": "bench", "group_id": 1}),
        ("span groups", "list_span_groups", {"organization_slug": "bench"}),
        ("n+1", "detect_n_plus_one", {"organization_slug": "bench"}),
        ("tendencia", "get_transaction_trend", {"organization_slug": "bench", "group_id": 1}),
        ("logs", "list_logs", {"organization_slug": "bench"}),
        ("logs fecha mala", "list_logs", {"organization_slug": "bench", "start": "ayer"}),
        ("log inexistente", "get_log", {"organization_slug": "bench", "log_id": "019c4a0a-c93a-75f0-a26e-f22012159759"}),
        ("log id malo", "get_log", {"organization_slug": "bench", "log_id": "xyz"}),
    ]:
        rec(label, FULL, name, a)

    for name, a in [("list_organizations", {}), ("list_projects", {"organization_slug": "bench"}),
                    ("list_issues", {"organization_slug": "bench"}), ("get_issue", {"issue_id": v}),
                    ("update_issue", {"issue_id": v, "status": "resolved"}),
                    ("list_alerts", {"organization_slug": "bench"}), ("list_logs", {"organization_slug": "bench"})]:
        shown = {**a, "issue_id": vmark} if "issue_id" in a else a
        rec(f"solo org:read {name}", READ_ONLY, name, a, shown)
    rec("herramienta inexistente", FULL, "borrar_todo", {})
    rec("argumento faltante", FULL, "get_issue", {})
    rec("argumento de tipo malo", FULL, "get_issue", {"issue_id": "abc"})

    with open(args.out, "w") as f:
        json.dump(out, f, ensure_ascii=False, indent=1)
    print(f"{len(calls)} llamadas grabadas en {args.out}")


if __name__ == "__main__":
    main()
