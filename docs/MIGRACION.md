# Migración de GlitchTip a rabbit-tracer

Cómo pasar los datos de un GlitchTip 6.2.x a rabbit-tracer y cómo comprobar que quedaron iguales. Es la fase 3 del
plan de trabajo. Para cambiar de servidor sin perder eventos, ver «Cambiar de servidor» al final.

## Qué hace

- `rabbit-tracer import-glitchtip --source <url de postgres>` copia el GlitchTip a la base de rabbit-tracer
  (`RT_DATABASE_URL`). Antes aplica las migraciones de rabbit-tracer.
- `rabbit-tracer compare-glitchtip --source <url> [--muestra 1000]` compara las dos bases y termina con código 1 si
  encuentra alguna diferencia.

Reglas:

- **Solo lee el origen.** La sesión se abre con `default_transaction_read_only=on`, y el migrador se niega a seguir
  si el origen no quedó en solo lectura. Además se recomienda un rol con solo `SELECT` (ver abajo).
- **Se puede repetir.** Cada pasada trae lo nuevo y actualiza lo que cambió (estado y contador de issues, por
  ejemplo); informa por tabla cuántas filas nuevas y actualizadas hubo. Una pasada sin cambios en el origen da
  `total: 0 nuevas, 0 actualizadas`.
- **Conserva identidad.** Los ids de organización, proyecto, issue, release y entorno; las llaves públicas (los DSN
  siguen sirviendo); el `short_id` y el contador por proyecto; los hashes de agrupación; las contraseñas (mismo
  formato de Django) y los tokens de API.
- **Los tokens no salen del origen en claro.** El sha256 se calcula en la base de GlitchTip; a rabbit-tracer solo
  llegan el hash y los 4 primeros caracteres.
- **No pisa datos propios.** Si la base destino tiene organizaciones que no vienen de ese GlitchTip y nunca se
  importó, se detiene.

## Qué se copia

| GlitchTip | rabbit-tracer | Cómo |
|---|---|---|
| `users_user` | `users` | Contraseña tal cual; las inutilizables (`!…`) siguen sin servir |
| `organizations_ext_organization` | `organizations` | |
| `organizations_ext_organizationuser` | `organization_users` | Rol 0 a 3; invitaciones (sin usuario) incluidas |
| `teams_team`, `teams_team_members`, `teams_team_projects` | `teams`, `team_members`, `team_projects` | |
| `projects_project`, `projects_projectkey`, `projects_projectcounter` | `projects`, `project_keys`, `project_counters` | |
| `api_tokens_apitoken` | `api_tokens` | sha256 del token, calculado en el origen |
| `environments_*` | `environments`, `environment_projects` | |
| `releases_release`, `releases_release_projects` | `releases`, `release_projects` | |
| `issue_events_issue` + `issue_events_issueindex` | `issues` | El nivel, estado, contador, última vez y texto de búsqueda están en `issueindex`; motor `gt1` |
| `issue_events_issuehash` | `issue_hashes` | |
| `issue_events_issueevent` | `events`, `event_ids` | Por `id` (UUIDv7) desde una marca de agua; la fecha de llegada sale del UUIDv7; se crean las particiones semanales que hagan falta |
| `issue_events_issuetag` + `tagkey` + `tagvalue` | `issue_tag_counts` | Suma por día |
| `issue_events_issueaggregate` | `issue_hourly` | Suma por hora |
| `issue_events_comment`, `issue_events_userreport` | `comments`, `user_reports` | |
| `mfa_authenticator` (allauth) | `user_totp`, `user_recovery_codes` | El secreto TOTP tal cual (allauth no lo cifra). Los códigos de recuperación se derivan de la semilla como lo hace allauth (HMAC-SHA1) y se guardan como sha256; los gastados en GlitchTip llegan gastados. Las llaves WebAuthn no se migran (se avisa) |
| (eventos importados) | `stats_hourly` | Se recalcula de los eventos importados, por tipo, como lo cuenta la ingesta |

No se copian: sesiones de navegador, tokens OAuth (los clientes MCP vuelven a autorizar), Stripe,
tablas de Django y allauth. Si el origen tiene filas en tablas que rabbit-tracer todavía no maneja (alertas, uptime,
releases desplegados, archivos, rendimiento, logs), cada pasada lo avisa con el número de filas: `aviso: no se migra
uptime_monitor: 2 filas`. Las tablas que no conoce también se avisan.

Marca de agua de eventos: se guarda en `import_state` y cada pasada vuelve a leer desde 10 minutos antes de la
última, porque GlitchTip asigna el id al recibir y guarda después, así que un evento con id anterior puede aparecer
tarde. Los que ya estaban se ignoran.

## Qué compara

1. Conteos por tabla (usuarios, organizaciones, miembros, equipos, proyectos, llaves, tokens, entornos, releases,
   issues, hashes, eventos, comentarios, reportes) y, por proyecto, issues y eventos.
2. Campo por campo: organizaciones, proyectos, llaves (de ellas dependen los DSN), comentarios, conteo de cada tag
   por issue y conteo por hora de cada issue. Segundo factor por usuario: el secreto TOTP y los códigos de recuperación
   vigentes (si un usuario gasta un código en rabbit-tracer durante el paralelo, aparece como diferencia).
3. Cada issue: proyecto, `short_id`, título, culprit, nivel, estado, contador, primera y última vez, borrado y el
   conjunto de hashes.
4. Una muestra de eventos (1,000, o todos si son menos), repartida en todo el rango de ids: `event_id`, issue, tipo,
   título, nivel, tags, `data` completo y hashes.
5. Agrupación: el hash de cada evento de la muestra debe llevar, en `issue_hashes` de rabbit-tracer, a la misma
   issue que en GlitchTip. Es lo que hace que los eventos nuevos sigan cayendo en sus issues migradas.

Sobre recalcular el hash: el PLAN pedía recalcularlo con `gt1` desde los eventos originales. GlitchTip no guarda los
originales: guarda una copia procesada sin el `fingerprint` que manda el SDK y con algunos campos limpiados. Por eso
`compare-glitchtip` recalcula desde esa copia solo como dato informativo (en el GlitchTip local: 367 de 404; los 37
restantes son eventos con `fingerprint` propio o casos de prueba con bytes nulos y valores vacíos). Que `gt1` da el
mismo hash que GlitchTip sobre los eventos originales lo prueba la fase 1 con 270 eventos (`compat/diff/`), y que un
evento nuevo cae en su issue migrada lo prueba `compat/migracion/run.sh`.

## Cómo correrlo

Rol de solo lectura en el GlitchTip (lo crea quien administra esa base):

```sql
CREATE ROLE rt_lector LOGIN PASSWORD '<clave>';
GRANT CONNECT ON DATABASE <base> TO rt_lector;
GRANT USAGE ON SCHEMA public TO rt_lector;
GRANT SELECT ON ALL TABLES IN SCHEMA public TO rt_lector;
```

Importar y comparar:

```sh
export RT_DATABASE_URL=postgres://rabbit:<clave>@127.0.0.1:<puerto>/rabbit
rabbit-tracer import-glitchtip --source postgres://rt_lector:<clave>@127.0.0.1:<puerto>/<base>
rabbit-tracer compare-glitchtip --source postgres://rt_lector:<clave>@127.0.0.1:<puerto>/<base>
```

La salida de `import-glitchtip` trae una línea por tabla (`issues: 160 nuevas, 0 actualizadas`), el total y la
duración. La de `compare-glitchtip` termina en `diferencias: 0` cuando todo coincide.

## Pruebas

`compat/migracion/run.sh` corre los criterios de la fase 3 contra el GlitchTip local (`bench/baseline/glitchtip`):
importa a una base vacía y compara, repite sin cambios (0 filas), manda 3 eventos nuevos a GlitchTip e importa
(llegan solo esos), entra con la contraseña de GlitchTip y usa el token migrado en `/api/0/` y `/mcp`, y manda a
rabbit-tracer un evento con un hash que ya existía (cae en la issue migrada).

## Medidas

| Origen | Filas | Primera pasada | Pasada sin cambios | RSS máximo |
|---|---|---|---|---|
| GlitchTip local (corpus de SDK, fixtures y datos de prueba: 404 eventos, 160 issues) | 1,512 | 0.47 s | 0.24 s | 18.4 MB |

## Cambiar de servidor

El orden que se probó para reemplazar un GlitchTip en uso sin cambiar los DSN:

1. Ensayo: copiar un volcado del GlitchTip a otra máquina, importar y comparar (`diferencias: 0`).
2. Levantar rabbit-tracer junto al GlitchTip, en otro puerto, e importar.
3. Espejo: GlitchTip pasa a otro puerto y rabbit-tracer toma el que usaba (el proxy y los DSN no cambian). Una
   última pasada del importador y se apaga para siempre; desde ahí rabbit-tracer guarda cada evento y lo reenvía a
   GlitchTip (`RT_MIRROR_UPSTREAM`). Se compara con eventos reales que los dos tengan lo mismo.
4. Corte: quitar el espejo y detener GlitchTip sin borrarlo, para poder volver.
5. Borrar GlitchTip solo después de unos días sin problemas.

