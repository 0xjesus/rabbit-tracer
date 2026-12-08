#!/usr/bin/env bash
# Vuelve a clonar el código de GlitchTip que citan los informes de docs/referencia/.
# Los clones van a .referencia/ (ignorada por git). Solo lectura: no se compila ni se ejecuta nada de ahí.
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p .referencia && cd .referencia
clonar() { # <url> <ref> <carpeta>
  [ -d "$3" ] && { echo "ya existe $3"; return; }
  git clone --depth 1 --branch "$2" "$1" "$3" && rm -rf "$3/.git"
  # Los clones traen instrucciones para agentes de OTRO proyecto (CLAUDE.md, AGENTS.md). Se renombran para que
  # ninguna sesión las cargue como instrucciones propias: son material de lectura, no reglas de este repo.
  find "$3" \( -iname 'CLAUDE.md' -o -iname 'CLAUDE.local.md' -o -iname 'AGENTS.md' -o -iname 'GEMINI.md' \) -print0 |
    while IFS= read -r -d '' f; do mv "$f" "${f%.md}.upstream.txt"; done
  find "$3" \( -name '.mcp.json' -o -name '.claude' -o -name '.cursor' -o -name '.cursorrules' \) -exec rm -rf {} + 2>/dev/null || true
}
clonar https://gitlab.com/glitchtip/glitchtip-backend.git  v6.2.6  glitchtip-backend-6.2.6    # versión de referencia
clonar https://gitlab.com/glitchtip/glitchtip-backend.git  master  glitchtip-backend-master   # 7.0.x (los informes citan el commit cfdd94b)
clonar https://gitlab.com/glitchtip/glitchtip-frontend.git master  glitchtip-frontend
clonar https://gitlab.com/glitchtip/glitchtip-rust.git     v0.9.0  glitchtip-rust-0.9.0       # el que fija 6.2.6
clonar https://gitlab.com/glitchtip/glitchtip-rust.git     v0.12.0 glitchtip-rust-0.12.0
