# Siembra del GlitchTip local para la prueba diferencial del MCP (fase 2). Corre después de bench/baseline/glitchtip/seed.py:
#   docker compose exec -T web ./manage.py shell < compat/mcp/seed_glitchtip.py
# Valores fijos y falsos, solo para pruebas locales.
import uuid
from apps.api_tokens.models import APIToken
from apps.organizations_ext.models import Organization
from apps.projects.models import Project, ProjectKey
from apps.teams.models import Team
from apps.users.models import User

ALL = ["project:read", "project:write", "project:admin", "project:releases", "team:read", "team:write", "team:admin",
       "event:read", "event:write", "event:admin", "org:read", "org:write", "org:admin", "member:read", "member:write",
       "member:admin"]


def token(user, value, scopes):
    if not APIToken.objects.filter(token=value).exists():
        t = APIToken.objects.create(user=user, label=value[:4])
        APIToken.objects.filter(pk=t.pk).update(token=value)
        t.refresh_from_db()
        t.add_permissions(scopes)


def project(org, slug, name, platform, key):
    p, _ = Project.objects.get_or_create(slug=slug, organization=org, defaults={"name": name, "platform": platform})
    ProjectKey.objects.filter(project=p).exclude(public_key=uuid.UUID(key)).delete()
    ProjectKey.objects.get_or_create(project=p, public_key=uuid.UUID(key))
    return p


bench_user = User.objects.get(email="bench@example.com")
bench = Organization.objects.get(slug="bench")
Project.objects.filter(slug="bench", organization=bench).update(platform="python")
web = project(bench, "web", "Web Ñandú 🚀", "javascript", "1" * 32)
Team.objects.get(slug="bench", organization=bench).projects.add(web)
token(bench_user, "d" * 64, ["org:read"])

other = User.objects.filter(email="otra@example.com").first() or User.objects.create_user(
    email="otra@example.com", password="otra-pass-local")
otra, _ = Organization.objects.get_or_create(slug="otra", defaults={"name": "Otra"})
if not otra.users.filter(pk=other.pk).exists():
    otra.add_user(other)
secreto = project(otra, "secreto", "Secreto", "node", "2" * 32)
token(other, "c" * 64, ALL)
print("MCP_SEED_OK bench=%s web=%s secreto=%s" % (Project.objects.get(slug="bench", organization=bench).id, web.id, secreto.id))
