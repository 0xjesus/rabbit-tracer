-- OAuth 2.1 del MCP (fase 2): lo que guarda el SDK de MCP de Python en GlitchTip 6.2.6 (`apps/oauth`), con los
-- secretos siempre como sha256. Los access tokens van en la base (GlitchTip los guarda solo en la caché).

-- Respuesta del registro tal cual (sin el secreto), para devolver los mismos campos y validar redirect y scopes.
ALTER TABLE oauth_clients ADD COLUMN client_info jsonb NOT NULL DEFAULT '{}';
ALTER TABLE oauth_clients ADD COLUMN client_secret_expires_at bigint;

-- Scopes como lista en el orden pedido (la respuesta del token los repite así), además del bitfield.
ALTER TABLE oauth_codes ADD COLUMN scope_list text NOT NULL DEFAULT '';
ALTER TABLE oauth_codes ADD COLUMN redirect_explicit boolean NOT NULL DEFAULT true;
ALTER TABLE oauth_tokens ADD COLUMN scope_list text NOT NULL DEFAULT '';
-- En un refresh token: el sha256 del access token emitido con él (se borra al rotar o revocar).
ALTER TABLE oauth_tokens ADD COLUMN access_hash text;
ALTER TABLE oauth_tokens ADD COLUMN revoked boolean NOT NULL DEFAULT false;
ALTER TABLE oauth_tokens ADD COLUMN resource text;
CREATE INDEX oauth_tokens_access_hash ON oauth_tokens (access_hash) WHERE access_hash IS NOT NULL;

-- Pedido de autorización pendiente de consentimiento: GlitchTip lo firma y lo pasa en la URL (`?data=`); aquí se
-- guarda con un id al azar y vence a los 10 minutos.
CREATE TABLE oauth_requests (
    id_hash text PRIMARY KEY,
    data jsonb NOT NULL,
    expires timestamptz NOT NULL
);
