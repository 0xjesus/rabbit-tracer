"""Casos sintéticos de borde para la prueba diferencial de agrupación (motor gt1 contra GlitchTip 6.2.6).

Cada caso es (nombre, payload del evento). Cubren lo que entra al hash: título, culprit, tipo y fingerprint, y las
normalizaciones previas del esquema (informe A, 5.3 y 11.20-31). Datos inventados.
"""

LONG = "x" * 150
FRAMES_JS = [
    {"function": "outer", "module": "app/outer", "filename": "/srv/app/outer.js", "lineno": 1, "in_app": True},
    {"function": "inner", "module": "app/inner", "filename": "/srv/app/inner.js", "lineno": 9, "in_app": True},
    {"function": "lib", "filename": "/srv/node_modules/lib/index.js", "lineno": 3, "in_app": False},
]


def exc(type_="ValueError", value="boom", frames=None, **extra):
    e = {"type": type_, "value": value}
    if frames is not None:
        e["stacktrace"] = {"frames": frames}
    e.update(extra)
    return e


def error(*excs, **top):
    ev = {"platform": top.pop("platform", "python"), "exception": {"values": list(excs)}}
    ev.update(top)
    return ev


CASES = [
    ("plain_error", error(exc())),
    ("same_error_same_issue", error(exc())),
    ("value_none", error(exc(value=None))),
    ("value_empty", error(exc(value=""))),
    ("type_none", error(exc(type_=None, value="sin tipo"))),
    ("type_and_value_none_dropped", error({"type": None, "value": None}, exc("KeyError", "k"))),
    ("only_typeless_valueless", error({"type": None, "value": None, "module": "m"})),
    ("value_number", error(exc(value=42))),
    ("type_number", error(exc(type_=7, value="tipo numérico"))),
    ("multiline_value", error(exc(value="primera línea\nsegunda línea\ntercera"))),
    ("value_long", error(exc(value=LONG))),
    ("value_99_chars", error(exc("E", "y" * 97))),
    ("value_100_chars", error(exc("E", "y" * 98))),
    ("type_long", error(exc(type_="T" * 200, value="v"))),
    ("value_crlf", error(exc(value="línea\r\notra"))),
    ("value_only_newline", error(exc(value="\nsegunda"))),
    ("last_exception_wins", error(exc("First", "uno"), exc("Second", "dos"))),
    ("exception_as_list", {"platform": "python", "exception": [exc("ListForm", "lista")]}),
    ("exception_empty_list", {"platform": "python", "exception": [], "message": "sin excepciones"}),
    ("exception_values_empty", {"platform": "python", "exception": {"values": []}, "message": "values vacío"}),
    ("synthetic_with_function", error(exc("Sig", "SIGSEGV", [{"function": "crash_here", "in_app": True}], mechanism={"type": "signalhandler", "synthetic": True}))),
    ("synthetic_without_frames", error(exc("Sig", "SIGABRT", mechanism={"synthetic": True}))),
    ("culprit_python_in_app", error(exc(frames=[{"function": "a", "module": "pkg.a", "in_app": True}, {"function": "b", "module": "pkg.b", "in_app": False}]))),
    ("culprit_python_no_in_app", error(exc(frames=[{"function": "a", "module": "pkg.a"}, {"function": "b", "module": "pkg.b"}]))),
    ("culprit_js", error(exc("TypeError", "x is undefined", FRAMES_JS), platform="javascript")),
    ("culprit_node", error(exc("TypeError", "x is undefined", FRAMES_JS), platform="node")),
    ("culprit_frame_platform_overrides", error(exc(frames=[{"function": "f", "module": "m", "in_app": True, "platform": "node"}]))),
    ("culprit_native", error(exc("SIGSEGV", "segfault", [{"function": "main", "in_app": True}, {"function": "do_crash", "in_app": True}]), platform="native")),
    ("culprit_cocoa_no_function", error(exc("NSException", "oops", [{"in_app": True, "filename": "a.m"}]), platform="cocoa")),
    ("culprit_filename_only", error(exc(frames=[{"function": "g", "filename": "/srv/g.py", "in_app": True}]))),
    ("culprit_filename_url", error(exc(frames=[{"function": "h", "filename": "https://cdn.example.com/static/app.min.js?v=1", "in_app": True}]), platform="javascript")),
    ("culprit_abs_path_only", error(exc(frames=[{"function": "h", "abs_path": "https://cdn.example.com/static/app.js", "in_app": True}]), platform="javascript")),
    ("culprit_no_function", error(exc(frames=[{"module": "pkg.nofunc", "in_app": True}]))),
    ("culprit_in_app_without_fileloc", error(exc(frames=[{"function": "dep", "module": "dep.mod"}, {"function": "mine", "in_app": True}]))),
    ("culprit_null_frame", error(exc(frames=[None, {"function": "z", "module": "pkg.z", "in_app": True}]))),
    ("culprit_from_earlier_stacktrace", error(exc("Inner", "a", [{"function": "deep", "module": "pkg.deep", "in_app": True}]), exc("Outer", "b"))),
    ("transaction_wins", error(exc(frames=[{"function": "a", "module": "pkg.a", "in_app": True}]), transaction="GET /users/:id")),
    ("culprit_alias", error(exc(), culprit="POST /pagos")),
    ("transaction_long", error(exc(), transaction="/" + "t" * 250)),
    ("request_url_culprit_default", {"platform": "python", "message": "sin excepción", "request": {"url": "https://api.example.com/v1/items/9?x=1"}}),
    ("request_url_culprit_error_without_frames", error(exc(), request={"url": "https://api.example.com/v1/err"})),
    ("message_plain", {"platform": "python", "message": "Mensaje simple"}),
    ("message_long_multiline", {"platform": "python", "message": "Mensaje\n" + "m" * 120}),
    ("message_logentry_params_list", {"platform": "python", "logentry": {"message": "Usuario %s falló %s veces", "params": ["ana", "3"]}}),
    ("message_logentry_params_dict", {"platform": "python", "logentry": {"message": "Hola {nombre}", "params": {"nombre": "Ana"}}}),
    ("message_logentry_formatted", {"platform": "python", "logentry": {"formatted": "Ya formateado", "message": "Plantilla %s", "params": ["x"]}}),
    ("message_logentry_bad_params", {"platform": "python", "logentry": {"message": "Mal %d", "params": ["no-num"]}}),
    ("message_object_form", {"platform": "python", "message": {"message": "Objeto %s", "params": ["mensaje"]}}),
    ("message_and_logentry", {"platform": "python", "message": "gana message", "logentry": {"formatted": "o logentry"}}),
    ("no_message_no_exception", {"platform": "python", "level": "info"}),
    ("fingerprint_default", error(exc(), fingerprint=["{{ default }}"])),
    ("fingerprint_default_plus", error(exc(), fingerprint=["{{ default }}", "extra"])),
    ("fingerprint_custom", error(exc(), fingerprint=["pagos", "timeout"])),
    ("fingerprint_collision_a", error(exc("A", "1"), fingerprint=["ab", "c"])),
    ("fingerprint_collision_b", error(exc("B", "2"), fingerprint=["a", "bc"])),
    ("fingerprint_none_part", error(exc(), fingerprint=[None, "x"])),
    ("fingerprint_numbers", error(exc(), fingerprint=[1, 2.5, True])),
    ("fingerprint_no_spaces_literal", error(exc(), fingerprint=["{{default}}"])),
    ("fingerprint_empty_list", error(exc(), fingerprint=[])),
    ("level_warning", error(exc(), level="warning")),
    ("level_fatal", error(exc(), level="fatal")),
    ("level_critical", error(exc(), level="critical")),
    ("level_upper", error(exc(), level="WARNING")),
    ("level_info_message", {"platform": "python", "message": "info", "level": "info"}),
    ("tags_dict", error(exc(), tags={"a": "1", "num": 2, "nulo": None})),
    ("tags_list", error(exc(), tags=[["a", "1"], ["b", 2], [None, "x"]])),
    ("tags_long_value", error(exc(), tags={"largo": "v" * 300})),
    ("release_env_server", error(exc(), release="app@1.0.0", environment="production", server_name="srv-1")),
    ("user_and_browser_tags", error(exc(), user={"id": "u1", "email": "u@example.com"}, contexts={"browser": {"name": "Firefox", "version": "120"}, "os": {"name": "Linux"}})),
    ("null_bytes", error(exc("Null\u0000Type", "valor\u0000con nulo"), tags={"k\u0000": "v\u0000"})),
    ("unicode_title", error(exc("Error", "Falló «firma» ✍️ — ñandú 日本"))),
    ("emoji_at_100", error(exc("E", "a" * 95 + "😀😀😀😀😀"))),
    ("threads_single", {"platform": "python", "exception": {"values": [exc("ThreadErr", "hilo")]}, "threads": {"values": [{"id": 1, "stacktrace": {"frames": [{"function": "run", "module": "worker", "in_app": True}]}}]}}),
    ("stacktrace_top_level", {"platform": "python", "message": "con stacktrace", "stacktrace": {"frames": [{"function": "top", "module": "pkg.top", "in_app": True}]}}),
    ("exception_values_dict_no_values", {"platform": "python", "exception": {"type": "Bare", "value": "sin values"}}),
    ("in_app_string", error(exc(frames=[{"function": "s", "module": "pkg.s", "in_app": "true"}]))),
    ("function_redacted", error(exc(frames=[{"function": "<redacted>", "module": "pkg.r", "in_app": True}, {"function": "ok", "module": "pkg.ok"}]))),
    ("csp_like_message", {"platform": "javascript", "message": "Blocked 'script' from 'evil.example'"}),
    # Fase 2 (7-dic): stacktrace tomado del hilo, errores de validación anotados y contextos recortados o crudos.
    ("hydrate_by_thread_id", {"platform": "python", "exception": [{"type": "HiloError", "value": "x", "thread_id": 7}],
                              "threads": {"values": [
                                  {"id": 1, "current": True, "stacktrace": {"frames": [{"function": "actual", "module": "a.b", "in_app": True}]}},
                                  {"id": "7", "stacktrace": {"frames": [{"function": "del_hilo", "module": "c.d", "in_app": True}]}}]}}),
    ("hydrate_by_current", {"platform": "python", "exception": [{"type": "HiloError", "value": "y"}],
                            "threads": {"values": [{"id": 1, "stacktrace": {"frames": [{"function": "otro", "module": "e"}]}},
                                                   {"id": 2, "current": True, "stacktrace": {"frames": [{"function": "actual", "module": "f.g", "in_app": True}]}}]}}),
    ("validation_errors", error(exc(), sdk={"name": "solo-nombre"}, request={"url": "https://x.example/a", "body_size": "abc"},
                                breadcrumbs=[{"timestamp": "ayer", "message": "m"}], user={"id": True}, errors=[{"type": "previo"}],
                                timestamp="ayer")),
    ("contexts_strict_and_lax", error(exc(), contexts={
        "app": {"free_memory": 5, "app_memory": "7"}, "device": {"battery_level": 100, "x": 1, "family": "D"},
        "os": {"name": "Linux", "version": 6, "extra": "no"}, "browser": {"name": "Firefox", "version": "120", "otro": 1},
        "runtime": {"name": None, "version": "1", "build": "z"}, "foo": {"type": "os", "name": "N", "nuevo": 2},
        "bar": {"type": "zzz", "a": None}, "trace": {"trace_id": "a" * 32, "span_id": "b" * 16, "op": None, "otro": 1}})),
    ("request_shapes", error(exc(), request={"url": "https://x.example/p?q=1", "headers": {"B": "2", "a": 1, "Cookie": ""},
                                            "query_string": "x=1&y=&x=0&z", "cookies": {"s": 1}, "env": {"REMOTE_ADDR": None},
                                            "inferred_content_type": "text/plain", "data": {"k": None}},
                             extra={"n": None}, modules={"m": 1, "n": None})),
    ("breadcrumb_shapes", error(exc(), breadcrumbs={"values": [
        {"type": "default", "level": "info", "timestamp": 1764666900.1234567, "data": {"x": None}},
        {"type": "http", "level": "bogus", "timestamp": "2026-12-02T09:15:00+02:00"}, "texto", {"category": 5}]})),
    ("frame_vars_and_lock", error(exc(frames=[{"function": "v", "module": "m.v", "in_app": True, "lineno": "12",
                                               "vars": {"n": 3, "s": "x" * 17000, "l": [1, 2]},
                                               "lock": {"type": "1", "address": 99}}],
                                      mechanism={"type": "generic", "handled": "true", "parent_id": "3", "meta": {"a": None}}))),
]
