"""Write project-local failure metadata without formatting exceptions or their tracebacks."""
from __future__ import annotations

import json
import math
import re
from datetime import UTC, datetime
from pathlib import Path
from threading import Lock
from time import monotonic
from urllib.parse import urlsplit
from uuid import uuid4

from ..json_types import is_dict, is_list
from .chat_client import VALID_MODES, VALID_REASONING_EFFORTS, ChatConfig, ChatError, ChatSchemaError, RequestCapture

_LOG_NAME = 'chat-errors.jsonl'
_ROOT_PACKAGE = (__package__ or 'story_audiobook').split('.', 1)[0]
_LOCK = Lock()
_SCHEMA_DETAIL_RE = re.compile(r'at \$[A-Za-z0-9_.*\[\]-]{0,120}: [A-Za-z0-9_.,: ()\[\]-]{1,220}')
_VALIDATION_MESSAGES = frozenset({
    'Trích dẫn không khớp khoảng ký tự trong nguyên văn.', 'Trích dẫn không phủ nguyên văn đúng thứ tự.',
    'Phân tích không phủ toàn bộ đoạn nguồn.', 'Nhận định không có nội dung hoặc nhãn hợp lệ.',
    'Biệt danh không có bằng chứng nguyên văn.', 'Biệt danh đang trỏ đến nhiều nhân vật.',
    'Vai không hợp lệ: chỉ lời nhân vật mới được ghi tên người nói.', 'Máy chủ bỏ trống bản dịch của đoạn.',
})
_VALIDATION_DETAILS = {
    'coverage': 'Phân đoạn phải phủ mọi câu nguồn đúng một lần, theo thứ tự.',
    'protected_boundary': 'Phân đoạn không được đi qua ranh giới dữ liệu đã sửa tay.',
    'translation': 'Bản dịch, ID người nói và cảm xúc không được để trống.',
    'temp_identity': 'TEMP phải có ID duy nhất, mô tả và bằng chứng nguồn nhất quán.',
    'evidence': 'Bằng chứng phải khớp nguyên văn và vị trí câu nguồn.',
    'alias': 'Bí danh phải có bằng chứng nguyên văn và trỏ tới một nhân vật hợp lệ.',
    'pov': 'Loại POV và ID người kể không hợp lệ hoặc không khớp POV đã xác nhận.',
    'addressee': 'Loại người nghe và ID người nghe phải khớp nhau.',
    'identity': 'ID nhân vật hoặc vai hệ thống không hợp lệ.',
    'identity_map': 'Bảng mã ID nhân vật phải hợp lệ, duy nhất và không xung đột danh tính.',
    'persistence': 'Kịch bản lưu phải khớp các phân đoạn nguồn.',
}
_CHAT_REASONS = frozenset({
    'Chat request cancelled', 'Endpoint host is missing', 'Localhost did not resolve exclusively to loopback',
    'Failed to connect to chat server', 'Chat server gateway timed out (HTTP 504)',
    'Chat request timed out after sending', 'Connection interrupted while awaiting chat response', 'Disconnected',
    'Chat response exceeded maximum allowed size', 'Chat server response was not valid UTF-8 JSON',
    'Chat server response must be a JSON object', 'Chat server response missing choices',
    'Chat server response missing message', 'Chat server refused structured response',
    'Chat server response missing message content', 'Chat response content was not valid JSON',
    'Chat response JSON must be an object', 'Chat response JSON did not match schema',
    'Probe response did not confirm structured output',
    'Chat stream ended before completion', 'Chat stream returned an error',
    'Chat stream did not finish normally', 'Invalid chat stream event',
    'Chat response reached output token limit',
})


def _chat_reason(exc: ChatError) -> str:
    if len(exc.args) == 1 and type(exc.args[0]) is str:
        message = exc.args[0]
        if message in _CHAT_REASONS or re.fullmatch(
                r'Chat server returned HTTP [1-9][0-9]{2}|Redirects are not allowed \(HTTP 3[0-9]{2}\)', message):
            return message
    return 'Chat request failed'


def _chat_metadata(config: ChatConfig) -> dict[str, str]:
    fields: dict[str, str] = {}
    try:
        url = urlsplit(config.base_url)
        host, port = url.hostname, url.port
        if host and re.fullmatch(r'[a-z0-9.:_-]+', host):
            if ':' in host:
                host = f'[{host}]'
            fields['host'] = host if port is None else f'{host}:{port}'
    except ValueError:
        pass
    if config.mode in VALID_MODES:
        fields['mode'] = config.mode
    if config.reasoning_effort in VALID_REASONING_EFFORTS:
        fields['reasoning_effort'] = config.reasoning_effort
    if len(config.model) <= 128 and re.fullmatch(r'[A-Za-z0-9_.+-]+(?:[/:@][A-Za-z0-9_.+-]+)*', config.model):
        fields['model'] = config.model
    return fields


def _transport_metadata(response: RequestCapture) -> dict[str, str | int | float | dict[str, str | int]]:
    fields: dict[str, str | int | float | dict[str, str | int]] = {}
    for key, value in response.transport.items():
        if key in ('received_bytes', 'events', 'content_bytes', 'reasoning_chars', 'http_status'):
            if type(value) is int and value >= 0:
                fields[key] = value
        elif key in ('last_read_ms', 'last_event_ms', 'timeout_seconds', 'connect_timeout_seconds'):
            if type(value) in (int, float) and math.isfinite(value) and value >= 0:
                fields[key] = value
        elif key in ('streaming', 'done', 'eof') and type(value) is bool:
            fields[key] = value
        elif key == 'phase' and value in ('prepare', 'connect', 'send', 'headers', 'receive', 'decode'):
            fields[key] = value
        elif key == 'response_format' and value in ('sse', 'non_sse'):
            fields[key] = value
        elif (key == 'started_utc' and isinstance(value, str)
              and re.fullmatch(r'\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}\+00:00', value)):
            fields[key] = value
        elif (key in ('x-request-id', 'x-correlation-id', 'cf-ray', 'server_response_id')
              and isinstance(value, str) and re.fullmatch(r'[A-Za-z0-9_.:-]{1,128}', value)):
            fields[key] = value
    if response.finish_reason in ('stop', 'length', 'content_filter', 'tool_calls', 'function_call'):
        fields['finish_reason'] = response.finish_reason
    error: dict[str, str | int] = {}
    for key, value in response.transport_error.items():
        if key in ('errno', 'winerror', 'verify_code', 'partial_bytes', 'expected_bytes') and type(value) is int:
            error[key] = value
        elif (key == 'type' and isinstance(value, str)
              and re.fullmatch(r'[A-Za-z][A-Za-z0-9]{0,63}', value)):
            error[key] = value
        elif (key in ('library', 'reason') and isinstance(value, str)
              and re.fullmatch(r'[A-Z][A-Z0-9_]{0,95}', value)):
            error[key] = value
    if error:
        fields['error'] = error
    return fields


def _is_package_frame(module: object, package: object, source: Path) -> bool:
    if not isinstance(module, str) or not isinstance(package, str):
        return False
    if module != _ROOT_PACKAGE and not module.startswith(f'{_ROOT_PACKAGE}.'):
        return False
    if package != _ROOT_PACKAGE and not package.startswith(f'{_ROOT_PACKAGE}.'):
        return False
    parts = tuple(module.split('.'))
    dir_parts = source.parts[:-1]
    if source.stem == '__init__':
        return len(dir_parts) >= len(parts) and dir_parts[-len(parts):] == parts
    expected_dirs = parts[:-1]
    return (
        bool(expected_dirs)
        and source.stem == parts[-1]
        and len(dir_parts) >= len(expected_dirs)
        and dir_parts[-len(expected_dirs):] == expected_dirs
    )


def prior_failure_codes(path: Path, request_ids: set[str]) -> dict[str, str]:
    """Recover only known error classes for old receipts. Never return raw log content."""
    codes: dict[str, str] = {}
    if not request_ids:
        return codes
    try:
        with path.open('rb') as stream:
            # Read at most the recent tail, even for a long-running library.
            size = stream.seek(0, 2)
            stream.seek(max(0, size - 256 * 1024))
            lines = stream.read(256 * 1024).splitlines()
    except OSError:
        return codes
    for line in lines:
        try:
            row = json.loads(line)
        except (ValueError, UnicodeError, RecursionError):
            continue
        if not is_dict(row) or not isinstance(rid := row.get('request_id'), str) or rid not in request_ids:
            continue
        transport = row.get('transport')
        error = transport.get('error') if is_dict(transport) else None
        if row.get('failure_type') == 'ChatSchemaError':
            codes[rid] = 'schema'
        elif is_dict(error) and error.get('type') == 'RemoteDisconnected':
            codes[rid] = 'disconnected'
    return codes


def record_failure(root: Path, exc: Exception, *, stage: str, chapter: int | None = None,
                   unit: int | None = None, offset: int | None = None, started: float | None = None,
                   text_chars: int | None = None, chat: ChatConfig | None = None,
                   reason: str | None = None, attempt: int | None = None,
                   response: RequestCapture | None = None, validation_code: str | None = None) -> Path | None:
    """Best-effort append. Use application-defined labels and validation codes, never exception text."""
    try:
        # A response can pass JSON checks but fail a later check (for example, shifted dialogue).
        if (response is not None and isinstance(exc, ValueError) and response.request_id
                and response.on_rejection is not None):
            response.on_rejection(response.request_id)
        log_path = root.resolve() / _LOG_NAME
        with _LOCK:
            seen: set[int] = set()
            cause: BaseException | None = exc
            while cause is not None and id(cause) not in seen:
                if getattr(cause, '_story_audiobook_failure_log', None) == log_path:
                    return log_path
                seen.add(id(cause))
                cause = cause.__cause__

            if log_path.is_symlink() or log_path.resolve() != log_path:
                return None
            frames: list[dict[str, str | int]] = []
            trace = exc.__traceback__
            while trace is not None:
                code = trace.tb_frame.f_code
                source = Path(code.co_filename)
                module = trace.tb_frame.f_globals.get('__name__')
                package = trace.tb_frame.f_globals.get('__package__')
                if _is_package_frame(module, package, source):
                    frames.append({'file': source.name, 'line': trace.tb_lineno, 'function': code.co_name})
                trace = trace.tb_next
            response = response or getattr(exc, '_unit_response', None)
            if response is not None:
                chapter = chapter if chapter is not None else response.chapter
                unit = unit if unit is not None else response.unit
            row: dict[str, object] = {
                'time_utc': datetime.now(UTC).isoformat(timespec='milliseconds'),
                'stage': stage, 'task': stage, 'chapter': chapter, 'unit': unit,
                'failure_type': type(exc).__name__, 'traceback': frames,
                'reason': reason or (_chat_reason(exc) if isinstance(exc, ChatError) else 'Operation failed'),
            }
            audio: dict[str, str | int | list[int]] = {}
            context = getattr(exc, '_tts_context', {})
            if is_dict(context):
                for key, value in context.items():
                    if key == 'clip_key' and isinstance(value, str) and re.fullmatch(r'[0-9a-f]{64}', value):
                        audio[key] = value
                    elif key == 'voice_id' and isinstance(value, str) and re.fullmatch(r'[A-Za-z0-9_-]{1,80}', value):
                        audio[key] = value
                    elif key in ('clip_index', 'batch_size') and type(value) is int and value > 0:
                        audio[key] = value
                    elif key == 'engine' and value in ('vieneu', 'kokoro', 'omnivoice', 'espeak', 'supertonic'):
                        audio[key] = value
                    elif key == 'device' and value in ('cpu', 'cuda'):
                        audio[key] = value
            details = getattr(exc, '_tts_diagnostics', {})
            if is_dict(details):
                for key, value in details.items():
                    if key in ('samples', 'sample_rate', 'nan_samples', 'inf_samples', 'batch_index') and type(value) is int and value >= 0:
                        audio[key] = value
                    elif key == 'problem' and value in ('shape', 'empty', 'nonfinite'):
                        audio[key] = value
                    elif (key == 'shape' and is_list(value) and len(value) <= 8
                          and all(type(n) is int and n >= 0 for n in value)):
                        audio[key] = value
            if audio:
                row['audio'] = audio
            if response is not None and isinstance(response.request_id, str) and re.fullmatch(r'[0-9a-f]{32}', response.request_id):
                row['request_id'] = response.request_id
            if response is not None:
                transport = _transport_metadata(response)
                if transport:
                    row['transport'] = transport
                timings = getattr(response, 'timings', {})
                if is_dict(timings):
                    safe_timings = {key: value for key, value in timings.items()
                                    if key in ('prepare', 'connect', 'send', 'headers', 'first_token',
                                               'receive', 'decode', 'total')
                                    and type(value) in (int, float) and math.isfinite(value) and value >= 0}
                    if safe_timings:
                        row['timings_ms'] = safe_timings
            if (isinstance(exc, ValueError) and len(exc.args) == 1 and type(exc.args[0]) is str
                    and (exc.args[0] in _VALIDATION_MESSAGES or re.fullmatch(
                        r'Phân tích thiếu câu [0-9]+ đến [0-9]+\.|Dải câu không hợp lệ; cần bắt đầu ở câu [0-9]+ và không vượt quá câu [0-9]+\.',
                        exc.args[0]))):
                row['detail'] = exc.args[0]
            if isinstance(exc, ChatError):
                row['uncertain'] = exc.uncertain
                if (isinstance(exc, ChatSchemaError) and type(exc.schema_detail) is str
                        and _SCHEMA_DETAIL_RE.fullmatch(exc.schema_detail)):
                    row['detail'] = exc.schema_detail
            if type(validation_code) is str and validation_code in _VALIDATION_DETAILS:
                row['validation_code'] = validation_code
                row['detail'] = _VALIDATION_DETAILS[validation_code]
            validation_path = getattr(exc, 'path', None)
            if (isinstance(validation_path, str) and len(validation_path) <= 180 and re.fullmatch(
                    r'/(?:segments|temp_entities|facts|aliases|pauses|new_or_updated_characters|chapter_povs|patches)/[0-9]+'
                    r'(?:/evidence/[0-9]+)?/(?:sample_context|description|quote|after_quote|sentence|chapter|'
                    r'canonical_name|aliases|speaker_id|addressee_kind|addressee_id|pov_character_id|path)',
                    validation_path)):
                row['validation_path'] = validation_path
            row.update({key: value for key, value in (
                ('offset', offset), ('text_chars', text_chars), ('attempt', attempt),
                ('elapsed_ms', round((monotonic() - started) * 1000) if started is not None else None),
            ) if value is not None})
            if chat is not None:
                row.update(_chat_metadata(chat))
            if response is not None and (response.body or response.content):
                directory = log_path.parent / 'error-responses'
                try:
                    directory.mkdir(mode=0o700, exist_ok=True)
                    if directory.resolve() != directory or directory.is_symlink():
                        raise OSError('Unsafe capture directory')
                    if response.body:
                        path = directory / f'{uuid4().hex}.txt'
                        with path.open('xb') as body:
                            body.write(response.body)
                        row['response_file'] = path.relative_to(log_path.parent).as_posix()
                        row['response_truncated'] = response.truncated
                    if response.content and (response.truncated or not response.body):
                        path = directory / f'{uuid4().hex}.content.txt'
                        with path.open('x', encoding='utf-8', newline='') as content:
                            content.write(response.diagnostic_content if response.diagnostic_content is not None else response.content)
                        row['response_content_file'] = path.relative_to(log_path.parent).as_posix()
                except OSError:
                    row['response_save_failed'] = True
            with log_path.open('a', encoding='utf-8') as log:
                log.write(json.dumps(row, ensure_ascii=False) + '\n')
            setattr(exc, '_story_audiobook_failure_log', log_path)
            return log_path
    except Exception:  # noqa: BLE001 - diagnostics must not replace the original failure
        return None
