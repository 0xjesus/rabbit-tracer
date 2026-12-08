"""Manda 3 eventos nuevos al GlitchTip local (dos a una issue que ya existe y uno a una issue nueva) y espera a que
el worker los guarde. Uso: python3 -I compat/migracion/nuevos.py --base http://127.0.0.1:7289 --wait-db <dir compose>"""
import argparse
import json
import subprocess
import sys
import time
import urllib.request
import uuid

KEY = "0123456789abcdef0123456789abcdef"  # proyecto bench


def send(base, body):
    req = urllib.request.Request(f"{base}/api/1/store/?sentry_key={KEY}&sentry_version=7", data=json.dumps(body).encode(),
                                 headers={"Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=30) as r:
        assert r.status == 200, r.status


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", required=True)
    ap.add_argument("--wait-db", required=True)
    a = ap.parse_args()
    ids = [uuid.uuid4().hex for _ in range(3)]
    ts = time.time()
    same = {"platform": "python", "level": "error", "message": "pago rechazado por el banco (migración)"}
    send(a.base, {**same, "event_id": ids[0], "timestamp": ts})
    send(a.base, {**same, "event_id": ids[1], "timestamp": ts + 1})
    send(a.base, {"platform": "python", "level": "warning", "event_id": ids[2], "timestamp": ts + 2,
                  "message": f"issue nueva {ids[2][:8]}"})
    q = "SELECT count(*) FROM issue_events_issueevent WHERE event_id IN (%s)" % ",".join(f"'{i}'" for i in ids)
    for _ in range(120):
        out = subprocess.run(["docker", "compose", "exec", "-T", "postgres", "psql", "-U", "postgres", "-qAt", "-c", q],
                             cwd=a.wait_db, capture_output=True, text=True).stdout.strip()
        if out == "3":
            print("3 eventos nuevos guardados en GlitchTip:", " ".join(ids))
            return
        time.sleep(0.5)
    sys.exit("GlitchTip no guardó los 3 eventos")


if __name__ == "__main__":
    main()
