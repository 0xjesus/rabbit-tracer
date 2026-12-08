"""Sonda de respuestas: manda casos fijos de ingesta y de la API REST y guarda status, cabeceras relevantes y cuerpo.

Se corre igual contra el GlitchTip local y contra rabbit-tracer; comparar las dos salidas es la prueba diferencial de
respuestas (PLAN 6.2). Solo para instancias locales con los datos de `bench/baseline/glitchtip/seed.py`.

Uso: python -I compat/diff/probe.py --base http://127.0.0.1:7289 --out salida.json
Necesita `brotli` y `zstandard` (están en compat/sdk/python/.venv-3.0.2).
"""
import argparse
import gzip
import json
import time
import urllib.error
import urllib.request
import zlib

import brotli
import zstandard

KEY = "0123456789abcdef0123456789abcdef"
KEY_DASHED = "01234567-89ab-cdef-0123-456789abcdef"
UNKNOWN_KEY = "ffffffffffffffffffffffffffffffff"
TOKEN = "b" * 64
ORG = PROJECT = "bench"
KEEP_HEADERS = {
    "content-type", "retry-after", "x-sentry-error", "x-sentry-rate-limits", "location", "link", "x-hits",
    "x-max-hits", "access-control-allow-origin", "access-control-allow-methods", "access-control-allow-headers",
    "access-control-expose-headers", "access-control-max-age", "allow",
}

ap = argparse.ArgumentParser()
ap.add_argument("--base", required=True)
ap.add_argument("--out", required=True)
args = ap.parse_args()
BASE = args.base.rstrip("/")


def call(method, path, body=b"", headers=None):
    req = urllib.request.Request(BASE + path, data=body if method not in ("GET", "OPTIONS") else None, method=method)
    for k, v in (headers or {}).items():
        req.add_header(k, v)
    try:
        resp = urllib.request.urlopen(req, timeout=30)
        status, hdrs, raw = resp.status, resp.headers, resp.read()
    except urllib.error.HTTPError as e:
        status, hdrs, raw = e.code, e.headers, e.read()
    text = raw.decode("utf-8", "replace")
    try:
        parsed = json.loads(text) if text else None
    except ValueError:
        parsed = None
    return {
        "status": status,
        "headers": {k.lower(): v for k, v in hdrs.items() if k.lower() in KEEP_HEADERS},
        "body_json": parsed,
        "body_text": None if parsed is not None else text[:2000],
    }


def eid(n):
    return f"{n:032x}"


def env(header, *items):
    out = json.dumps(header).encode() + b"\n"
    for h, p in items:
        out += json.dumps(h).encode() + b"\n" + p + b"\n"
    return out


def event(n, **extra):
    e = {"event_id": eid(n), "level": "error", "platform": "node", "exception": {"values": [{"type": "ProbeError", "value": f"probe {n}"}]}}
    e.update(extra)
    return json.dumps(e).encode()


AUTH = {"X-Sentry-Auth": f"Sentry sentry_version=7, sentry_key={KEY}, sentry_client=probe/1.0"}
Q = f"?sentry_key={KEY}&sentry_version=7"
EP = "/api/1/envelope/"
ST = "/api/1/store/"
BEARER = {"Authorization": f"Bearer {TOKEN}"}
base_n = int(time.time()) * 1000  # event_id distintos entre corridas, para no chocar con la deduplicación

cases = {}


def case(name, *a, **k):
    cases[name] = {"request": {"method": a[0], "path": a[1]}, "response": call(*a, **k)}


# --- store ---
case("store_ok_x_sentry_auth", "POST", ST, event(base_n + 1), {**AUTH, "Content-Type": "application/json"})
case("store_ok_query_key", "POST", ST + Q, event(base_n + 2), {"Content-Type": "application/json"})
case("store_ok_dashed_key", "POST", ST, event(base_n + 3), {"X-Sentry-Auth": f"Sentry sentry_key={KEY_DASHED}"})
case("store_no_auth", "POST", ST, event(base_n + 4))
case("store_malformed_key", "POST", ST, event(base_n + 5), {"X-Sentry-Auth": "Sentry sentry_key=nothex"})
case("store_unknown_key", "POST", ST, event(base_n + 6), {"X-Sentry-Auth": f"Sentry sentry_key={UNKNOWN_KEY}"})
case("store_wrong_project", "POST", "/api/999/store/", event(base_n + 7), AUTH)
case("store_empty_body", "POST", ST, b"", AUTH)
case("store_invalid_json", "POST", ST, b"{not json", AUTH)
case("store_json_array", "POST", ST, b"[1,2]", AUTH)
case("store_gzip", "POST", ST, gzip.compress(event(base_n + 8)), {**AUTH, "Content-Encoding": "gzip"})
case("store_no_trailing_slash", "POST", "/api/1/store", event(base_n + 9), AUTH)
case("store_get", "GET", ST + Q)
case("store_bearer_key", "POST", ST, event(base_n + 10), {"Authorization": f"Bearer {KEY}"})
case("store_duplicate_event_id", "POST", ST, event(base_n + 1), AUTH)

# --- envelope ---
ok = env({"event_id": eid(base_n + 20)}, ({"type": "event"}, event(base_n + 20)))
case("envelope_ok_query", "POST", EP + Q, ok)
case("envelope_ok_x_sentry_auth", "POST", EP, env({"event_id": eid(base_n + 21)}, ({"type": "event"}, event(base_n + 21))), AUTH)
case("envelope_no_event_id_header", "POST", EP + Q, env({}, ({"type": "event"}, event(base_n + 22))))
case("envelope_no_auth", "POST", EP, ok)
case("envelope_unknown_key", "POST", f"{EP}?sentry_key={UNKNOWN_KEY}", ok)
case("envelope_malformed_key", "POST", f"{EP}?sentry_key=nothex", ok)
case("envelope_dsn_in_header_only", "POST", EP, env({"event_id": eid(base_n + 23), "dsn": f"http://{KEY}@localhost/1"}, ({"type": "event"}, event(base_n + 23))))
case("envelope_empty_body", "POST", EP + Q, b"")
case("envelope_bad_header_json", "POST", EP + Q, b'{"event_id": not json\ngarbage\n')
case("envelope_header_only", "POST", EP + Q, b'{"event_id":"' + eid(base_n + 24).encode() + b'"}\n')
case("envelope_length_ok", "POST", EP + Q, json.dumps({"event_id": eid(base_n + 25)}).encode() + b"\n" + json.dumps({"type": "event", "length": len(event(base_n + 25))}).encode() + b"\n" + event(base_n + 25) + b"\n")
case("envelope_length_too_big", "POST", EP + Q, json.dumps({"event_id": eid(base_n + 26)}).encode() + b"\n" + b'{"type":"event","length":999999}\n' + event(base_n + 26) + b"\n")
case("envelope_length_negative", "POST", EP + Q, b'{}\n{"type":"event","length":-5}\n{}\n')
case("envelope_unknown_item_first", "POST", EP + Q, env({"event_id": eid(base_n + 27)}, ({"type": "quantum_report"}, b'{"x":1}'), ({"type": "event"}, event(base_n + 27))))
case("envelope_ignored_items", "POST", EP + Q, env({}, ({"type": "session"}, b'{"sid":"a","started":"2026-12-06T00:00:00Z","attrs":{"release":"r"}}'), ({"type": "client_report"}, b'{"discarded_events":[]}')))
for enc, fn in [("gzip", gzip.compress), ("deflate", zlib.compress), ("br", brotli.compress), ("zstd", zstandard.ZstdCompressor().compress)]:
    n = base_n + 30 + len(cases)
    case(f"envelope_{enc}", "POST", EP + Q, fn(env({"event_id": eid(n)}, ({"type": "event"}, event(n)))), {"Content-Encoding": enc})
case("envelope_gzip_without_header", "POST", EP + Q, gzip.compress(ok))
case("envelope_bad_gzip", "POST", EP + Q, b"not gzip at all", {"Content-Encoding": "gzip"})
case("envelope_no_trailing_slash", "POST", "/api/1/envelope" + Q, env({"event_id": eid(base_n + 40)}, ({"type": "event"}, event(base_n + 40))))
case("envelope_cors_preflight", "OPTIONS", EP, headers={"Origin": "http://ejemplo.localhost", "Access-Control-Request-Method": "POST", "Access-Control-Request-Headers": "content-type"})
case("envelope_cors_post", "POST", EP + Q, env({"event_id": eid(base_n + 41)}, ({"type": "event"}, event(base_n + 41))), {"Origin": "http://ejemplo.localhost"})
case("envelope_oversized_6mib", "POST", EP + Q, env({"event_id": eid(base_n + 42)}, ({"type": "event"}, json.dumps({"message": "x" * (6 * 1024 * 1024)}).encode())))
case("envelope_wrong_project", "POST", "/api/999/envelope/" + Q, ok)
# Validación de la cabecera del envelope (EnvelopeHeaderSchema).
for name, hdr in [
    ("hdr_non_object", b"[{}]"),
    ("hdr_event_id_dashed", b'{"event_id":"%s"}' % str(__import__("uuid").UUID(eid(base_n + 50))).encode()),
    ("hdr_event_id_braced", b'{"event_id":"{%s}"}' % str(__import__("uuid").UUID(eid(base_n + 51))).encode()),
    ("hdr_event_id_bad", b'{"event_id":"nope"}'),
    ("hdr_event_id_number", b'{"event_id":5}'),
    ("hdr_event_id_blank", b'{"event_id":"  "}'),
    ("hdr_dsn_bool", b'{"dsn":true}'),
    ("hdr_sdk_without_version", b'{"sdk":{"name":"x"}}'),
    ("hdr_sdk_string", b'{"sdk":"x"}'),
    ("hdr_sdk_packages_object", b'{"sdk":{"name":"x","version":"1","packages":{"name":"npm:x","version":"1"}}}'),
    ("hdr_sent_at_null", b'{"sent_at":null}'),
    ("hdr_sent_at_garbage", b'{"sent_at":"ayer"}'),
    ("hdr_sent_at_date_only", b'{"sent_at":"2026-12-07"}'),
    ("hdr_sent_at_number", b'{"sent_at":1765000000}'),
    ("hdr_sent_at_numeric_string", b'{"sent_at":"1765000000"}'),
]:
    case(name, "POST", EP + Q, hdr + b'\n{"type":"session"}\n{}\n')

# --- security (CSP) ---
csp = json.dumps({"csp-report": {"document-uri": "http://ejemplo.localhost/", "violated-directive": "script-src", "blocked-uri": "http://malo.localhost/x.js", "effective-directive": "script-src", "original-policy": "script-src 'self'"}}).encode()
case("security_csp", "POST", f"/api/1/security/?glitchtip_key={KEY}", csp, {"Content-Type": "application/csp-report"})
case("security_no_auth", "POST", "/api/1/security/", csp, {"Content-Type": "application/csp-report"})

time.sleep(5)  # deja que el worker procese antes de leer la API

# --- REST ---
case("api_root_with_token", "GET", "/api/0/", headers=BEARER)
case("api_root_no_token", "GET", "/api/0/")
case("api_root_bad_token", "GET", "/api/0/", headers={"Authorization": "Bearer " + "0" * 64})
case("organizations", "GET", "/api/0/organizations/", headers=BEARER)
case("project_keys", "GET", f"/api/0/projects/{ORG}/{PROJECT}/keys/", headers=BEARER)
case("project_issues", "GET", f"/api/0/projects/{ORG}/{PROJECT}/issues/?limit=2", headers=BEARER)
issues = cases["project_issues"]["response"]["body_json"] or []
if issues:
    iid = issues[0]["id"]
    case("issue_detail", "GET", f"/api/0/issues/{iid}/", headers=BEARER)
    case("issue_events_list", "GET", f"/api/0/issues/{iid}/events/?limit=1", headers=BEARER)
    case("issue_events_list_org", "GET", f"/api/0/organizations/{ORG}/issues/{iid}/events/?limit=1", headers=BEARER)
    case("issue_latest_event", "GET", f"/api/0/issues/{iid}/events/latest/", headers=BEARER)
    case("bulk_update_issues", "PUT", f"/api/0/projects/{ORG}/{PROJECT}/issues/?id={iid}", json.dumps({"status": "unresolved"}).encode(), {**BEARER, "Content-Type": "application/json"})
    case("write_with_bad_token", "PUT", f"/api/0/issues/{iid}/", json.dumps({"status": "resolved"}).encode(), {"Authorization": "Bearer " + "0" * 64, "Content-Type": "application/json"})
case("api_tokens", "GET", "/api/0/api-tokens/", headers=BEARER)
case("chunk_upload_options", "GET", f"/api/0/organizations/{ORG}/chunk-upload/", headers=BEARER)
case("other_org_project", "GET", "/api/0/projects/no-existe/bench/issues/", headers=BEARER)

with open(args.out, "w") as f:
    json.dump({"base": BASE, "cases": cases}, f, indent=1, ensure_ascii=False, sort_keys=True)
print(f"{len(cases)} casos en {args.out}")
