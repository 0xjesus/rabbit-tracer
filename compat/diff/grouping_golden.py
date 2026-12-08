"""Genera el archivo dorado de agrupación: lo que GlitchTip 6.2.6 calcula para cada evento de entrada.

Entradas: los eventos del corpus de SDK (`compat/corpus/sdk`), los eventos de prueba de GlitchTip
(`compat/corpus/glitchtip/events_test_data`) y los casos sintéticos de `grouping_cases.py`. Cada uno se manda al
GlitchTip local como envelope con un `event_id` nuevo, a un proyecto creado para esta corrida (así ninguna issue viene
de una corrida anterior); después se lee de su base el título, culprit, nivel, tipo, tags, metadata y hash. Las pruebas de `rt-grouping` comparan contra este archivo sin necesitar GlitchTip.

Uso: compat/sdk/python/.venv-3.0.2/bin/python -I compat/diff/grouping_golden.py \
        --base http://127.0.0.1:7289 --out compat/diff/grouping-glitchtip-6.2.6.json
"""
import argparse
import base64
import gzip
import json
import pathlib
import subprocess
import sys
import time
import urllib.request
import uuid
import zlib

import brotli
import zstandard

sys.path.insert(0, str(pathlib.Path(__file__).parent))
from grouping_cases import CASES  # noqa: E402

ROOT = pathlib.Path(__file__).resolve().parents[2]

ap = argparse.ArgumentParser()
ap.add_argument("--base", required=True)
ap.add_argument("--out", required=True)
args = ap.parse_args()


def decode(body, enc):
    if enc == "gzip":
        return gzip.decompress(body)
    if enc == "deflate":
        return zlib.decompress(body)
    if enc == "br":
        return brotli.decompress(body)
    if enc == "zstd":
        return zstandard.ZstdDecompressor().decompressobj().decompress(body)
    return body


def envelope_events(raw):
    """Payloads de los ítems `event` de un envelope (framing por salto de línea o `length`)."""
    out, pos = [], raw.find(b"\n") + 1
    while 0 < pos < len(raw):
        nl = raw.find(b"\n", pos)
        line = raw[pos:] if nl < 0 else raw[pos:nl]
        pos = len(raw) if nl < 0 else nl + 1
        try:
            hdr = json.loads(line)
        except ValueError:
            break
        if "length" in hdr:
            payload, pos = raw[pos:pos + hdr["length"]], pos + hdr["length"] + 1
        else:
            nl = raw.find(b"\n", pos)
            payload = raw[pos:] if nl < 0 else raw[pos:nl]
            pos = len(raw) if nl < 0 else nl + 1
        if hdr.get("type") == "event":
            out.append(json.loads(payload))
    return out


inputs = []
for f in sorted((ROOT / "compat/corpus/sdk").rglob("*.json")):
    case = json.loads(f.read_text())
    raw = decode(base64.b64decode(case["body_b64"]), case["headers"].get("content-encoding"))
    events = envelope_events(raw) if "envelope" in case["path"] else [json.loads(raw)] if "store" in case["path"] else []
    for i, ev in enumerate(events):
        inputs.append((f"sdk/{f.parent.name}/{f.stem}#{i}", ev))
for f in sorted((ROOT / "compat/corpus/glitchtip/events_test_data").rglob("*.json")):
    ev = json.loads(f.read_text())
    if isinstance(ev, dict) and ev.get("type") != "transaction" and "spans" not in ev:
        inputs.append((f"glitchtip/{f.relative_to(ROOT / 'compat/corpus/glitchtip/events_test_data')}", ev))
for name, ev in CASES:
    inputs.append((f"synthetic/{name}", ev))

# Proyecto nuevo en la organización de la siembra (bench/baseline/glitchtip/seed.py), con su propia llave.
KEY = uuid.uuid4().hex
SLUG = f"golden-{KEY[:8]}"
out = subprocess.run(
    ["docker", "exec", "-i", "rt-glitchtip-web-1", "./manage.py", "shell"], check=True, capture_output=True, text=True,
    input=f"""import uuid
from apps.organizations_ext.models import Organization
from apps.projects.models import Project, ProjectKey
p = Project.objects.create(slug="{SLUG}", name="{SLUG}", organization=Organization.objects.get(slug="bench"))
ProjectKey.objects.filter(project=p).delete()
ProjectKey.objects.create(project=p, public_key=uuid.UUID("{KEY}"))
print("PROJECT_ID", p.id)
""").stdout
PROJECT = int(out.split("PROJECT_ID")[1].split()[0])

ids = {}
for name, ev in inputs:
    ev = dict(ev)
    ev["event_id"] = eid = uuid.uuid4().hex
    ids[eid] = name
    body = json.dumps({"event_id": eid}).encode() + b"\n" + b'{"type":"event"}\n' + json.dumps(ev).encode() + b"\n"
    req = urllib.request.Request(f"{args.base}/api/{PROJECT}/envelope/?sentry_key={KEY}", data=body, method="POST")
    urllib.request.urlopen(req, timeout=30).read()


def query(sql):
    return subprocess.run(["docker", "exec", "rt-glitchtip-postgres-1", "psql", "-U", "postgres", "-tAc", sql],
                          check=True, capture_output=True, text=True).stdout


id_list = ",".join(f"'{uuid.UUID(e)}'" for e in ids)
for _ in range(120):
    n = int(query(f"select count(*) from issue_events_issueevent where event_id in ({id_list})"))
    if n >= len(ids):
        break
    time.sleep(1)
time.sleep(3)
rows = query(f"""select json_agg(json_build_object(
    'event_id', replace(e.event_id::text, '-', ''), 'title', e.title, 'culprit', e.transaction, 'level', e.level,
    'type', e.type, 'tags', e.tags, 'hashes', e.hashes, 'metadata', e.data->'metadata', 'issue_id', e.issue_id,
    'issue_title', i.title, 'issue_culprit', i.culprit, 'issue_metadata', i.metadata, 'issue_type', i.type,
    'data', e.data))
  from issue_events_issueevent e join issue_events_issue i on i.id = e.issue_id where e.event_id in ({id_list})""")
by_id = {r["event_id"]: r for r in json.loads(rows or "[]") or []}

golden = []
for name, ev in inputs:
    eid = next(k for k, v in ids.items() if v == name)
    golden.append({"name": name, "input": ev, "expected": by_id.get(eid)})
with open(args.out, "w") as fh:
    json.dump({"glitchtip": "6.2.6", "cases": golden}, fh, indent=1, ensure_ascii=False, sort_keys=True)
missing = [g["name"] for g in golden if g["expected"] is None]
print(f"{len(golden)} casos, {len(golden) - len(missing)} guardados por GlitchTip; sin guardar: {missing}")
