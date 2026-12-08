"""El usuario con segundo factor en GlitchTip (allauth) entra en rabbit-tracer con su contraseña y su código TOTP, y
con un código de recuperación que no había gastado; el que ya gastó en GlitchTip no sirve.
Uso: python3 -I compat/migracion/dospasos.py --base http://127.0.0.1:7286"""
import argparse
import base64
import hashlib
import hmac
import http.cookiejar
import re
import struct
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

SECRET = "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP"
SEED = "0123456789abcdef" * 5


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a, **k):
        return None


def totp(secret, t):
    mac = hmac.new(base64.b32decode(secret), struct.pack(">Q", int(t) // 30), hashlib.sha1).digest()
    o = mac[-1] & 15
    return f"{(struct.unpack('>I', mac[o:o + 4])[0] & 0x7FFFFFFF) % 10 ** 6:06}"


def recovery_codes(seed):
    # Lo mismo que allauth (RecoveryCodes.generate_codes), escrito aquí para no depender del código bajo prueba.
    h, out = hmac.new(seed.encode(), None, hashlib.sha1), []
    for i in range(10):
        h.update(f"{i:3},".encode())
        out.append(str(int.from_bytes(h.digest()[:4], "big") % 10 ** 8).zfill(8))
    return out


def attempt(base, second):
    jar = http.cookiejar.CookieJar()
    op = urllib.request.build_opener(NoRedirect, urllib.request.HTTPCookieProcessor(jar))

    def post(path, fields):
        page = op.open(base + path).read().decode()
        csrf = re.search(r'name="csrfmiddlewaretoken" value="([^"]+)"', page).group(1)
        data = urllib.parse.urlencode({"csrfmiddlewaretoken": csrf, **fields}).encode()
        try:
            r = op.open(urllib.request.Request(base + path, data=data))
            return r.status, r.headers.get("Location", "")
        except urllib.error.HTTPError as e:
            return e.code, e.headers.get("Location", "")

    status, loc = post("/login?next=/x", {"email": "dospasos@example.com", "password": "bench-pass-local"})
    if status != 302 or not loc.startswith("/login/totp"):
        return f"contraseña: {status} {loc}", False
    status, loc = post(loc, {"code": second})
    session = any(c.name == "sessionid" for c in jar)
    return f"código: {status} {loc}, sesión: {session}", status == 302 and session


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", required=True)
    base = ap.parse_args().base
    codes = recovery_codes(SEED)
    checks = [
        ("TOTP de GlitchTip", totp(SECRET, time.time()), True),
        ("código de recuperación vigente", codes[1], True),
        ("código de recuperación gastado en GlitchTip", codes[0], False),
        ("el mismo código de recuperación otra vez", codes[1], False),
    ]
    ok = True
    for label, code, want in checks:
        msg, got = attempt(base, code)
        print(f"{label}: {msg} -> {'entra' if got else 'no entra'}")
        ok = ok and got == want
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
