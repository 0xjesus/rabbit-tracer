-- Segundo factor (PLAN fase 4): TOTP, códigos de recuperación y el reto entre la contraseña y el código.
-- El secreto se guarda en base32 sin cifrar, como el adaptador por defecto de allauth en GlitchTip.
CREATE TABLE user_totp (
    user_id bigint PRIMARY KEY REFERENCES users ON DELETE CASCADE,
    secret text NOT NULL,
    -- Último paso de 30 s aceptado: un código no sirve dos veces.
    last_step bigint NOT NULL DEFAULT 0,
    created timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE user_recovery_codes (
    user_id bigint NOT NULL REFERENCES users ON DELETE CASCADE,
    code_hash text NOT NULL,
    used timestamptz,
    PRIMARY KEY (user_id, code_hash)
);

CREATE TABLE login_challenges (
    key_hash text PRIMARY KEY,
    user_id bigint NOT NULL REFERENCES users ON DELETE CASCADE,
    attempts int NOT NULL DEFAULT 0,
    expires timestamptz NOT NULL
);
