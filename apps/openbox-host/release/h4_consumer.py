"""Strict reference consumer for the H4 answer, openbox.offline.runtime.v1.

`read(answer)` accepts exactly the v1 shape and rejects any unknown or
missing field. It returns what a caller may conclude, and nothing more:

- `record`: "found" or "not_found";
- `identity`: "verified", "refused", "unconfirmed" or None;
- `dispatch`: "observed", "none", "unknown" or None;
- `adapter_cleanup_unconfirmed`: the original run ID still holds this
  chat's adapter ownership and the exit is not confirmed. The ownership is
  written before the spawn, so this does not prove an adapter was started,
  and it says nothing about the prompt: only `dispatch` does.
"""
import re

SCHEMA = 'openbox.offline.runtime.v1'
RUN_ID = re.compile(r'^[0-9a-f]{32}$')
SHA256 = re.compile(r'^[0-9a-f]{64}$')
LAUNCH = {'host_spawned', 'pinned_path_for_adapter', 'sandbox_allowed_not_observed'}
REFUSALS = {
    'OPENBOX_RUNTIME_IDENTITY_MISMATCH', 'OPENBOX_PROTOCOL_UNSUPPORTED', 'OPENBOX_MODE_UNAVAILABLE',
}


class Invalid(ValueError):
    pass


def _keys(obj, required, optional=()):
    if not isinstance(obj, dict):
        raise Invalid(f'expected an object, got {type(obj).__name__}')
    missing = set(required) - obj.keys()
    extra = obj.keys() - set(required) - set(optional)
    if missing or extra:
        raise Invalid(f'missing {sorted(missing)}, unknown {sorted(extra)}')


def _ms(value):
    if not isinstance(value, int) or isinstance(value, bool) or value <= 0:
        raise Invalid(f'bad unix ms: {value!r}')


def _string(value, nullable=False):
    if value is None and nullable:
        return
    if not isinstance(value, str) or not value:
        raise Invalid(f'bad string: {value!r}')


def _identity(identity):
    status = identity.get('status') if isinstance(identity, dict) else None
    if status == 'verified':
        _keys(identity, ['status', 'verified_at_unix_ms', 'host', 'engine', 'components', 'protocol',
                         'agent', 'effective', 'capabilities'])
        _ms(identity['verified_at_unix_ms'])
        _keys(identity['host'], ['sha256', 'contract'])
        _string(identity['host']['sha256'])
        if identity['host']['contract'] != 'openbox.offline.capabilities.v1':
            raise Invalid('bad host contract')
        if identity['engine'] not in ('claude', 'codex'):
            raise Invalid('bad engine')
        if not isinstance(identity['components'], list) or not identity['components']:
            raise Invalid('bad components')
        for c in identity['components']:
            _keys(c, ['role', 'name', 'version', 'sha256', 'launch'])
            _string(c['role']), _string(c['name']), _string(c['version'], nullable=True)
            if not SHA256.match(c['sha256'] or '') or c['launch'] not in LAUNCH:
                raise Invalid(f'bad component {c}')
        _keys(identity['protocol'], ['acp'])
        _keys(identity['agent'], ['name', 'version'])
        _keys(identity['effective'], ['mode', 'model', 'reasoning_effort'])
        _keys(identity['capabilities'], ['pupu_tools_multiturn', 'pupu_tools_cancel',
                                         'pupu_tools_cold_resume', 'question'])
    elif status == 'refused':
        _keys(identity, ['status', 'code', 'checked_at_unix_ms', 'engine', 'mismatched_roles'])
        if identity['code'] not in REFUSALS:
            raise Invalid('bad refusal code')
        _ms(identity['checked_at_unix_ms'])
        if not isinstance(identity['mismatched_roles'], list):
            raise Invalid('bad mismatched_roles')
    elif status == 'unconfirmed':
        _keys(identity, ['status', 'reason'])
        if identity['reason'] != 'OPENBOX_RUNTIME_UNCONFIRMED':
            raise Invalid('bad reason')
    else:
        raise Invalid(f'bad identity status {status!r}')
    return status


def _dispatch(dispatch):
    status = dispatch.get('status') if isinstance(dispatch, dict) else None
    if status == 'observed':
        _keys(dispatch, ['status', 'observed_at_unix_ms'])
        _ms(dispatch['observed_at_unix_ms'])
    elif status in ('none', 'unknown'):
        _keys(dispatch, ['status'])
    else:
        raise Invalid(f'bad dispatch status {status!r}')
    return status


def read(answer, chat_id, run_id):
    """Validates one H4 answer for the asked chat and run ID."""
    if not isinstance(answer, dict) or answer.get('schema') != SCHEMA:
        raise Invalid('bad schema')
    if answer.get('chat_id') != chat_id or answer.get('run_id') != run_id or not RUN_ID.match(run_id):
        raise Invalid('answer is not for the asked chat and run ID')
    record = answer.get('record')
    identity = dispatch = None
    if record == 'not_found':
        _keys(answer, ['schema', 'chat_id', 'run_id', 'record'], ['process'])
    elif record == 'found':
        _keys(answer, ['schema', 'chat_id', 'run_id', 'record', 'identity', 'dispatch'], ['process'])
        identity = _identity(answer['identity'])
        dispatch = _dispatch(answer['dispatch'])
        if identity == 'refused' and dispatch != 'none':
            raise Invalid('a refused start never dispatches')
        if 'process' in answer and identity != 'refused':
            raise Invalid('process is reported only without a run record')
    else:
        raise Invalid(f'bad record {record!r}')
    unconfirmed = False
    if 'process' in answer:
        if answer['process'] != {'cleanup': 'unconfirmed'}:
            raise Invalid(f'bad process {answer["process"]!r}')
        unconfirmed = True
    return {'record': record, 'identity': identity, 'dispatch': dispatch,
            'adapter_cleanup_unconfirmed': unconfirmed}
