"""Un evento nuevo cuyo hash ya existía en GlitchTip cae en la issue migrada y no crea otra: se manda a rabbit-tracer
un evento igual al del conjunto de datos (otro event_id) y se mira la issue por la API.
Uso: python3 -I compat/migracion/mismo_hash.py --base http://127.0.0.1:7286"""
import argparse
import json
import sys
import time
import urllib.request
import urllib.parse
import uuid

KEY = "0123456789abcdef0123456789abcdef"
TOKEN = "b" * 64
MESSAGE = "pago rechazado por el banco (migración)"


def api(base, path):
    req = urllib.request.Request(base + path, headers={"Authorization": f"Bearer {TOKEN}"})
    with urllib.request.urlopen(req) as r:
        return json.load(r)


def total(base):
    """Issues del proyecto según `X-Hits` (el total, no solo la página)."""
    req = urllib.request.Request(base + "/api/0/projects/bench/bench/issues/?limit=1",
                                 headers={"Authorization": f"Bearer {TOKEN}"})
    with urllib.request.urlopen(req) as r:
        return int(r.headers["X-Hits"])


def find(base):
    issues = api(base, "/api/0/projects/bench/bench/issues/?limit=100&query=" + urllib.parse.quote(f'"{MESSAGE}"'))
    return [i for i in issues if i["title"] == MESSAGE]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", required=True)
    base = ap.parse_args().base
    before = find(base)
    if len(before) != 1:
        sys.exit(f"se esperaba 1 issue migrada con «{MESSAGE}», hay {len(before)}")
    issue = before[0]
    total_before = total(base)
    body = {"event_id": uuid.uuid4().hex, "timestamp": time.time(), "platform": "python", "level": "error",
            "message": MESSAGE}
    req = urllib.request.Request(f"{base}/api/1/store/?sentry_key={KEY}&sentry_version=7",
                                 data=json.dumps(body).encode(), headers={"Content-Type": "application/json"})
    with urllib.request.urlopen(req) as r:
        assert r.status == 200
    for _ in range(100):
        after = find(base)
        if after and int(after[0]["count"]) == int(issue["count"]) + 1:
            break
        time.sleep(0.1)
    total_after = total(base)
    print(f"issue {issue['shortId']} (id {issue['id']}): count {issue['count']} → {after[0]['count']}; "
          f"issues del proyecto (X-Hits) {total_before} → {total_after}")
    ok = len(after) == 1 and after[0]["id"] == issue["id"] and int(after[0]["count"]) == int(issue["count"]) + 1 \
        and total_after == total_before
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
