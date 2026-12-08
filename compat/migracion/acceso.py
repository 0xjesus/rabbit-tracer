"""El usuario migrado entra con su contraseña de GlitchTip (formulario /login) y su token migrado sirve en /api/0/ y
en /mcp. Uso: python3 -I compat/migracion/acceso.py --base http://127.0.0.1:7286"""
import argparse
import http.cookiejar
import json
import re
import sys
import urllib.error
import urllib.parse
import urllib.request

TOKEN = "b" * 64


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a, **k):
        return None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", required=True)
    base = ap.parse_args().base
    jar = http.cookiejar.CookieJar()
    op = urllib.request.build_opener(NoRedirect, urllib.request.HTTPCookieProcessor(jar))
    page = op.open(f"{base}/login?next=/x").read().decode()
    csrf = re.search(r'name="csrfmiddlewaretoken" value="([^"]+)"', page).group(1)

    def login(password):
        form = urllib.parse.urlencode({"csrfmiddlewaretoken": csrf, "email": "bench@example.com",
                                       "password": password}).encode()
        try:
            r = op.open(urllib.request.Request(f"{base}/login?next=/x", data=form))
            return r.status
        except urllib.error.HTTPError as e:
            return e.code

    bad, good = login("no-es-la-clave"), login("bench-pass-local")
    session = any(c.name == "sessionid" for c in jar)
    print(f"login con clave mala: {bad}; con la clave de GlitchTip: {good}; sesión creada: {session}")
    ok = bad == 401 and good == 302 and session

    req = urllib.request.Request(f"{base}/api/0/organizations/", headers={"Authorization": f"Bearer {TOKEN}"})
    with urllib.request.urlopen(req) as r:
        orgs = [o["slug"] for o in json.load(r)]
    print("token migrado en /api/0/organizations/:", orgs)
    ok = ok and "bench" in orgs
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                       "params": {"name": "list_issues", "arguments": {"organization_slug": "bench", "limit": 3}}})
    req = urllib.request.Request(f"{base}/mcp", data=body.encode(), headers={
        "Authorization": f"Bearer {TOKEN}", "Content-Type": "application/json",
        "Accept": "application/json, text/event-stream"})
    with urllib.request.urlopen(req) as r:
        res = json.load(r)["result"]
    issues = json.loads(res["content"][0]["text"])
    print("token migrado en /mcp list_issues:", [i["shortId"] for i in issues])
    ok = ok and not res["isError"] and len(issues) > 0
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
