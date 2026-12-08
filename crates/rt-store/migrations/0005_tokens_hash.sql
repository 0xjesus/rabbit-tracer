-- PLAN 3.7: el token de API se guarda como sha256 (hex) más un prefijo de 4 caracteres para reconocerlo en pantalla.
-- Los tokens que ya existen se convierten aquí; los migrados de GlitchTip se hashean al importar.
ALTER TABLE api_tokens ADD COLUMN token_prefix text NOT NULL DEFAULT '';
UPDATE api_tokens SET token_prefix = left(token, 4), token = encode(sha256(convert_to(token, 'UTF8')), 'hex');
ALTER TABLE api_tokens RENAME COLUMN token TO token_hash;
