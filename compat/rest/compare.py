"""Compara dos grabaciones de compat/rest/record.py (GlitchTip de referencia contra rabbit-tracer).

Uso: python3 -I compat/rest/compare.py compat/diff/rest-glitchtip-6.2.6.json <grabación de rabbit-tracer>
Sale con 1 si hay alguna diferencia sin explicar.

Normalización (lo único que se permite distinto):
- fechas que pone el servidor (creación, llegada, primera y última vez) → `{fecha}`, después de comprobar el formato
  de `DjangoJSONEncoder`; las fechas que vienen del SDK se comparan tal cual;
- ids de issues → `{issue:<título>}`; id del servidor de un evento → `{server:<eventID>}`; eventID generado por el
  servidor (CSP) → `{uuid}`;
- host de la URL pública (DSN, permalink, Link) → `{host}`;
- cursores: se decodifican; `o` y `r` se comparan, `p` (posición) solo si no es una fecha del servidor;
- listas de issues: los empates de la clave de orden no tienen orden en GlitchTip; se comparan como conjunto y se
  comprueba que rabbit-tracer respeta la clave con sus propios valores;
- `access` (un set de Python en GlitchTip) se compara como conjunto; `projects` y `teams` del detalle de la
  organización, por id.
"""
import base64
import json
import re
import sys
import urllib.parse

DJ = re.compile(r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d{3})?Z$")
HEX32 = re.compile(r"^[0-9a-f]{32}$")
DATASET_IDS = re.compile(r"^[a-f][0-9]b2c3d4e5f6[0-9a-f]{20}$")
HOSTS = re.compile(r"(localhost:7289|127\.0\.0\.1:7286)")
SERVER_DATES = {"dateCreated", "firstSeen", "lastSeen", "dateJoined", "created", "firstEvent", "lastLogin",
                "dateReceived", "date_received", "date_created"}
EVENT_KEYS = ("eventID", "event_id")


def is_event(v):
    return any(k in v for k in EVENT_KEYS) and ("entries" in v or "exception" in v or "datetime" in v
                                                  or "breadcrumbs" in v or "tags" in v)


class Norm:
    def __init__(self, rec):
        self.issues = {i: "{issue:" + t + "}" for t, i in rec["issue_ids"].items()}
        self.servers = {}
        for c in rec["calls"]:
            self.collect(c["response"]["body"])

    def collect(self, v):
        if isinstance(v, dict):
            if is_event(v) and isinstance(v.get("id"), str) and HEX32.match(v["id"]):
                ev = v.get("eventID") or v.get("event_id")
                self.servers[v["id"]] = "{server:" + ev + "}" if DATASET_IDS.match(ev or "") else "{server}"
            for x in v.values():
                self.collect(x)
        elif isinstance(v, list):
            for x in v:
                self.collect(x)

    def date(self, path, x):
        if x is None:
            return None
        if not isinstance(x, str) or not DJ.match(x):
            raise ValueError(f"{path}: fecha con formato inválido {x!r}")
        return "{fecha}"

    def text(self, s):
        s = HOSTS.sub("{host}", s)
        s = re.sub(r"/issues/(\d+)", lambda m: "/issues/" + self.issues.get(m.group(1), m.group(1)), s)
        return s

    def __call__(self, v, path=""):
        if isinstance(v, dict):
            event = is_event(v)
            csp = v.get("type") == "csp"
            out = {}
            for k, x in v.items():
                p = f"{path}.{k}"
                if k in SERVER_DATES and not (event and k in ("dateCreated", "date_created") and not csp):
                    out[k] = self.date(p, x)
                elif event and csp and k in ("timestamp", "datetime"):
                    out[k] = "{fecha}"
                elif k == "id" and isinstance(x, str) and "shortId" in v:
                    out[k] = self.issues.get(x, x)
                elif k in ("group_id", "groupID") and isinstance(x, str):
                    out[k] = self.issues.get(x, x)
                elif k == "id" and event and isinstance(x, str) and HEX32.match(x):
                    out[k] = self.servers.get(x, "{server?}")
                elif k in ("previousEventID", "nextEventID") and isinstance(x, str):
                    out[k] = self.servers.get(x, "{server?}")
                elif k in EVENT_KEYS and isinstance(x, str) and not DATASET_IDS.match(x):
                    out[k] = "{uuid}"
                elif k == "access" and isinstance(x, list):
                    out[k] = sorted(x)
                elif k in ("projects", "teams") and isinstance(x, list) and "access" in v:
                    out[k] = sorted((self(i, p) for i in x), key=lambda i: str(i.get("id")))
                else:
                    out[k] = self(x, p)
            return out
        if isinstance(v, list):
            return [self(x, path) for x in v]
        if isinstance(v, str):
            return self.text(v)
        return v

    def link(self, value):
        if value is None:
            return None

        def cursor(m):
            raw = urllib.parse.unquote(m.group(1))
            try:
                tokens = dict(urllib.parse.parse_qsl(base64.b64decode(raw).decode(), keep_blank_values=True))
            except ValueError:
                return "cursor=" + raw
            p = tokens.get("p")
            if p is not None and re.match(r"^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d", p):
                tokens["p"] = "{fecha}"
            elif p is not None and re.match(r"^[0-9a-f-]{36}$", p):
                tokens["p"] = self.servers.get(p.replace("-", ""), "{server?}")
            return "cursor=" + json.dumps(tokens, sort_keys=True)

        v = re.sub(r'cursor="?([A-Za-z0-9+/=%]+)"?', cursor, value)
        return self.text(v)


def _priority(i):
    import datetime
    import math
    t = datetime.datetime.fromisoformat(i["lastSeen"].replace("Z", "+00:00")).timestamp()
    return math.log10(int(i["count"])) + t / 300000.0


SORT_KEYS = {
    s: f for k, f in {
        "last_seen": lambda i: i["lastSeen"], "first_seen": lambda i: i["firstSeen"],
        "count": lambda i: int(i["count"]), "priority": _priority}.items() for s in (k, "-" + k)
}


def tie_groups(raw, norm, sort):
    """Agrupa los issues por su clave de orden (con los valores crudos de su servidor); dentro de cada grupo el
    orden no está definido en GlitchTip, así que se ordena por el texto normalizado."""
    keys = [SORT_KEYS[sort](x) for x in raw]
    desc = sort.startswith("-")
    ordered = keys == sorted(keys, reverse=desc)
    groups, out = [], []
    for k, n in zip(keys, norm):
        if groups and groups[-1][0] == k:
            groups[-1][1].append(n)
        else:
            groups.append((k, [n]))
    for _, g in groups:
        out.extend(sorted(g, key=lambda x: json.dumps(x, sort_keys=True)))
    return out, ordered


def main():
    gt, rt = json.load(open(sys.argv[1])), json.load(open(sys.argv[2]))
    gn, rn = Norm(gt), Norm(rt)
    rcalls = {c["label"]: c for c in rt["calls"]}
    problems, equal = [], 0
    for g in gt["calls"]:
        label = g["label"]
        r = rcalls.get(label)
        if r is None:
            problems.append((label, "falta", None, None))
            continue
        gr, rr = g["response"], r["response"]
        diffs = []
        if gr["status"] != rr["status"]:
            diffs.append(("status", gr["status"], rr["status"]))
        gh, rh = dict(gr["headers"]), dict(rr["headers"])
        for h in sorted(set(gh) | set(rh)):
            a, b = gh.get(h), rh.get(h)
            if h == "link":
                a, b = gn.link(a), rn.link(b)
            if a != b:
                diffs.append((f"cabecera {h}", a, b))
        try:
            gb, rb = gn(gr["body"]), rn(rr["body"])
        except ValueError as e:
            diffs.append(("fecha", None, str(e)))
            gb = rb = None
        path = g["path"]
        if isinstance(gb, list) and gb and isinstance(gr["body"][0], dict) and "shortId" in gr["body"][0] \
                and isinstance(rr["body"], list):
            query = dict(urllib.parse.parse_qsl(path.split("?", 1)[1])) if "?" in path else {}
            sort = query.get("sort", "-last_seen")
            gb, _ = tie_groups(gr["body"], gb, sort)
            rb, ordered = tie_groups(rr["body"], rb, sort)
            if not ordered:
                diffs.append(("orden", sort, [i.get("id") for i in rr["body"]]))
        if gb != rb:
            diffs.append(("cuerpo", gb, rb))
        if diffs:
            problems.append((label, diffs))
        else:
            equal += 1
    for p in problems:
        print("DIFERENCIA:", p[0])
        if len(p) == 2:
            for what, a, b in p[1]:
                print(f"   {what}")
                if what == "cuerpo":
                    show_diff(a, b)
                else:
                    print("     glitchtip:", json.dumps(a, ensure_ascii=False)[:600])
                    print("     rabbit:   ", json.dumps(b, ensure_ascii=False)[:600])
        else:
            print("   ", p[1:])
    print(f"iguales: {equal}; diferencias sin explicar: {len(problems)}")
    sys.exit(1 if problems else 0)


def show_diff(a, b, path="", out=None, limit=12):
    out = [] if out is None else out
    if len(out) >= limit:
        return out
    if isinstance(a, dict) and isinstance(b, dict):
        for k in list(a) + [k for k in b if k not in a]:
            if k not in b:
                out.append(f"{path}.{k}: falta en rabbit (glitchtip {json.dumps(a[k], ensure_ascii=False)[:200]})")
            elif k not in a:
                out.append(f"{path}.{k}: sobra en rabbit ({json.dumps(b[k], ensure_ascii=False)[:200]})")
            elif a[k] != b[k]:
                show_diff(a[k], b[k], f"{path}.{k}", out, limit)
    elif isinstance(a, list) and isinstance(b, list) and len(a) == len(b):
        for i, (x, y) in enumerate(zip(a, b)):
            if x != y:
                show_diff(x, y, f"{path}[{i}]", out, limit)
    else:
        out.append(f"{path}: glitchtip {json.dumps(a, ensure_ascii=False)[:300]} | rabbit {json.dumps(b, ensure_ascii=False)[:300]}")
    if path == "":
        for line in out[:limit]:
            print("     " + line)
    return out


if __name__ == "__main__":
    main()
