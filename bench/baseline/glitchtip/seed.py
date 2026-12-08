# Siembra idempotente del GlitchTip local: usuario, organización, equipo, proyecto, llave y token conocidos.
# Uso: docker compose exec -T web ./manage.py shell < seed.py
# Valores fijos y falsos, solo para pruebas locales.
import uuid
from allauth.account.models import EmailAddress
from apps.api_tokens.models import APIToken
from apps.organizations_ext.models import Organization
from apps.projects.models import Project, ProjectKey
from apps.teams.models import Team
from apps.users.models import User

EMAIL, PASSWORD = "bench@example.com", "bench-pass-local"
TOKEN = "b" * 64
KEY = uuid.UUID("0123456789abcdef0123456789abcdef")
SCOPES = ["project:read", "project:write", "project:admin", "project:releases", "team:read", "team:write",
          "team:admin", "event:read", "event:write", "event:admin", "org:read", "org:write", "org:admin",
          "member:read", "member:write", "member:admin"]

user = User.objects.filter(email=EMAIL).first() or User.objects.create_superuser(email=EMAIL, password=PASSWORD)
EmailAddress.objects.get_or_create(user=user, email=EMAIL, defaults={"primary": True, "verified": True})
org, _ = Organization.objects.get_or_create(slug="bench", defaults={"name": "bench"})
if not org.users.filter(pk=user.pk).exists():
    org.add_user(user)
project, _ = Project.objects.get_or_create(slug="bench", organization=org, defaults={"name": "bench"})
team, _ = Team.objects.get_or_create(slug="bench", organization=org)
team.members.add(org.organization_users.get(user=user))
team.projects.add(project)
ProjectKey.objects.filter(project=project).exclude(public_key=KEY).delete()
ProjectKey.objects.get_or_create(project=project, public_key=KEY)
if not APIToken.objects.filter(token=TOKEN).exists():
    t = APIToken.objects.create(user=user, label="bench")
    APIToken.objects.filter(pk=t.pk).update(token=TOKEN)
    t.refresh_from_db()
    t.add_permissions(SCOPES)
print("SEED_OK project_id=%s dsn=http://%s@127.0.0.1:7289/%s" % (project.id, KEY.hex, project.id))
