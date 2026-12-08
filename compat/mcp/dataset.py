"""Eventos fijos para la prueba diferencial del MCP y de la API REST (fase 2). Se mandan igual a GlitchTip y a
rabbit-tracer, por `/api/<proyecto>/store/` y `/api/<proyecto>/security/`, con event_id y timestamp fijos.

Uso: python3 -I compat/mcp/dataset.py --base http://127.0.0.1:7289
Proyectos (ver seed_glitchtip.py): 1 bench (python, llave 0123…), 2 web (javascript, llave 1111…), 3 secreto (otra
organización, llave 2222…).
"""
import argparse
import json
import time
import urllib.error
import urllib.request

KEYS = {1: "0123456789abcdef0123456789abcdef", 2: "1" * 32, 3: "2" * 32}


def frames_py(fn, line):
    return [
        {"filename": "app/main.py", "abs_path": "/srv/app/main.py", "function": "<module>", "module": "app.main",
         "lineno": 10, "in_app": True, "context_line": "    run()", "pre_context": ["import app", ""],
         "post_context": ["", "# fin"]},
        {"filename": "app/views.py", "abs_path": "/srv/app/views.py", "function": fn, "module": "app.views",
         "lineno": line, "in_app": True, "context_line": "    qty = int(raw)", "pre_context": ["    total = 0"],
         "post_context": ["    return qty"], "vars": {"raw": "'abc'", "total": "0"}},
        {"filename": "django/core/handlers.py", "abs_path": "/usr/lib/django/core/handlers.py", "function": "inner",
         "module": "django.core.handlers", "lineno": 55, "in_app": False},
    ]


def py_error(eid, ts, release, env, value="invalid literal for int() with base 10: 'abc'", fn="checkout", user=None):
    e = {
        "event_id": eid, "timestamp": ts, "platform": "python", "level": "error", "release": release,
        "environment": env, "server_name": "web-1", "transaction": "/checkout/",
        "exception": {"values": [{"type": "ValueError", "value": value, "module": "builtins",
                                  "mechanism": {"type": "django", "handled": False},
                                  "stacktrace": {"frames": frames_py(fn, 42)}}]},
        "breadcrumbs": {"values": [
            {"timestamp": ts, "category": "query", "message": "SELECT * FROM orders WHERE id = %s", "level": "info"},
            {"timestamp": ts, "category": "http", "type": "http", "data": {"url": "/api/x", "status_code": 200}}]},
        "request": {"url": "https://shop.example.com/checkout/", "method": "POST",
                    "headers": {"Host": "shop.example.com", "User-Agent": "Mozilla/5.0 (X11; Linux x86_64) "
                                "AppleWebKit/537.36 (KHTML, like Gecko) Chrome/146.0.0.0 Safari/537.36"},
                    "query_string": "a=1&b=2", "data": {"qty": "abc"}},
        "contexts": {"runtime": {"name": "CPython", "version": "3.13.1"},
                     "trace": {"trace_id": "0af7651916cd43dd8448eb211c80319c", "span_id": "00f067aa0ba902b7"}},
        "tags": {"customer": "acme", "feature": "pagos"},
        "sdk": {"name": "sentry.python.django", "version": "2.19.0"},
        "extra": {"cart": {"items": 3}},
    }
    if user:
        e["user"] = user
    return e


EVENTS = [
    # Proyecto bench (python): la misma issue con 3 eventos en dos releases y dos entornos.
    (1, "store", py_error("a1b2c3d4e5f64890abcdef1234567890", "2026-12-01T10:00:00Z", "1.0.0", "production",
                          user={"id": "42", "email": "persona@example.com", "ip_address": "203.0.113.5"})),
    (1, "store", py_error("a1b2c3d4e5f64890abcdef1234567891", "2026-12-02T11:30:00.250000Z", "1.1.0", "staging")),
    (1, "store", py_error("a1b2c3d4e5f64890abcdef1234567892", "2026-12-03T12:00:00Z", "1.1.0", "production")),
    # Otra issue: KeyError en otra función.
    (1, "store", {**py_error("b1b2c3d4e5f64890abcdef1234567890", "2026-12-02T09:15:00Z", "1.1.0", "production",
                             value="'precio'", fn="cotizar"),
                  "exception": {"values": [{"type": "KeyError", "value": "'precio'",
                                            "stacktrace": {"frames": frames_py("cotizar", 77)}}]}}),
    # Mensaje con acentos y emoji, nivel warning.
    (1, "store", {"event_id": "c1b2c3d4e5f64890abcdef1234567890", "timestamp": "2026-12-04T08:00:00Z",
                  "platform": "python", "level": "warning", "release": "1.1.0", "environment": "production",
                  "logentry": {"message": "Falló el pago del niño %s 🚀", "params": ["Ñandú"]},
                  "tags": {"país": "México"}}),
    # Fatal e info.
    (1, "store", {"event_id": "d1b2c3d4e5f64890abcdef1234567890", "timestamp": "2026-12-05T23:59:59.999999Z",
                  "platform": "python", "level": "fatal", "message": "worker murió sin aviso", "release": "1.1.0"}),
    (1, "store", {"event_id": "d2b2c3d4e5f64890abcdef1234567890", "timestamp": "2026-12-05T07:00:00Z",
                  "platform": "python", "level": "info", "message": "arranque lento"}),
    # Proyecto web (javascript).
    (2, "store", {"event_id": "e1b2c3d4e5f64890abcdef1234567890", "timestamp": "2026-12-06T18:20:11.123000Z",
                  "platform": "javascript", "level": "error", "release": "web@2.0.0", "environment": "production",
                  "exception": {"values": [{"type": "TypeError",
                                            "value": "Cannot read properties of undefined (reading 'x')",
                                            "stacktrace": {"frames": [
                                                {"filename": "https://shop.example.com/assets/app.js",
                                                 "abs_path": "https://shop.example.com/assets/app.js",
                                                 "function": "pagar", "lineno": 1, "colno": 3456, "in_app": True}]},
                                            "mechanism": {"type": "onerror", "handled": False}}]},
                  "request": {"url": "https://shop.example.com/pagar", "headers": {"User-Agent":
                              "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 "
                              "(KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1"}},
                  "sdk": {"name": "sentry.javascript.browser", "version": "11.23.0"}}),
    # CSP en web.
    (2, "security", {"csp-report": {"document-uri": "https://shop.example.com/pagar", "referrer": "",
                                    "violated-directive": "script-src-elem", "effective-directive": "script-src-elem",
                                    "original-policy": "script-src 'self'", "disposition": "enforce",
                                    "blocked-uri": "https://evil.example.net/x.js", "status-code": 200}}),
    # Organización ajena.
    (3, "store", {"event_id": "f1b2c3d4e5f64890abcdef1234567890", "timestamp": "2026-12-06T10:00:00Z",
                  "platform": "node", "level": "error", "message": "dato secreto de otra organización"}),
]


def send(base, project, kind, body):
    key = KEYS[project]
    if kind == "store":
        url = f"{base}/api/{project}/store/"
        headers = {"Content-Type": "application/json",
                   "X-Sentry-Auth": f"Sentry sentry_version=7, sentry_key={key}, sentry_client=rt-dataset/1.0"}
    else:
        url = f"{base}/api/{project}/security/?sentry_key={key}"
        headers = {"Content-Type": "application/csp-report"}
    req = urllib.request.Request(url, data=json.dumps(body).encode(), headers=headers, method="POST")
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            return r.status
    except urllib.error.HTTPError as e:
        return e.code


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", required=True)
    args = ap.parse_args()
    releases = set()
    for project, kind, body in EVENTS:
        # Una release nueva espera 3 s antes de seguir: GlitchTip crea las releases de un mismo lote con la misma
        # hora y «la más reciente» quedaría empatada (update_issue con in_next_release).
        if body.get("release") and body["release"] not in releases and releases:
            time.sleep(3)
        if body.get("release"):
            releases.add(body["release"])
        status = send(args.base.rstrip("/"), project, kind, body)
        print(project, kind, body.get("event_id", "csp"), status)
        if status not in (200, 201):
            raise SystemExit(f"respuesta inesperada {status}")
        time.sleep(0.3)  # orden de llegada estable (el último evento define lastSeen)
