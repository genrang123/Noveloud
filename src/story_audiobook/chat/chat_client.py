from __future__ import annotations

import ctypes
import errno
import http.client
import ipaddress
import json
import math
import select
import socket
import ssl
import sys
import time
from collections.abc import Callable, Generator
from concurrent.futures import Future
from contextvars import ContextVar
from contextlib import contextmanager
from ctypes import wintypes
from dataclasses import dataclass, field
from datetime import UTC, datetime
from threading import Event, Lock, Thread
from typing import Any, Protocol
from urllib.parse import urlsplit
from uuid import uuid4

from ..json_types import is_dict, is_list
from .prompt_wire import compact_json, prepare_prompt
from .token_usage import UsageContext

__all__ = [
    "ChatClient",
    "ChatConfig",
    "ChatError",
    "ChatSchemaError",
    "VALID_REASONING_EFFORTS",
    "endpoint_url",
    "get_secret",
    "is_clean_cancel",
    "normalize_base_url",
    "set_secret",
    "_schema_mismatch",
]

VALID_MODES = ("prompt", "json_schema")
VALID_REASONING_EFFORTS = ("low", "medium", "high")
_DEFAULT_TIMEOUT = 300.0
_CONNECT_TIMEOUT = 20.0
_MAX_CONNECTION_RETRIES = 3
_CONNECTION_RETRY_DELAY = 1.0
_MAX_RESPONSE_BYTES = 16 * 1024 * 1024
_MAX_STREAM_LINE_BYTES = 16 * 1024 * 1024
_MAX_STREAM_BYTES = 128 * 1024 * 1024  # Per-token metadata and reasoning are not assistant output.
_CAPTURE_LIMIT = 1024 * 1024


def _model_name(value: object) -> str:
    if not isinstance(value, str) or not value.strip():
        raise ValueError("Model must be a non-empty string")
    cleaned = value.strip()
    if any(ord(ch) < 32 for ch in cleaned):
        raise ValueError("Model must not contain control characters")
    return cleaned


@dataclass
class RequestCapture:
    request_id: str | None = None
    chapter: int | None = None
    unit: int | None = None
    body: bytes = b''
    truncated: bool = False
    content: str | None = None
    diagnostic_content: str | None = None
    parsed: Any = None
    timings: dict[str, float] = field(default_factory=dict[str, float])
    operation: str | None = None
    finish_reason: str | None = None
    usage: Any = field(default=None, repr=False)
    transport: dict[str, Any] = field(default_factory=dict[str, Any])
    transport_error: dict[str, Any] = field(default_factory=dict[str, Any])
    batch_index: int | None = None
    batch_count: int | None = None
    connection_attempt: int = 1
    on_rejection: Callable[[str], None] | None = field(default=None, repr=False, compare=False)


_capture: ContextVar[RequestCapture | None] = ContextVar('unit_response', default=None)


@contextmanager
def _measure(capture: RequestCapture, step: str) -> Generator[None, None, None]:
    started = time.monotonic()
    capture.transport['phase'] = step
    try:
        yield
    finally:
        capture.timings[step] = (time.monotonic() - started) * 1000


def _capture_transport_error(capture: RequestCapture | None, exc: BaseException) -> None:
    if capture is None:
        return
    error: dict[str, str | int] = {'type': next(cls.__name__ for cls in type(exc).__mro__
                                               if cls.__module__ in ('builtins', 'ssl', 'http.client'))}
    for key in ('errno', 'winerror', 'verify_code'):
        value = getattr(exc, key, None)
        if type(value) is int:
            error[key] = value
    if isinstance(exc, ssl.SSLError):
        for key in ('library', 'reason'):
            value = getattr(exc, key, None)
            if isinstance(value, str):
                error[key] = value
    if isinstance(exc, http.client.IncompleteRead):
        error['partial_bytes'] = len(exc.partial)
        if type(exc.expected) is int:
            error['expected_bytes'] = exc.expected
    capture.transport_error = error


_CRED_TYPE_GENERIC = 1
_CRED_PERSIST_LOCAL_MACHINE = 2
_CRED_MAX_BLOB_BYTES = 2560
_ERROR_NOT_FOUND = 1168
_TARGET_PREFIX = "StoryAudiobook:"
MAX_SCHEMA_ATTEMPTS = 4
_PROBE_SCHEMA: dict[str, Any] = {
    "type": "object",
    "properties": {"ok": {"type": "boolean"}},
    "required": ["ok"],
    "additionalProperties": False,
}


class ChatError(RuntimeError):
    """Error raised for chat endpoint or credential failures without leaking secrets or payloads."""

    def __init__(self, message: str, *, uncertain: bool = False, cancelled: bool = False) -> None:
        super().__init__(message)
        self.uncertain = bool(uncertain)
        self.cancelled = bool(cancelled)


class _ChatConnectionError(ChatError):
    pass


class ChatSchemaError(ChatError):
    """Deterministic schema mismatch error carrying safe schema-derived detail."""

    def __init__(self, detail: str | None = None) -> None:
        super().__init__("Chat response JSON did not match schema", uncertain=False)
        self.schema_detail = detail if isinstance(detail, str) and detail else None


def is_clean_cancel(exc: BaseException | None) -> bool:
    return (
        isinstance(exc, ChatError)
        and not exc.uncertain
        and (exc.cancelled or exc.args == ("Chat request cancelled",))
    )


def is_schema_mismatch(exc: BaseException | None) -> bool:
    return (
        isinstance(exc, ChatError)
        and not exc.uncertain
        and (isinstance(exc, ChatSchemaError) or exc.args == ("Chat response JSON did not match schema",))
    )


def is_retryable_output(exc: BaseException | None, goal: bool) -> bool:
    if is_schema_mismatch(exc):
        return True
    return (goal and isinstance(exc, ChatError) and not exc.uncertain and exc.args in (
        ('Chat response content was not valid JSON',), ('Chat response JSON must be an object',),
        ('Chat server response missing message content',),
    ))


def schema_guidance(schema: dict[str, Any] | None, exc: BaseException | None = None) -> str:
    parts = ["Previous response JSON did not match the required schema."]
    detail = getattr(exc, "schema_detail", None)
    if isinstance(detail, str) and detail:
        parts.append(f"Validation error: {detail}.")
    if is_dict(schema):
        required = [k for k in schema.get("required", ()) if isinstance(k, str)] if is_list(schema.get("required")) else []
        if required:
            parts.append(f"Required top-level keys: {', '.join(required)}.")
        props = schema.get("properties")
        if is_dict(props) and schema.get("additionalProperties") is False:
            allowed = [k for k in props if isinstance(k, str)]
            if allowed and allowed != required:
                parts.append(f"Allowed top-level keys: {', '.join(allowed)}.")
    parts.append(
        "Return exactly one JSON object matching the required schema with all required fields, "
        "exact value types, allowed enum values, and no extra properties."
    )
    return " ".join(parts)


def _is_literal_loopback(host: str) -> bool:
    try:
        return ipaddress.ip_address(host).is_loopback
    except ValueError:
        return False


def _resolve_verified_loopback_ips(host: str, port: int) -> tuple[str, ...]:
    try:
        infos = socket.getaddrinfo(host, port, type=socket.SOCK_STREAM)
    except OSError:
        return ()
    ips: list[str] = []
    for info in infos:
        addr = info[4][0]
        if not isinstance(addr, str) or "%" in addr:
            return ()
        try:
            ip = ipaddress.ip_address(addr)
        except ValueError:
            return ()
        if not ip.is_loopback:
            return ()
        if addr not in ips:
            ips.append(addr)
    return tuple(ips)


def normalize_base_url(raw: object) -> str:
    if not isinstance(raw, str):
        raise ValueError("Base URL must be a string")
    cleaned = raw.strip()
    if not cleaned or any(ch.isspace() or ord(ch) < 32 for ch in cleaned):
        raise ValueError("Base URL must be a non-empty URL without whitespace or control characters")
    if "?" in cleaned or "#" in cleaned:
        raise ValueError("Base URL must not contain a query or fragment")

    try:
        parsed = urlsplit(cleaned)
        port = parsed.port
    except ValueError:
        raise ValueError("Base URL is invalid") from None

    if parsed.username is not None or parsed.password is not None or "@" in parsed.netloc:
        raise ValueError("Base URL must not contain credentials")

    scheme = parsed.scheme.lower()
    if scheme not in ("http", "https"):
        raise ValueError("Base URL scheme must be http or https")

    host = parsed.hostname
    if not host:
        raise ValueError("Base URL must include a host")
    host_lower = host.lower()

    if port is not None and port <= 0:
        raise ValueError("Base URL port must be positive")

    if scheme == "http" and not _is_literal_loopback(host_lower):
        if host_lower == "localhost":
            check_port = port if port is not None else 80
            if not _resolve_verified_loopback_ips(host_lower, check_port):
                raise ValueError("HTTP localhost URL must resolve exclusively to loopback addresses")
        else:
            raise ValueError("HTTP is only allowed for loopback addresses; use HTTPS")

    path = parsed.path.rstrip("/")
    netloc_host = f"[{host_lower}]" if ":" in host_lower else host_lower
    netloc = f"{netloc_host}:{port}" if port is not None else netloc_host
    return f"{scheme}://{netloc}{path}"


def endpoint_url(base: str) -> str:
    return f"{normalize_base_url(base)}/chat/completions"


@dataclass(frozen=True)
class ChatConfig:
    base_url: str
    model: str
    mode: str = "prompt"
    streaming: bool | None = None
    reasoning_effort: str = "medium"

    def __post_init__(self) -> None:
        normalized_url = normalize_base_url(self.base_url)
        cleaned_model = _model_name(self.model)
        if self.mode not in VALID_MODES:
            raise ValueError(f"Mode must be one of {VALID_MODES}")
        if self.streaming is not None and type(self.streaming) is not bool:
            raise ValueError("Streaming must be a boolean")
        if self.reasoning_effort not in VALID_REASONING_EFFORTS:
            raise ValueError(f"Reasoning effort must be one of {VALID_REASONING_EFFORTS}")
        if self.streaming is None:
            object.__setattr__(self, "streaming", urlsplit(normalized_url).hostname == '9router.sondoan.dev')
        object.__setattr__(self, "base_url", normalized_url)
        object.__setattr__(self, "model", cleaned_model)


def _strip_markdown_fence(text: str) -> str:
    stripped = text.strip()
    if not (stripped.startswith("```") and stripped.endswith("```")):
        return stripped
    first_newline = stripped.find("\n")
    if first_newline == -1:
        return stripped
    inner = stripped[first_newline + 1 : -3].strip()
    return inner


def _matches_type(value: Any, expected: str) -> bool:
    if expected == "object":
        return isinstance(value, dict)
    if expected == "array":
        return isinstance(value, list)
    if expected == "string":
        return isinstance(value, str)
    if expected == "boolean":
        return isinstance(value, bool)
    if expected == "integer":
        return isinstance(value, int) and not isinstance(value, bool)
    if expected == "number":
        return isinstance(value, (int, float)) and not isinstance(value, bool) and math.isfinite(value)
    if expected == "null":
        return value is None
    return True


def _same_json_value(left: Any, right: Any) -> bool:
    if isinstance(left, bool) != isinstance(right, bool):
        return False
    return left == right


def _json_type_name(value: Any) -> str:
    if value is None:
        return "null"
    if isinstance(value, bool):
        return "boolean"
    if isinstance(value, int):
        return "integer"
    if isinstance(value, float):
        return "number"
    if isinstance(value, str):
        return "string"
    if isinstance(value, list):
        return "array"
    if isinstance(value, dict):
        return "object"
    return type(value).__name__


def normalize_translation_envelope(value: Any) -> Any:
    """Strip only an explicit success flag. All translation checks still apply."""
    if is_dict(value) and set(value) == {'translations', 'invalid'} and value['invalid'] is False:
        return {'translations': value['translations']}
    return value


def _schema_mismatch(value: Any, schema: dict[str, Any], path: str = "$") -> str | None:
    expected_type = schema.get("type")
    if isinstance(expected_type, str):
        if not _matches_type(value, expected_type):
            return f"at {path}: expected {expected_type}, got {_json_type_name(value)}"
    elif is_list(expected_type):
        allowed_types = [t for t in expected_type if isinstance(t, str)]
        if not any(_matches_type(value, t) for t in allowed_types):
            return f"at {path}: expected {' or '.join(allowed_types)}, got {_json_type_name(value)}"

    if "const" in schema and not _same_json_value(value, schema["const"]):
        return f"at {path}: value did not match constant"
    if "enum" in schema and is_list(schema["enum"]):
        if not any(_same_json_value(value, option) for option in schema["enum"]):
            options = [str(opt) for opt in schema["enum"] if isinstance(opt, (str, int, float)) and not isinstance(opt, bool)]
            if options and len(options) <= 8:
                return f"at {path}: value not in allowed enum ({', '.join(options)})"
            return f"at {path}: value not in allowed enum"

    if isinstance(value, str):
        min_len = schema.get("minLength")
        if isinstance(min_len, int) and len(value) < min_len:
            return f"at {path}: string shorter than minLength {min_len}"
    elif is_list(value):
        min_items = schema.get("minItems")
        if isinstance(min_items, int) and len(value) < min_items:
            return f"at {path}: array shorter than minItems {min_items}"
        item_schema = schema.get("items")
        if is_dict(item_schema):
            for idx, item in enumerate(value):
                mismatch = _schema_mismatch(item, item_schema, f"{path}[{idx}]")
                if mismatch is not None:
                    return mismatch
    elif is_dict(value):
        required = schema.get("required")
        if is_list(required):
            missing = [k for k in required if k not in value]
            if missing:
                names = [k for k in missing if isinstance(k, str)][:8]
                if names:
                    return f"at {path}: missing required keys: {', '.join(names)}"
                return f"at {path}: missing required keys"
        properties = schema.get("properties")
        prop_map = properties if is_dict(properties) else {}
        additional = schema.get("additionalProperties", True)
        for key, item_val in value.items():
            if key in prop_map and is_dict(prop_map[key]):
                mismatch = _schema_mismatch(item_val, prop_map[key], f"{path}.{key}")
                if mismatch is not None:
                    return mismatch
            elif additional is False:
                return f"at {path}: unexpected property"
            elif is_dict(additional):
                mismatch = _schema_mismatch(item_val, additional, f"{path}.*")
                if mismatch is not None:
                    return mismatch
    return None


def _has_optional_properties(schema: dict[str, Any]) -> bool:
    properties = schema.get("properties")
    if is_dict(properties):
        required = schema.get("required")
        if properties and (
            not is_list(required) or any(key not in required for key in properties)
        ):
            return True
        if any(
            _has_optional_properties(child)
            for child in properties.values()
            if is_dict(child)
        ):
            return True
    for key in ("items", "additionalProperties"):
        child = schema.get(key)
        if is_dict(child) and _has_optional_properties(child):
            return True
    return False


class _ReadTransport(Protocol):
    cancelled: Event

    def gettimeout(self) -> float | None: ...

    def settimeout(self, timeout: float | None, /) -> None: ...


class _InterruptibleRead:
    cancelled: Event

    # Winsock shutdown does not wake Python's timed recv when the peer stays silent.
    def recv_into(self: _ReadTransport, *args: Any, **kwargs: Any) -> int:
        timeout = self.gettimeout()
        assert timeout is not None
        deadline = time.monotonic() + timeout
        try:
            while True:
                if self.cancelled.is_set():
                    raise ChatError("Chat request cancelled", uncertain=True, cancelled=True)
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise TimeoutError("Chat response timed out")
                self.settimeout(min(0.25, remaining))
                try:
                    received: int = getattr(super(), 'recv_into')(*args, **kwargs)
                    if received == 0 and self.cancelled.is_set():
                        raise ChatError("Chat request cancelled", uncertain=True, cancelled=True)
                    return received
                except TimeoutError:
                    continue
        finally:
            self.settimeout(timeout)


class _ChatSocket(_InterruptibleRead, socket.socket):
    pass


class _ChatTLSSocket(_InterruptibleRead, ssl.SSLSocket):
    pass


def _stream_envelope(response: http.client.HTTPResponse, prefix: bytearray | None,
                     capture: RequestCapture, started: float) -> dict[str, Any]:
    capture.transport.update(received_bytes=0, events=0, content_bytes=0, reasoning_chars=0,
                             done=False, eof=False)
    parts: list[str] = []
    usage = None
    finish_reason = None
    remaining = _MAX_STREAM_BYTES
    remaining_content = _MAX_RESPONSE_BYTES
    while True:
        line = response.readline(min(_MAX_STREAM_LINE_BYTES, remaining) + 1)
        received_at = time.monotonic()
        capture.transport['last_read_ms'] = (received_at - started) * 1000
        if not line:
            capture.transport['eof'] = True
            if finish_reason in ('stop', 'length'):
                break
            raise _ChatConnectionError('Chat stream ended before completion', uncertain=True)
        capture.transport['received_bytes'] = capture.transport.get('received_bytes', 0) + len(line)
        if prefix is not None and len(prefix) <= _CAPTURE_LIMIT:
            prefix.extend(line[:_CAPTURE_LIMIT + 1 - len(prefix)])
        remaining -= len(line)
        if remaining < 0 or len(line) > _MAX_STREAM_LINE_BYTES:
            raise ChatError('Chat response exceeded maximum allowed size')
        if not line.startswith(b'data:'):
            continue
        data = line[5:].strip()
        if not data:
            continue
        if data == b'[DONE]':
            capture.transport['done'] = True
            break
        try:
            chunk: Any = json.loads(data.decode('utf-8'))
            if not is_dict(chunk) or chunk.get('error'):
                raise ChatError('Chat stream returned an error', uncertain=True)
            capture.transport['events'] = capture.transport.get('events', 0) + 1
            capture.transport['last_event_ms'] = (received_at - started) * 1000
            if 'server_response_id' not in capture.transport:
                response_id = chunk.get('id')
                if isinstance(response_id, str):
                    capture.transport['server_response_id'] = response_id
            if chunk.get('usage') is not None:
                usage = chunk['usage']
                capture.usage = usage
            choices = chunk.get('choices')
            if choices is None:
                continue
            if not is_list(choices):
                raise TypeError
            for choice in choices:
                if not is_dict(choice):
                    raise TypeError
                if choice.get('index', 0) != 0:
                    continue
                raw_delta = choice.get('delta')
                if raw_delta is None:
                    delta: dict[str, Any] = {}
                elif is_dict(raw_delta):
                    delta = raw_delta
                else:
                    raise TypeError
                for key in ('reasoning_content', 'reasoning'):
                    if isinstance(delta.get(key), str):
                        capture.transport['reasoning_chars'] = capture.transport.get('reasoning_chars', 0) + len(delta[key])
                if ('first_token' not in capture.timings and any(
                        isinstance(delta.get(key), str) and delta[key]
                        for key in ('content', 'reasoning_content', 'reasoning'))):
                    capture.timings['first_token'] = (received_at - started) * 1000
                reason = choice.get('finish_reason')
                if isinstance(reason, str):
                    capture.finish_reason = reason
                if delta.get('refusal') or reason not in (None, 'stop', 'length'):
                    raise ChatError('Chat stream did not finish normally')
                if reason is not None:
                    finish_reason = reason
                content = delta.get('content')
                if content is not None:
                    if not isinstance(content, str):
                        raise TypeError
                    content_bytes = len(content.encode('utf-8'))
                    capture.transport['content_bytes'] = capture.transport.get('content_bytes', 0) + content_bytes
                    remaining_content -= content_bytes
                    if remaining_content < 0:
                        raise ChatError('Chat response exceeded maximum allowed size')
                    parts.append(content)
        except (ValueError, KeyError, TypeError, AttributeError):
            raise ChatError('Invalid chat stream event', uncertain=True) from None
    return {'choices': [{'message': {'content': ''.join(parts)}, 'finish_reason': finish_reason}], 'usage': usage}


def complete_unit(chat: ChatClient, instruction: str, payload: dict[str, Any], schema: dict[str, Any], *, kind: str,
                  chapter: int | None = None, unit: int | None = None,
                  operation: str | None = None, batch_index: int | None = None,
                  batch_count: int | None = None) -> tuple[dict[str, Any], RequestCapture]:
    captured = RequestCapture(chapter=chapter, unit=unit, operation=operation or 'generate',
                              batch_index=batch_index, batch_count=batch_count)
    token = _capture.set(captured)
    try:
        result = chat.complete(instruction, payload, schema, kind=kind)
        return result, captured
    except Exception as exc:
        if not hasattr(exc, '_unit_response'):
            setattr(exc, '_unit_response', captured)
        raise
    finally:
        _capture.reset(token)


def complete_with_schema_retries(
    chat: ChatClient,
    instruction: str,
    payload: dict[str, Any],
    schema: dict[str, Any],
    *,
    kind: str,
) -> dict[str, Any]:
    base_instruction = instruction.strip()
    current_instruction = base_instruction
    for attempt in range(1, MAX_SCHEMA_ATTEMPTS + 1):
        try:
            return chat.complete(current_instruction, payload, schema, kind=kind)
        except ChatError as exc:
            if not is_schema_mismatch(exc) or attempt >= MAX_SCHEMA_ATTEMPTS:
                raise
            current_instruction = f"{base_instruction}\n\n{schema_guidance(schema, exc)}"
    raise AssertionError("unreachable")


class ChatClient:
    """Chat completions client with bounded connection retries and no redirects."""

    def __init__(self, config: object, api_key: object = "", timeout: object = _DEFAULT_TIMEOUT, *,
                 on_usage: Callable[[str, int | None, int | None, UsageContext], None] | None = None,
                 on_rejection: Callable[[str], None] | None = None) -> None:
        if not isinstance(config, ChatConfig):
            raise ValueError("config must be a ChatConfig instance")
        if not isinstance(api_key, str) or any(ch in api_key for ch in ("\r", "\n", "\x00")):
            raise ValueError("api_key must be a string without CR, LF, or NUL")
        if isinstance(timeout, bool) or not isinstance(timeout, (int, float)) or not math.isfinite(timeout) or timeout <= 0:
            raise ValueError("timeout must be a finite positive number")
        self.config = config
        self._on_usage = on_usage
        self._on_rejection = on_rejection
        self._api_key = api_key
        self._timeout = float(timeout)
        self._connect_timeout = min(_CONNECT_TIMEOUT, self._timeout)
        self._cancelled = Event()
        self._socket_lock = Lock()
        self._active_sockets: dict[http.client.HTTPConnection, socket.socket] = {}

    def __repr__(self) -> str:
        return (
            f"ChatClient(base_url={self.config.base_url!r}, "
            f"model={self.config.model!r}, mode={self.config.mode!r})"
        )

    def cancel(self) -> None:
        """Permanently cancel this client and interrupt active sockets, but not DNS lookup."""
        with self._socket_lock:
            if self._cancelled.is_set():
                return
            self._cancelled.set()
            for sock in self._active_sockets.values():
                try:
                    sock.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass

    def _check_cancelled(self, *, uncertain: bool = False) -> None:
        if self._cancelled.is_set():
            raise ChatError("Chat request cancelled", uncertain=uncertain, cancelled=True) from None

    def _close_connection(self, conn: http.client.HTTPConnection) -> None:
        with self._socket_lock:
            cancel_sock = self._active_sockets.pop(conn, None)
            if cancel_sock is not None:
                cancel_sock.close()
        conn.close()

    def _resolve_addresses(self, host: str, port: int, deadline: float) -> list[tuple[int, int, int, str, Any]]:
        # getaddrinfo has no timeout. Only DNS may outlive this attempt, never a socket or POST.
        result: Future[list[tuple[int, int, int, str, Any]]] = Future()

        def lookup() -> None:
            try:
                result.set_result(list(socket.getaddrinfo(host, port, type=socket.SOCK_STREAM)))
            except Exception as exc:
                result.set_exception(exc)

        if _is_literal_loopback(host):
            lookup()
        else:
            Thread(target=lookup, name='chat-dns', daemon=True).start()
        while not result.done():
            self._check_cancelled()
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError('Chat DNS lookup timed out')
            try:
                return result.result(timeout=min(remaining, 0.1))
            except TimeoutError:
                continue
        return result.result()

    def _connect(self, conn: http.client.HTTPConnection, hosts: tuple[str, ...]) -> socket.socket:
        deadline = time.monotonic() + self._connect_timeout
        last_err: OSError | None = None
        for host in hosts:
            self._check_cancelled()
            try:
                infos = self._resolve_addresses(host, conn.port, deadline)
                if host == 'localhost' and any('%' in info[4][0] or not _is_literal_loopback(info[4][0]) for info in infos):
                    raise ChatError('Localhost did not resolve exclusively to loopback', uncertain=False)
            except OSError as exc:
                last_err = exc
                continue
            for family, kind, proto, _, address in infos:
                if time.monotonic() >= deadline:
                    raise TimeoutError('Chat connection timed out')
                try:
                    with self._socket_lock:
                        self._check_cancelled()
                        sock = _ChatSocket(family, kind, proto)
                        sock.cancelled = self._cancelled
                        conn.sock = sock
                        # The response may outlive the connection's ownership of its socket.
                        self._active_sockets[conn] = sock.dup()
                    sock.setblocking(False)
                    try:
                        sock.connect(address)
                    except (BlockingIOError, InterruptedError):
                        # Shutdown need not interrupt an unconnected socket on Windows.
                        while True:
                            self._check_cancelled()
                            remaining = deadline - time.monotonic()
                            if remaining <= 0:
                                raise TimeoutError("Chat connection timed out")
                            _, writable, failed = select.select((), (sock,), (sock,), min(remaining, 0.1))
                            if writable or failed:
                                error = sock.getsockopt(socket.SOL_SOCKET, socket.SO_ERROR)
                                if error:
                                    raise OSError(error, "Chat connection failed")
                                break
                    with self._socket_lock:
                        self._check_cancelled()
                        sock.settimeout(self._timeout)
                    return sock
                except OSError as exc:
                    last_err = exc
                    self._close_connection(conn)
        if last_err is None:
            raise OSError("No chat server address available")
        raise last_err

    def _open_connection(self) -> tuple[http.client.HTTPConnection, str]:
        self._check_cancelled()
        parsed = urlsplit(self.config.base_url + "/chat/completions")
        scheme = parsed.scheme.lower()
        host = parsed.hostname
        if not host:
            raise ChatError("Endpoint host is missing", uncertain=False)
        port = parsed.port if parsed.port is not None else (443 if scheme == "https" else 80)
        request_path = parsed.path or "/chat/completions"

        # TLS shares the time left after DNS and TCP. Each safe retry starts a fresh budget.
        deadline = time.monotonic() + self._connect_timeout
        hosts: tuple[str, ...] = (host,)
        context = None
        conn: http.client.HTTPConnection
        if scheme == "https":
            context = ssl.create_default_context()
            context.sslsocket_class = _ChatTLSSocket
            conn = http.client.HTTPSConnection(host, port=port, timeout=self._connect_timeout, context=context)
        else:
            host = host.lower()
            conn = http.client.HTTPConnection(host, port=port, timeout=self._connect_timeout)

        connected = False
        try:
            sock = self._connect(conn, hosts)
            if scheme == "https" or host != "localhost":
                try:
                    sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                except OSError as exc:
                    if exc.errno != errno.ENOPROTOOPT:
                        raise
            if context is not None:
                self._check_cancelled()
                tls_sock = context.wrap_socket(sock, server_hostname=host, do_handshake_on_connect=False)
                setattr(tls_sock, 'cancelled', self._cancelled)
                conn.sock = tls_sock
                tls_sock.setblocking(False)
                while True:
                    self._check_cancelled()
                    if time.monotonic() >= deadline:
                        raise TimeoutError('Chat TLS handshake timed out')
                    try:
                        tls_sock.do_handshake()
                        break
                    except ssl.SSLWantReadError:
                        remaining = deadline - time.monotonic()
                        if remaining <= 0:
                            raise TimeoutError("Chat TLS handshake timed out")
                        select.select((tls_sock,), (), (tls_sock,), min(remaining, 0.1))
                    except ssl.SSLWantWriteError:
                        remaining = deadline - time.monotonic()
                        if remaining <= 0:
                            raise TimeoutError("Chat TLS handshake timed out")
                        select.select((), (tls_sock,), (tls_sock,), min(remaining, 0.1))
                with self._socket_lock:
                    self._check_cancelled()
                    tls_sock.settimeout(self._timeout)
            if time.monotonic() >= deadline:
                raise TimeoutError('Chat connection timed out')
            connected = True
            return conn, request_path
        except (OSError, http.client.HTTPException) as exc:
            self._check_cancelled()
            _capture_transport_error(_capture.get(), exc)
            raise _ChatConnectionError("Failed to connect to chat server", uncertain=False) from None
        finally:
            if not connected:
                self._close_connection(conn)

    def complete(
        self,
        instruction: str,
        payload: dict[str, Any],
        schema: dict[str, Any] | None = None,
        *,
        kind: str,
    ) -> dict[str, Any]:
        """Request structured JSON. The kind labels local usage and is not sent to the provider."""
        captured = _capture.get() or RequestCapture()
        token = _capture.set(captured)
        try:
            for attempt in range(_MAX_CONNECTION_RETRIES + 1):
                self._check_cancelled()
                captured.request_id, captured.body, captured.truncated = None, b'', False
                captured.content, captured.parsed, captured.usage = None, None, None
                captured.finish_reason = None
                captured.timings = {}
                captured.transport = {}
                captured.transport_error = {}
                captured.connection_attempt = attempt + 1
                try:
                    return self._complete_once(instruction, payload, schema, kind=kind)
                except _ChatConnectionError as exc:
                    if exc.uncertain or attempt == _MAX_CONNECTION_RETRIES:
                        raise
                    self._cancelled.wait(_CONNECTION_RETRY_DELAY)
            raise AssertionError("unreachable")
        except Exception as exc:
            setattr(exc, '_unit_response', captured)
            raise
        finally:
            _capture.reset(token)

    def _complete_once(
        self,
        instruction: object,
        payload: dict[str, Any],
        schema: dict[str, Any] | None = None,
        *,
        kind: str,
    ) -> dict[str, Any]:
        capture = _capture.get()
        assert capture is not None
        capture.request_id = uuid4().hex
        capture.on_rejection = self._on_rejection
        started = time.monotonic()
        capture.transport['started_utc'] = datetime.now(UTC).isoformat(timespec='milliseconds')
        capture.transport['timeout_seconds'] = self._timeout
        capture.transport['connect_timeout_seconds'] = self._connect_timeout
        conn = None
        sent = False
        outcome = 'error'
        failure_code = None
        instruction_chars = payload_chars = schema_chars = None
        sizes: dict[str, int] = {}
        try:
            with _measure(capture, 'prepare'):
                if not isinstance(instruction, str) or not instruction.strip():
                    raise ValueError("instruction must be a non-empty string")
                if not is_dict(payload):
                    raise ValueError("payload must be a dict")
                if schema is not None and not is_dict(schema):
                    raise ValueError("schema must be a dict or None")
                self._check_cancelled()
                try:
                    if capture.operation == 'generate':
                        instruction, payload = prepare_prompt(kind, instruction, payload)
                    payload_json = compact_json(payload)
                    schema_json = compact_json(schema) if schema is not None else None
                except (TypeError, ValueError):
                    raise ValueError("payload and schema must be JSON-serializable without NaN/Infinity") from None
                if self._on_usage is not None:
                    instruction_chars = len(instruction.strip())
                    payload_chars = len(payload_json)
                    schema_chars = len(schema_json or '')
                    # Only measure known field names. Neither text nor arbitrary keys enter usage history.
                    for key in ('sentences', 'segments', 'source_text', 'source_excerpts', 'chapters', 'registry', 'temp_entities',
                                'glossary', 'facts', 'previous_translation_sample', 'previous_context',
                                'preceding_translations', 'following_context', 'volume_context', 'chapter_context',
                                'earlier_volume_background', 'manual_context', 'address_preferences', 'style_guide',
                                'targets', 'samples', 'voices', 'roles', 'pairs', 'received_output'):
                        if key in payload:
                            sizes[key] = len(compact_json(payload[key]))
                streaming = self.config.streaming
                capture.transport['streaming'] = streaming
                prompt_schema = self.config.mode == 'prompt' or urlsplit(self.config.base_url).hostname == '9router.sondoan.dev'
                if prompt_schema:
                    system_content = (
                        f"{instruction.strip()}\n\n"
                        "Return exactly one valid JSON object with no markdown or extra text."
                    )
                    if schema_json is not None:
                        system_content += f"\nRequired JSON schema:\n{schema_json}"
                else:
                    system_content = instruction.strip()
                request_obj: dict[str, Any] = {
                    "model": self.config.model,
                    "reasoning_effort": self.config.reasoning_effort,
                    "max_tokens": 131072,
                    "messages": [
                        {"role": "system", "content": system_content},
                        {"role": "user", "content": payload_json},
                    ],
                    "stream": streaming,
                }
                if streaming:
                    request_obj['stream_options'] = {'include_usage': True}
                if self.config.mode == "json_schema" and schema is not None:
                    request_obj["response_format"] = {
                        "type": "json_schema",
                        "json_schema": {
                            "name": "response",
                            "strict": not _has_optional_properties(schema),
                            "schema": schema,
                        },
                    }
                body_bytes = compact_json(request_obj).encode("utf-8")
                headers = {
                    "Content-Type": "application/json",
                    "Accept": "text/event-stream" if streaming else "application/json",
                }
                if self._api_key:
                    headers["Authorization"] = f"Bearer {self._api_key}"

            with _measure(capture, 'connect'):
                conn, request_path = self._open_connection()
            raw_response = None
            envelope: Any = None
            framing_delimited = True
            try:
                self._check_cancelled()
                with _measure(capture, 'send'):
                    sent = True
                    conn.request("POST", request_path, body=body_bytes, headers=headers)
                self._check_cancelled(uncertain=True)
                with _measure(capture, 'headers'):
                    response = conn.getresponse()
                with response, _measure(capture, 'receive'):
                    self._check_cancelled(uncertain=True)
                    status = response.status
                    capture.transport['http_status'] = status
                    capture.transport['response_format'] = (
                        'sse' if response.headers.get_content_type() == 'text/event-stream' else 'non_sse')
                    for header in ('x-request-id', 'x-correlation-id', 'cf-ray'):
                        value = response.getheader(header)
                        if value is not None:
                            capture.transport[header] = value

                    def remember(data: bytes) -> None:
                        if data:
                            # A gateway can echo the Authorization value in its error body.
                            if self._api_key:
                                data = data.replace(self._api_key.encode(), b'[REDACTED]')
                            capture.body = data[:_CAPTURE_LIMIT]
                            capture.truncated = len(data) > _CAPTURE_LIMIT

                    if not 200 <= status < 300:
                        try:
                            remember(response.read(_CAPTURE_LIMIT + 1))
                        except (OSError, http.client.HTTPException):
                            pass  # Keep the HTTP status even if its body cannot be read.
                    if 300 <= status <= 399:
                        raise ChatError(f"Redirects are not allowed (HTTP {status})", uncertain=False)
                    if status == 504:
                        raise ChatError("Chat server gateway timed out (HTTP 504)", uncertain=True)
                    if status < 200 or status >= 300:
                        raise ChatError(f"Chat server returned HTTP {status}", uncertain=False)
                    if streaming and response.headers.get_content_type() == 'text/event-stream':
                        prefix = bytearray()
                        try:
                            envelope = _stream_envelope(response, prefix, capture, started)
                        finally:
                            if prefix:
                                remember(bytes(prefix))
                    else:
                        is_chunked = bool(getattr(response, 'chunked', False))
                        raw_length = None if is_chunked else getattr(response, 'length', None)
                        expected_length = raw_length if type(raw_length) is int and raw_length >= 0 else None
                        framing_delimited = bool(is_chunked or expected_length is not None)
                        raw_response = response.read(_MAX_RESPONSE_BYTES + 1)
                        if (
                            expected_length is not None
                            and len(raw_response) <= _MAX_RESPONSE_BYTES
                            and len(raw_response) < expected_length
                        ):
                            buf = bytearray(raw_response)
                            while len(buf) <= _MAX_RESPONSE_BYTES and len(buf) < expected_length:
                                more = response.read(
                                    min(_MAX_RESPONSE_BYTES + 1 - len(buf), expected_length - len(buf))
                                )
                                if not more:
                                    break
                                buf.extend(more)
                            raw_response = bytes(buf)
                        capture.transport['received_bytes'] = len(raw_response)
                        remember(raw_response)
                        if (
                            expected_length is not None
                            and len(raw_response) <= _MAX_RESPONSE_BYTES
                            and len(raw_response) < expected_length
                        ):
                            raise http.client.IncompleteRead(raw_response, expected_length - len(raw_response))
            except (TimeoutError, socket.timeout) as exc:
                self._check_cancelled(uncertain=True)
                _capture_transport_error(capture, exc)
                raise _ChatConnectionError("Chat request timed out after sending", uncertain=True) from None
            except (OSError, ssl.SSLError, http.client.HTTPException) as exc:
                self._check_cancelled(uncertain=True)
                _capture_transport_error(capture, exc)
                raise _ChatConnectionError("Connection interrupted while awaiting chat response", uncertain=True) from None

            with _measure(capture, 'decode'):
                try:
                    if raw_response is not None:
                        if len(raw_response) > _MAX_RESPONSE_BYTES:
                            raise ChatError("Chat response exceeded maximum allowed size", uncertain=False)
                        envelope = json.loads(raw_response.decode("utf-8"))
                except (UnicodeDecodeError, ValueError):
                    raise ChatError(
                        "Chat server response was not valid UTF-8 JSON",
                        uncertain=not framing_delimited,
                    ) from None
                if is_dict(envelope):
                    capture.usage = envelope.get('usage')
                if not is_dict(envelope):
                    raise ChatError("Chat server response must be a JSON object", uncertain=False)
                choices = envelope.get("choices")
                if not is_list(choices) or not choices or not is_dict(choices[0]):
                    raise ChatError("Chat server response missing choices", uncertain=False)
                message = choices[0].get("message")
                if not is_dict(message):
                    raise ChatError("Chat server response missing message", uncertain=False)
                content = message.get("content")
                if isinstance(content, str):
                    capture.content = content
                    capture.diagnostic_content = content.replace(self._api_key, '[REDACTED]') if self._api_key else content
                if message.get("refusal"):
                    raise ChatError("Chat server refused structured response", uncertain=False)
                finish = choices[0].get('finish_reason')
                capture.finish_reason = finish if isinstance(finish, str) else None
                if finish == 'length':
                    raise ChatError('Chat response reached output token limit')
                if finish not in (None, 'stop'):
                    raise ChatError('Chat stream did not finish normally')
                if not isinstance(content, str) or not content.strip():
                    raise ChatError("Chat server response missing message content", uncertain=False)
                content_text = _strip_markdown_fence(content) if prompt_schema else content.strip()
                try:
                    parsed: Any = json.loads(content_text)
                except ValueError:
                    raise ChatError("Chat response content was not valid JSON", uncertain=False) from None
                if kind == 'script_translation' and capture.operation in (None, 'generate'):
                    parsed = normalize_translation_envelope(parsed)
                capture.parsed = parsed
                if not is_dict(parsed):
                    raise ChatError("Chat response JSON must be an object", uncertain=False)
                if schema is not None:
                    mismatch = _schema_mismatch(parsed, schema)
                    if mismatch is not None:
                        raise ChatSchemaError(mismatch)
                outcome = 'ok'
                return parsed
        except ChatError as exc:
            if exc.cancelled:
                failure_code = 'cancelled'
            elif capture.transport_error.get('type') == 'TimeoutError':
                failure_code = 'response_timeout' if sent else 'connect_timeout'
            elif isinstance(exc, _ChatConnectionError) and sent:
                failure_code = 'disconnected'
            elif isinstance(exc, ChatSchemaError):
                failure_code = 'schema'
            if exc.uncertain:
                outcome = 'uncertain'
            elif is_clean_cancel(exc):
                outcome = 'cancelled'
            elif isinstance(exc, ChatSchemaError) or capture.content is not None:
                outcome = 'invalid'
            raise
        finally:
            try:
                if conn is not None:
                    self._close_connection(conn)
            finally:
                if self._api_key:
                    for metadata in (capture.transport, capture.transport_error):
                        for key in list(metadata):
                            if isinstance(metadata[key], str) and self._api_key in metadata[key]:
                                del metadata[key]
                capture.timings['total'] = (time.monotonic() - started) * 1000
                if self._on_usage is not None:
                    usage = capture.usage

                    def count(key: str, details: str | None = None) -> int | None:
                        values = usage.get(details) if details and is_dict(usage) else usage
                        n = values.get(key) if is_dict(values) else None
                        return n if type(n) is int and 0 <= n < 2**53 else None

                    def reported(primary: str, alias: str, detail: str | None = None) -> int | None:
                        value = count(detail, primary) if detail else count(primary)
                        if value is not None:
                            return value
                        return count(detail, alias) if detail else count(alias)

                    self._on_usage(kind, reported('prompt_tokens', 'input_tokens'),
                                   reported('completion_tokens', 'output_tokens'), {
                        'request_id': capture.request_id, 'chapter': capture.chapter, 'unit': capture.unit,
                        'model': self.config.model, 'host': urlsplit(self.config.base_url).hostname,
                        'operation': capture.operation or 'generate', 'sent': sent,
                        'reasoning_tokens': reported('completion_tokens_details', 'output_tokens_details', 'reasoning_tokens'),
                        'cached_tokens': reported('prompt_tokens_details', 'input_tokens_details', 'cached_tokens'),
                        'status': outcome, 'failure_code': failure_code,
                        'started_at': capture.transport.get('started_utc'),
                        'http_status': capture.transport.get('http_status'),
                        'connection_attempt': capture.connection_attempt,
                        'batch_index': capture.batch_index, 'batch_count': capture.batch_count,
                        'instruction_chars': instruction_chars, 'schema_chars': schema_chars,
                        'payload_chars': payload_chars, 'payload_sizes': sizes,
                        'timings': dict(capture.timings),
                    })

    def probe(self) -> None:
        result = complete_with_schema_retries(
            self,
            instruction="Respond with a JSON object setting ok to true.",
            payload={"probe": "connectivity"},
            schema=_PROBE_SCHEMA,
            kind="probe",
        )
        if result.get("ok") is not True:
            raise ChatError("Probe response did not confirm structured output", uncertain=False)


class _CREDENTIALW(ctypes.Structure):
    _fields_ = [
        ("Flags", wintypes.DWORD),
        ("Type", wintypes.DWORD),
        ("TargetName", wintypes.LPWSTR),
        ("Comment", wintypes.LPWSTR),
        ("LastWritten", wintypes.FILETIME),
        ("CredentialBlobSize", wintypes.DWORD),
        ("CredentialBlob", ctypes.POINTER(ctypes.c_ubyte)),
        ("Persist", wintypes.DWORD),
        ("AttributeCount", wintypes.DWORD),
        ("Attributes", ctypes.c_void_p),
        ("TargetAlias", wintypes.LPWSTR),
        ("UserName", wintypes.LPWSTR),
    ]


_advapi32_cache: Any = None


def _get_advapi32() -> Any:
    global _advapi32_cache
    if _advapi32_cache is not None:
        return _advapi32_cache
    if sys.platform != "win32":
        raise ChatError("Windows Credential Manager is only available on Windows", uncertain=False)
    dll = ctypes.WinDLL("advapi32", use_last_error=True)
    dll.CredReadW.argtypes = [
        wintypes.LPCWSTR,
        wintypes.DWORD,
        wintypes.DWORD,
        ctypes.POINTER(ctypes.POINTER(_CREDENTIALW)),
    ]
    dll.CredReadW.restype = wintypes.BOOL
    dll.CredWriteW.argtypes = [ctypes.POINTER(_CREDENTIALW), wintypes.DWORD]
    dll.CredWriteW.restype = wintypes.BOOL
    dll.CredDeleteW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD]
    dll.CredDeleteW.restype = wintypes.BOOL
    dll.CredFree.argtypes = [ctypes.c_void_p]
    dll.CredFree.restype = None
    _advapi32_cache = dll
    return dll


def _validate_account(account: object) -> str:
    if not isinstance(account, str) or not account.strip() or "\x00" in account:
        raise ValueError("account must be a non-empty string without NUL")
    return account.strip()


def _target_name(account: str) -> str:
    return f"{_TARGET_PREFIX}{_validate_account(account)}"


def get_secret(account: str) -> str:
    target = _target_name(account)
    advapi32 = _get_advapi32()
    pcred = ctypes.POINTER(_CREDENTIALW)()
    if not advapi32.CredReadW(target, _CRED_TYPE_GENERIC, 0, ctypes.byref(pcred)):
        err = ctypes.get_last_error()
        if err == _ERROR_NOT_FOUND:
            return ""
        raise ChatError(f"Failed to read Windows credential (error {err})", uncertain=False)
    try:
        cred = pcred.contents
        size = cred.CredentialBlobSize
        if size == 0 or not cred.CredentialBlob:
            return ""
        raw_bytes = ctypes.string_at(cred.CredentialBlob, size)
        try:
            return raw_bytes.decode("utf-16-le")
        except UnicodeDecodeError:
            raise ChatError("Stored Windows credential has invalid encoding", uncertain=False) from None
    finally:
        advapi32.CredFree(pcred)


def set_secret(account: str, key: object) -> None:
    cleaned_account = _validate_account(account)
    target = f"{_TARGET_PREFIX}{cleaned_account}"
    if not isinstance(key, str) or "\x00" in key:
        raise ValueError("key must be a string without NUL")

    advapi32 = _get_advapi32()
    if key == "":
        if not advapi32.CredDeleteW(target, _CRED_TYPE_GENERIC, 0):
            err = ctypes.get_last_error()
            if err != _ERROR_NOT_FOUND:
                raise ChatError(f"Failed to delete Windows credential (error {err})", uncertain=False)
        return

    raw_bytes = key.encode("utf-16-le")
    if len(raw_bytes) > _CRED_MAX_BLOB_BYTES:
        raise ValueError("key exceeds Windows Credential Manager maximum size")

    buf = (ctypes.c_ubyte * len(raw_bytes)).from_buffer_copy(raw_bytes)
    cred = _CREDENTIALW(
        Flags=0,
        Type=_CRED_TYPE_GENERIC,
        TargetName=target,
        Comment=None,
        LastWritten=wintypes.FILETIME(),
        CredentialBlobSize=len(raw_bytes),
        CredentialBlob=buf,
        Persist=_CRED_PERSIST_LOCAL_MACHINE,
        AttributeCount=0,
        Attributes=None,
        TargetAlias=None,
        UserName=cleaned_account,
    )
    if not advapi32.CredWriteW(ctypes.byref(cred), 0):
        err = ctypes.get_last_error()
        raise ChatError(f"Failed to write Windows credential (error {err})", uncertain=False)
