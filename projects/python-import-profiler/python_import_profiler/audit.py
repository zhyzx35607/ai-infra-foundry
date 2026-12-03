"""Generate a bounded audit-hook bootstrap for a profiling subprocess.

``audit_bootstrap`` returns source to execute in the child before target
imports. Each captured event is written to stderr with :data:`AUDIT_MARKER`,
so events remain available if the subprocess times out before finalization.
The result also contains ``events``, ``omitted``, and ``limit`` fields.
Environment arguments and command contents are deliberately excluded.
"""

from __future__ import annotations

AUDIT_MARKER = "__PYTHON_IMPORT_PROFILER_AUDIT__="
AUDIT_RESULT_VARIABLE = "_pip_audit_result"
MAX_AUDIT_EVENTS = 10


def audit_bootstrap(limit: int) -> str:
    """Return child-process source that records up to ``limit`` audit events.

    The accepted limit is clamped to the hard maximum of ten. Non-integer
    values and booleans are rejected to prevent ambiguous configuration.
    """
    if isinstance(limit, bool) or not isinstance(limit, int):
        raise TypeError("audit event limit must be an integer")
    bounded_limit = min(max(limit, 0), MAX_AUDIT_EVENTS)
    return f'''\
import sys as _pip_audit_sys

_pip_audit_limit = {bounded_limit}
_pip_audit_events = []
_pip_audit_omitted = 0
_pip_file_events = {{
    "open", "os.open", "os.listdir", "os.scandir", "os.remove", "os.rename",
    "os.mkdir", "os.rmdir", "os.chmod", "os.chown", "os.link", "os.symlink",
    "os.truncate", "os.chdir",
}}
_pip_process_events = {{
    "subprocess.Popen", "os.system", "os.exec", "os.execve", "os.fork",
    "os.forkpty", "os.posix_spawn", "os.spawn",
}}
_pip_network_events = {{
    "socket.__new__", "socket.connect", "socket.bind", "socket.getaddrinfo",
    "socket.gethostbyname", "socket.gethostbyaddr", "socket.getnameinfo",
    "socket.sendto",
}}

def _pip_audit_path(value):
    if isinstance(value, bytes):
        value = value.decode("utf-8", "replace")
    if not isinstance(value, str):
        return None
    normalized = value.replace("\\\\", "/").replace("\\r", "\\\\r").replace("\\n", "\\\\n")
    parts = [part for part in normalized.split("/") if part]
    if len(parts) > 2:
        normalized = "…/" + "/".join(parts[-2:])
    return normalized[:240]

def _pip_audit_address(value):
    if isinstance(value, (tuple, list)) and value:
        host = value[0]
        if isinstance(host, bytes):
            host = host.decode("utf-8", "replace")
        if not isinstance(host, (str, int, float)):
            host = None
        if isinstance(host, str):
            host = host.replace("\\r", "\\\\r").replace("\\n", "\\\\n")
        port = value[1] if len(value) > 1 else None
        if not isinstance(port, (str, int, float)):
            port = None
        return {{"host": str(host)[:160] if host is not None else None, "port": port}}
    return None

def _pip_audit_summary(event, args):
    if event in _pip_file_events:
        item = {{"category": "file", "operation": event}}
        if args:
            item["path"] = _pip_audit_path(args[0])
        if event == "os.rename" and len(args) > 1:
            item["destination"] = _pip_audit_path(args[1])
        if event == "open" and len(args) > 1 and isinstance(args[1], str):
            item["mode"] = args[1][:16]
        if event == "os.open" and len(args) > 1 and isinstance(args[1], int):
            item["flags"] = args[1]
        return item
    if event in _pip_process_events:
        item = {{"category": "process", "operation": event}}
        if event == "subprocess.Popen" and args:
            item["executable"] = _pip_audit_path(args[0])
            if len(args) > 1:
                command = args[1]
                if isinstance(command, (tuple, list)):
                    item["argument_count"] = len(command)
                elif isinstance(command, (str, bytes)):
                    item["argument_count"] = 1
            if len(args) > 2:
                item["cwd"] = _pip_audit_path(args[2])
        return item
    if event in _pip_network_events:
        item = {{"category": "network", "operation": event}}
        if event == "socket.__new__" and len(args) > 1:
            if isinstance(args[1], int):
                item["family"] = args[1]
            if len(args) > 2 and isinstance(args[2], int):
                item["socket_type"] = args[2]
        elif event == "socket.getaddrinfo" and args:
            item["address"] = _pip_audit_address(args[:2])
        elif event == "socket.getnameinfo" and args:
            item["address"] = _pip_audit_address(args[0])
        elif event in {{"socket.gethostbyname", "socket.gethostbyaddr"}} and args:
            item["address"] = _pip_audit_address(args[:1])
        elif event in {{"socket.connect", "socket.bind", "socket.sendto"}} and args:
            address = args[-1] if event == "socket.sendto" else args[1] if len(args) > 1 else None
            item["address"] = _pip_audit_address(address)
        return item
    return None

def _pip_audit_hook(event, args):
    global _pip_audit_omitted
    try:
        if event not in _pip_file_events and event not in _pip_process_events and event not in _pip_network_events:
            return
        _pip_caller = _pip_audit_sys._getframe(1).f_globals.get("__name__", "")
        if _pip_caller.startswith(("_frozen_importlib", "importlib.")):
            return
        summary = _pip_audit_summary(event, args)
        if summary is None:
            return
        if len(_pip_audit_events) < _pip_audit_limit:
            _pip_audit_events.append(summary)
            _pip_audit_sys.stderr.write({AUDIT_MARKER!r} + repr(summary) + "\\n")
            _pip_audit_sys.stderr.flush()
        else:
            _pip_audit_omitted += 1
            _pip_audit_result["omitted"] = _pip_audit_omitted
    except BaseException:
        # Audit callbacks must not change the import operation being observed.
        _pip_audit_omitted += 1
        _pip_audit_result["omitted"] = _pip_audit_omitted

_pip_audit_result = {{"events": _pip_audit_events, "omitted": 0, "limit": _pip_audit_limit}}
_pip_audit_sys.addaudithook(_pip_audit_hook)
'''
