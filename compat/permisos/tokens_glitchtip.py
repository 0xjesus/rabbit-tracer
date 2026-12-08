# Tokens del usuario bench a los que les falta una familia de scopes, para compat/permisos (valores falsos y locales):
#   docker compose exec -T web ./manage.py shell < compat/permisos/tokens_glitchtip.py
from apps.api_tokens.models import APIToken
from apps.users.models import User

ALL = ["project:read", "project:write", "project:admin", "project:releases", "team:read", "team:write", "team:admin",
       "event:read", "event:write", "event:admin", "org:read", "org:write", "org:admin", "member:read", "member:write",
       "member:admin"]
user = User.objects.get(email="bench@example.com")
for value, drop in (("e" * 64, "org:"), ("f" * 64, "project:"), ("a" * 64, "event:"), ("9" * 64, ("event:write", "event:admin"))):
    APIToken.objects.filter(token=value).delete()
    t = APIToken.objects.create(user=user, label=value[:4])
    APIToken.objects.filter(pk=t.pk).update(token=value)
    t.refresh_from_db()
    t.add_permissions([s for s in ALL if not s.startswith(drop)])
print("TOKENS_OK")
