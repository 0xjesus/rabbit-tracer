"""Escenarios de sentry-sdk (Python) para el corpus y las pruebas de compatibilidad (PLAN 6.3).

Uso: SENTRY_DSN=... .venv-<versión>/bin/python scenarios.py [main|uncaught|ratelimit]
Cada evento lleva el tag `scenario`. Cada escenario que el SDK no soporta se informa y se salta. Datos inventados.
"""
import contextlib
import os
import sys

import sentry_sdk

MAJOR = int(sentry_sdk.VERSION.split(".")[0])
mode = sys.argv[1] if len(sys.argv) > 1 else "main"


def before_send(event, hint):
    return None if event.get("tags", {}).get("drop") == "yes" else event


opts = dict(
    dsn=os.environ["SENTRY_DSN"],
    release="compat-py@3.1.0",
    server_name="compat-host",
    environment="compat",
    traces_sample_rate=1.0,
    send_client_reports=True,
    before_send=before_send,
)
if MAJOR == 2:
    opts["_experiments"] = {"enable_logs": True}
sentry_sdk.init(**opts)


@contextlib.contextmanager
def scope(name):
    """Scope aislado con el tag del escenario, con el API de cada versión."""
    if hasattr(sentry_sdk, "new_scope"):
        cm = sentry_sdk.new_scope()
    else:
        cm = sentry_sdk.push_scope()
    with cm as s:
        s.set_tag("scenario", name)
        yield s


def run(name, fn):
    try:
        with scope(name) as s:
            fn(s)
    except Exception as e:  # noqa: BLE001 - un escenario no soportado no debe cortar los demás
        print(f"  [{name}] no soportado: {type(e).__name__}: {e}")


def raise_and_capture(exc):
    try:
        raise exc
    except Exception:
        sentry_sdk.capture_exception()


def nested():
    try:
        try:
            raise KeyError("user_id")
        except KeyError as inner:
            raise RuntimeError("outer failure") from inner
    except Exception:
        sentry_sdk.capture_exception()


if mode == "uncaught":
    # El excepthook del SDK reporta y luego Python termina con error.
    sentry_sdk.set_tag("scenario", "uncaught")
    raise ValueError("compat python uncaught")

if mode == "ratelimit":
    # Con el proyecto limitado (429 + Retry-After), el SDK debe mandar solo el primer envío y callar el resto.
    run("ratelimit-1", lambda s: raise_and_capture(ValueError("compat py rate limited 1")))
    sentry_sdk.flush(5)
    __import__("time").sleep(1)
    for i in range(2, 5):
        run(f"ratelimit-{i}", lambda s, i=i: raise_and_capture(ValueError(f"compat py rate limited {i}")))
    sentry_sdk.flush(5)
    if hasattr(sentry_sdk, "get_client"):
        sentry_sdk.get_client().close(5)
    sys.exit(0)

run("capture-exception", lambda s: raise_and_capture(ZeroDivisionError("division by zero")))
for level in ["debug", "info", "warning", "error", "fatal"]:
    run(f"message-{level}", lambda s, level=level: sentry_sdk.capture_message(f"compat py message {level}", level=level))


def context(s):
    s.set_user({"id": "py-1", "email": "persona@example.com"})
    s.set_tag("component", "worker")
    s.set_extra("job", {"id": 9})
    s.set_context("runtime_extra", {"queue": "default"})
    sentry_sdk.add_breadcrumb(category="db", message="SELECT 1", level="info")
    raise_and_capture(ValueError("compat py error with context"))


run("context", context)
run("fingerprint", lambda s: (setattr(s, "fingerprint", ["{{ default }}", "py"]), raise_and_capture(TypeError("compat py fingerprint"))))
run("unicode", lambda s: raise_and_capture(ValueError("Falló «firma» ✍️ — ñandú")))
run("nested-cause", lambda s: nested())
run("dropped-by-before-send", lambda s: (s.set_tag("drop", "yes"), raise_and_capture(ValueError("dropped"))))
run("big-payload", lambda s: (s.set_extra("blob", "abcdefghij0123456789" * 3000), raise_and_capture(ValueError("compat py big payload"))))


def attachment(s):
    s.add_attachment(bytes=b"contenido de prueba", filename="nota.txt", content_type="text/plain")
    raise_and_capture(ValueError("compat py with attachment"))


run("attachment", attachment)


def tracing(s):
    if MAJOR >= 3:
        from sentry_sdk import traces

        # 3.x: spans v2 con atributos, sin `op` ni transacciones.
        with traces.start_span(name="compat-job", attributes={"sentry.op": "task"}):
            with traces.start_span(name="SELECT * FROM t WHERE id = %s", attributes={"sentry.op": "db.query"}):
                pass
    else:
        with sentry_sdk.start_transaction(name="compat-job", op="task"):
            with sentry_sdk.start_span(op="db.query", description="SELECT * FROM t WHERE id = %s"):
                pass


run("tracing", tracing)


def logs(s):
    logger = getattr(sentry_sdk, "logger", None)
    if logger is None:
        raise RuntimeError("sin sentry_sdk.logger")
    logger.info("compat py log {n}", n=7)
    logger.error("compat py log error")


run("logs", logs)


def checkin(s):
    from sentry_sdk.crons import capture_checkin

    cfg = {"schedule": {"type": "crontab", "value": "0 * * * *"}, "checkin_margin": 2, "max_runtime": 10, "timezone": "UTC"}
    cid = capture_checkin(monitor_slug="compat-py-job", status="in_progress", monitor_config=cfg)
    capture_checkin(monitor_slug="compat-py-job", check_in_id=cid, status="ok", duration=1.2)


run("check-in", checkin)


def feedback(s):
    fn = getattr(sentry_sdk, "capture_feedback", None) or getattr(sentry_sdk, "capture_user_feedback", None)
    if fn is None:
        raise RuntimeError("sin API de feedback")
    fn(message="compat py feedback", name="Persona", email="persona@example.com")


run("feedback", feedback)

sentry_sdk.flush(5)
if hasattr(sentry_sdk, "get_client"):
    sentry_sdk.get_client().close(5)
print(f"python {sentry_sdk.VERSION}: escenarios terminados")
