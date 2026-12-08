"""Resume el corpus grabado: por fuente, cuántas peticiones, rutas, compresión y tipos de ítem.

Uso: python3 -I compat/tools/corpus_summary.py [compat/corpus/sdk]
"""
import base64, collections, gzip, json, pathlib, sys, zlib

root = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else "compat/corpus/sdk")


def decode(case):
    raw = base64.b64decode(case["body_b64"])
    enc = case["headers"].get("content-encoding", "")
    if enc == "gzip":
        return gzip.decompress(raw), enc
    if enc == "deflate":
        return zlib.decompress(raw), enc
    if enc == "br":
        try:
            import brotli  # opcional
            return brotli.decompress(raw), enc
        except ImportError:
            return None, enc
    return raw, enc or "none"


def items(path, body):
    if body is None:
        return ["?comprimido"]
    if "/envelope" not in path and "/tunnel" not in path:
        return ["store-json"]
    lines = body.split(b"\n")
    out, i = [], 1
    while i < len(lines):
        if not lines[i].strip():
            i += 1
            continue
        try:
            h = json.loads(lines[i])
        except ValueError:
            out.append("?cabecera")
            break
        t = h.get("type", "?")
        out.append(t)
        if "length" in h:
            # Ítem con longitud: salta los bytes declarados (puede contener saltos de línea).
            rest = b"\n".join(lines[i + 1 :])
            rest = rest[h["length"] + 1 :]
            lines = [b""] + rest.split(b"\n")
            i = 1
        else:
            i += 2
    return out


total = 0
for src in sorted(p for p in root.iterdir() if p.is_dir()):
    cases = sorted(src.glob("*.json"))
    total += len(cases)
    types, paths, encs = collections.Counter(), collections.Counter(), collections.Counter()
    for f in cases:
        c = json.loads(f.read_text())
        body, enc = decode(c)
        encs[enc] += 1
        paths[c["path"].split("/")[-2] if c["path"].endswith("/") else c["path"]] += 1
        types.update(items(c["path"], body))
    print(f"{src.name}: {len(cases)} peticiones | rutas {dict(paths)} | compresión {dict(encs)}")
    print(f"    ítems {dict(sorted(types.items()))}")
print(f"TOTAL peticiones SDK: {total}")
