"""Graba el flujo OAuth 2.1 del MCP (metadatos, registro dinámico, authorize, consentimiento, token, refresco y
revocación) de un servidor: GlitchTip de referencia o rabbit-tracer.

Uso: python3 -I compat/oauth/record.py --base http://127.0.0.1:7289 --out oauth.json --session <cookie>
`--session` es la cookie de sesión del usuario bench (`nombre=valor`), creada por run.sh en cada servidor; el
consentimiento es la única pantalla y cada servidor tiene la suya, así que de esa pantalla solo se graba el status.
"""
import argparse
import base64
import hashlib
import json
import secrets
import urllib.error
import urllib.parse
import urllib.request

HEADERS = ("content-type", "cache-control", "pragma", "access-control-allow-origin", "www-authenticate", "location")
REDIRECT = "http://127.0.0.1:7399/callback"
CSRF = "a" * 32
FULL = "b" * 64


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a, **k):
        return None


class Client:
    def __init__(self, base, session):
        self.base = base.rstrip("/")
        self.session = session
        self.opener = urllib.request.build_opener(NoRedirect)

    def req(self, method, path, form=None, js=None, headers=None, cookie=False, raw=False):
        h = dict(headers or {})
        data = None
        if form is not None:
            data = urllib.parse.urlencode(form).encode()
            h["Content-Type"] = "application/x-www-form-urlencoded"
        if js is not None:
            data = json.dumps(js).encode()
            h["Content-Type"] = "application/json"
        if cookie:
            h["Cookie"] = f"{self.session}; csrftoken={CSRF}"
        url = path if path.startswith("http") else self.base + path
        r = urllib.request.Request(url, data=data, headers=h, method=method)
        try:
            with self.opener.open(r, timeout=30) as resp:
                status, hdrs, text = resp.status, resp.headers, resp.read().decode()
        except urllib.error.HTTPError as e:
            status, hdrs, text = e.code, e.headers, e.read().decode()
        out = {"status": status, "headers": {k: hdrs.get(k) for k in HEADERS if hdrs.get(k) is not None}}
        if (hdrs.get("content-type") or "").startswith("text/event-stream"):
            # Respuesta del MCP como flujo SSE de un mensaje (GlitchTip): se guarda el JSON del `data:`.
            text = "".join(l[5:].strip() for l in text.splitlines() if l.startswith("data:"))
        try:
            out["body"] = json.loads(text) if text else None
        except ValueError:
            out["body"] = None if raw else {"__texto__": text[:120]}
        return out


def pkce():
    verifier = secrets.token_urlsafe(48)
    challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip("=")
    return verifier, challenge


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--session", required=True)
    args = ap.parse_args()
    c = Client(args.base, args.session)
    calls = []

    def rec(label, method, path, **kw):
        r = c.req(method, path, **kw)
        calls.append({"label": label, "method": method, "path": path, "form": kw.get("form"), "json": kw.get("js"),
                      "response": r})
        return r

    rec("metadatos del servidor", "GET", "/.well-known/oauth-authorization-server")
    rec("metadatos del servidor (RFC 8414)", "GET", "/.well-known/oauth-authorization-server/mcp")
    rec("metadatos del recurso", "GET", "/.well-known/oauth-protected-resource/mcp")
    rec("mcp sin token", "POST", "/mcp", js={"jsonrpc": "2.0", "id": 1, "method": "tools/list"},
        headers={"Accept": "application/json, text/event-stream"})

    reg = {"redirect_uris": [REDIRECT], "client_name": "prueba", "grant_types": ["authorization_code", "refresh_token"],
           "response_types": ["code"]}
    rec("registro sin redirect_uris", "POST", "/mcp/register", js={"client_name": "x"})
    rec("registro redirect_uris vacío", "POST", "/mcp/register", js={"redirect_uris": []})
    rec("registro scope inválido", "POST", "/mcp/register", js={**reg, "scope": "org:read org:admin"})
    rec("registro grant_types", "POST", "/mcp/register", js={**reg, "grant_types": ["authorization_code"]})
    rec("registro response_types", "POST", "/mcp/register", js={**reg, "response_types": ["token"]})
    rec("registro método inválido", "POST", "/mcp/register", js={**reg, "token_endpoint_auth_method": "magia"})
    public = rec("registro público (none)", "POST", "/mcp/register",
                 js={**reg, "token_endpoint_auth_method": "none", "scope": "org:read event:read"})
    conf = rec("registro confidencial", "POST", "/mcp/register", js=reg)
    pub_id = public["body"]["client_id"]
    conf_id, conf_secret = conf["body"]["client_id"], conf["body"]["client_secret"]

    verifier, challenge = pkce()
    q = lambda **kw: "/mcp/authorize?" + urllib.parse.urlencode(kw)
    base = {"client_id": pub_id, "redirect_uri": REDIRECT, "response_type": "code", "code_challenge": challenge,
            "code_challenge_method": "S256", "state": "estado-1"}
    rec("authorize sin parámetros", "GET", "/mcp/authorize")
    rec("authorize cliente desconocido", "GET", q(**{**base, "client_id": "no-existe"}))
    rec("authorize redirect ajeno", "GET", q(**{**base, "redirect_uri": "http://127.0.0.1:7399/otra"}))
    rec("authorize response_type", "GET", q(**{**base, "response_type": "token"}))
    rec("authorize sin code_challenge", "GET", q(**{k: v for k, v in base.items() if k != "code_challenge"}))
    rec("authorize método plain", "GET", q(**{**base, "code_challenge_method": "plain"}))
    rec("authorize scope no registrado", "GET", q(**{**base, "scope": "org:read member:admin"}))
    ok = rec("authorize válido", "GET", q(**base))
    consent = ok["headers"].get("location", "")
    rec("consentimiento sin sesión", "GET", consent, raw=True)
    rec("consentimiento con sesión", "GET", consent, cookie=True, raw=True)
    approved = rec("consentimiento aprobado", "POST", consent, form={"csrfmiddlewaretoken": CSRF}, cookie=True,
                   headers={"Referer": consent}, raw=True)
    loc = urllib.parse.urlparse(approved["headers"].get("location", ""))
    code = dict(urllib.parse.parse_qsl(loc.query)).get("code", "")

    tok = {"grant_type": "authorization_code", "code": code, "redirect_uri": REDIRECT, "client_id": pub_id,
           "code_verifier": verifier}
    rec("token sin client_id", "POST", "/mcp/token", form={k: v for k, v in tok.items() if k != "client_id"})
    rec("token cliente confidencial sin secreto", "POST", "/mcp/token", form={**tok, "client_id": conf_id})
    rec("token grant_type raro", "POST", "/mcp/token", form={**tok, "grant_type": "password"})
    rec("token code falso", "POST", "/mcp/token", form={**tok, "code": "0" * 64})
    rec("token redirect distinto", "POST", "/mcp/token", form={**tok, "redirect_uri": REDIRECT + "x"})
    rec("token verifier malo", "POST", "/mcp/token", form={**tok, "code_verifier": "x" * 50})
    good = rec("token válido", "POST", "/mcp/token", form=tok)
    rec("token code reusado", "POST", "/mcp/token", form=tok)
    access = (good["body"] or {}).get("access_token", "")
    refresh = (good["body"] or {}).get("refresh_token", "")

    mcp = {"Accept": "application/json, text/event-stream", "Authorization": f"Bearer {access}"}
    rec("mcp con token OAuth", "POST", "/mcp", js={"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                                                    "params": {"name": "list_organizations", "arguments": {}}},
        headers=mcp)
    rec("rest con token OAuth", "GET", "/api/0/", headers={"Authorization": f"Bearer {access}"})
    rec("rest orgs con token OAuth", "GET", "/api/0/organizations/", headers={"Authorization": f"Bearer {access}"})

    ref = {"grant_type": "refresh_token", "refresh_token": refresh, "client_id": pub_id}
    rec("refresh scope de más", "POST", "/mcp/token", form={**ref, "scope": "org:read event:write"})
    rec("refresh falso", "POST", "/mcp/token", form={**ref, "refresh_token": "1" * 64})
    new = rec("refresh válido", "POST", "/mcp/token", form={**ref, "scope": "org:read"})
    rec("refresh reusado", "POST", "/mcp/token", form=ref)
    rec("mcp con token viejo", "POST", "/mcp", js={"jsonrpc": "2.0", "id": 1, "method": "tools/list"}, headers=mcp)
    new_access = (new["body"] or {}).get("access_token", "")
    new_refresh = (new["body"] or {}).get("refresh_token", "")
    mcp2 = {**mcp, "Authorization": f"Bearer {new_access}"}
    rec("mcp con token nuevo (solo org:read)", "POST", "/mcp",
        js={"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "list_issues",
                                                                          "arguments": {"organization_slug": "bench"}}},
        headers=mcp2)
    rec("revocar sin client_id", "POST", "/mcp/revoke", form={"token": new_access})
    rec("revocar sin token", "POST", "/mcp/revoke", form={"client_id": pub_id})
    rec("revocar sin client_secret", "POST", "/mcp/revoke", form={"token": new_access, "client_id": pub_id})
    rec("revocar access", "POST", "/mcp/revoke", form={"token": new_access, "client_id": pub_id, "client_secret": ""})
    rec("mcp tras revocar el access", "POST", "/mcp", js={"jsonrpc": "2.0", "id": 1, "method": "tools/list"},
        headers=mcp2)
    rec("revocar refresh", "POST", "/mcp/revoke",
        form={"token": new_refresh, "client_id": pub_id, "client_secret": "", "token_type_hint": "refresh_token"})
    rec("refresh tras revocarlo", "POST", "/mcp/token", form={**ref, "refresh_token": new_refresh})
    rec("mcp tras revocar el refresh", "POST", "/mcp", js={"jsonrpc": "2.0", "id": 1, "method": "tools/list"},
        headers=mcp2)
    rec("revocar con cliente confidencial sin secreto", "POST", "/mcp/revoke",
        form={"token": "x", "client_id": conf_id, "client_secret": ""})
    rec("token con secreto malo", "POST", "/mcp/token", form={**tok, "client_id": conf_id, "client_secret": "mal"})
    rec("token con Basic", "POST", "/mcp/token", form={**tok, "client_id": conf_id},
        headers={"Authorization": "Basic " + base64.b64encode(f"{conf_id}:{conf_secret}".encode()).decode()})
    rec("mcp con token de API", "POST", "/mcp", js={"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                                                     "params": {"name": "list_organizations", "arguments": {}}},
        headers={**mcp, "Authorization": f"Bearer {FULL}"})

    with open(args.out, "w") as f:
        json.dump({"calls": calls}, f, ensure_ascii=False, indent=1)
    print(f"{len(calls)} llamadas grabadas en {args.out}")


if __name__ == "__main__":
    main()
