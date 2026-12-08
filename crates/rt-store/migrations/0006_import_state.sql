-- Estado del migrador de GlitchTip (fase 3): marca de agua de eventos y fecha de cada pasada.
CREATE TABLE import_state (
    key text PRIMARY KEY,
    value text NOT NULL,
    updated timestamptz NOT NULL DEFAULT now()
);
