"""Pinned Codex ACP offline provider fixture; no production provider or credentials.

This serves deterministic Responses API events solely on loopback. The adapter and
its real Codex child run under macOS Seatbelt with all non-loopback network denied.
The fixture demonstrates protocol wiring, not real model/provider behavior.
"""
import hashlib
import json
import os
import re
import secrets
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

_ADAPTER_SHA = 'df41d2b8fc9d1247c035adcaf73d639c610b579ed84dbe5e6e98f51cc2940827'
_CODEX_SHA = 'f30a99714dc984876864239ef60563949b1e21421a7c9180422f51fd39186bc6'
_NODE_SHA = 'ee6fb0e015284d83a91e8ec5213f43a157f8a392b58555301682892ba928c04a'
# Same override the Host tests use; the digest check below still pins the binary.
_NODE = Path(os.environ.get('OPENBOX_TEST_NODE', '/Users/red/.nvm/versions/node/v24.18.0/bin/node'))


def _check(path, expected):
    if not path.is_file() or hashlib.sha256(path.read_bytes()).hexdigest() != expected:
        raise ValueError('missing or unexpected pinned artifact: ' + str(path))


def create(root: Path, asset_dir: Path, rpc_tool_name: str, *, tool_contract: str = "legacy", tool_arguments=None):
    """Return (bound fixture server, guarded adapter argv, minimal environment).

    The caller owns starting/shutting down the HTTP server and child process. root
    must be a fresh private directory, and asset_dir holds the staged artifacts.
    """
    root, asset_dir = Path(root).resolve(), Path(asset_dir).resolve()
    if not root.is_dir() or root.stat().st_mode & 0o077:
        raise ValueError('fixture root must be a private directory')
    if not isinstance(rpc_tool_name, str) or not rpc_tool_name:
        raise ValueError('missing tool name')
    if tool_contract not in ('legacy', 'host_mcp', 'pupu_tools'):
        raise ValueError('unsupported offline tool contract')
    if tool_contract == 'pupu_tools':
        if not rpc_tool_name.startswith('mcp__pupu_tools__') or not isinstance(tool_arguments, dict) or len(json.dumps(tool_arguments)) > 65536:
            raise ValueError('invalid generic tool fixture')
    elif tool_arguments is not None:
        raise ValueError('unexpected tool arguments')
    adapter = asset_dir / 'codex-acp-v2.12.1/dist/index.js'
    codex = asset_dir / 'codex-v0.172.0/codex-aarch64-apple-darwin'
    for path, expected in ((_NODE, _NODE_SHA), (adapter, _ADAPTER_SHA), (codex, _CODEX_SHA)):
        _check(path, expected)
    home = root / 'home'
    home.mkdir(mode=0o700, exist_ok=True)
    if home.is_symlink() or not home.is_dir() or home.stat().st_mode & 0o077:
        raise ValueError('fixture home must be a private directory')

    class Fixture(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            if self.path != '/v1/responses':
                self.send_error(404)
                return
            try:
                n = int(self.headers.get('Content-Length', '0'))
                if n < 1 or n > 1000000:
                    raise ValueError('invalid request size')
                request = json.loads(self.rfile.read(n))
                # Optional wire log for tests that must inspect the exact model input.
                if isinstance(getattr(self.server, 'requests', None), list):
                    self.server.requests.append(request)
                items = request.get('input', [])
                nonce = secrets.token_hex(12)
                last_user = max((i for i, item in enumerate(items)
                                 if item.get('role') == 'user'), default=-1)
                has_result = any(item.get('type') == 'function_call_output'
                                 for item in items[last_user + 1:])
                guardian = request.get('text', {}).get('format', {}).get('name') == 'codex_output_schema'
                user_content = items[last_user].get('content', []) if last_user >= 0 else []
                skill_marker = tool_contract == 'host_mcp' and isinstance(user_content, list) and any(
                    isinstance(part, dict) and isinstance(part.get('text'), str) and
                    part['text'].startswith('Read-only skill snapshot\n') and 'PUPU_QA_READONLY_SKILL_v1' in part['text']
                    for part in user_content)
                if guardian:
                    # Synthetic classifier result is limited to this exact inert fixture.
                    texts = [part.get('text', '') for item in items for part in item.get('content', [])
                             if isinstance(part, dict) and isinstance(part.get('text'), str)]
                    planned = [text.split('Planned action JSON:\n', 1)[1] for text in texts
                               if text.startswith('Planned action JSON:\n')]
                    try:
                        action = json.loads(planned[-1])
                        arguments = action['arguments']
                        expected_args = (arguments == tool_arguments if tool_contract == 'pupu_tools' else arguments == {'input_base64': 'YWJj'} if tool_contract == 'host_mcp' else
                                         set(arguments) == {'request_id', 'fixture_digest', 'input_base64'} and
                                         re.fullmatch(r'fixture-[0-9a-f]{32}', arguments['request_id']) is not None and
                                         arguments['fixture_digest'] == '27de1653efba1a996add5a103e711109cd52502d25f8715f436d744689bc1726' and
                                         arguments['input_base64'] == 'YWJj')
                        expected = (set(action) == {'arguments', 'server', 'tool', 'tool_name'} and
                                    action['server'] == ('pupu_tools' if tool_contract == 'pupu_tools' else 'pupu_callable' if tool_contract == 'host_mcp' else 'openbox_offline') and
                                    action['tool'] == 'mcp_tool_call' and action['tool_name'] == (rpc_tool_name.rsplit('__', 1)[1] if tool_contract == 'pupu_tools' else 'sha256_bytes') and expected_args)
                    except (IndexError, KeyError, TypeError, ValueError):
                        expected = False
                    verdict = {'outcome': 'allow' if expected else 'deny', 'risk_level': 'low' if expected else 'high',
                               'user_authorization': 'unknown', 'rationale': 'Scripted offline fixture only'}
                    item = {'id': 'msg_' + nonce, 'type': 'message', 'role': 'assistant',
                            'status': 'completed', 'content': [{'type': 'output_text', 'text': json.dumps(verdict)}]}
                elif skill_marker:
                    item = {'id':'msg_'+nonce,'type':'message','role':'assistant','status':'completed',
                            'content':[{'type':'output_text','text':'Read-only skill received'}]}
                elif has_result or (tool_contract in ('host_mcp', 'pupu_tools') and (rpc_tool_name.rsplit('__', 1)[0] not in json.dumps(request.get('tools', [])) or rpc_tool_name.rsplit('__', 1)[1] not in json.dumps(request.get('tools', [])))):
                    item = {'id': 'msg_' + nonce, 'type': 'message', 'role': 'assistant',
                            'status': 'completed', 'content': [{'type': 'output_text',
                            'text': ('Offline fixture: tool request finished. See its receipt above.' if has_result else 'Offline fixture: no tool is available.')}]}
                else:
                    item = {'id': 'fc_' + nonce, 'type': 'function_call', 'call_id': 'call_' + nonce,
                            'namespace': rpc_tool_name.rsplit('__', 1)[0],
                            'name': rpc_tool_name.rsplit('__', 1)[1], 'arguments': json.dumps(
                                tool_arguments if tool_contract == 'pupu_tools' else {'input_base64': 'YWJj'} if tool_contract == 'host_mcp' else {
                                    'request_id': 'fixture-' + secrets.token_hex(16),
                                    'fixture_digest': '27de1653efba1a996add5a103e711109cd52502d25f8715f436d744689bc1726',
                                    'input_base64': 'YWJj'}),
                            'status': 'completed'}
                response = {'id': 'resp_' + nonce, 'object': 'response', 'created_at': 1,
                            'status': 'completed', 'model': 'fixture', 'output': [item],
                            'usage': {'input_tokens': 1, 'output_tokens': 1, 'total_tokens': 2}}
                events = [('response.created', {'type': 'response.created',
                           'response': dict(response, status='in_progress', output=[])}),
                          ('response.output_item.added', {'type': 'response.output_item.added',
                           'output_index': 0, 'item': item}),
                          ('response.output_item.done', {'type': 'response.output_item.done',
                           'output_index': 0, 'item': item}),
                          ('response.completed', {'type': 'response.completed', 'response': response})]
                body = ''.join('event: ' + event + '\ndata: ' + json.dumps(data) + '\n\n'
                               for event, data in events).encode()
                self.send_response(200)
                self.send_header('Content-Type', 'text/event-stream')
                self.send_header('Content-Length', str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            except (TypeError, ValueError, json.JSONDecodeError):
                self.send_error(400)

    server = ThreadingHTTPServer(('127.0.0.1', 0), Fixture)
    (home / 'config.toml').write_text(
        'model_provider = "fixture"\nmodel = "fixture"\n'
        '[model_providers.fixture]\nname = "offline fixture"\n'
        'base_url = "http://127.0.0.1:%d/v1"\nwire_api = "responses"\n'
        'requires_openai_auth = false\n' % server.server_port)
    profile = root / 'seatbelt.sb'
    profile.write_text('(version 1)\n(allow default)\n(deny network*)\n'
                       '(allow network-outbound (remote ip "localhost:*"))\n')
    env = {'PATH': '/usr/bin:/bin', 'HOME': str(home), 'CODEX_HOME': str(home),
           'TMPDIR': str(root), 'CODEX_PATH': str(codex)}
    return server, ['/usr/bin/sandbox-exec', '-f', str(profile), str(_NODE), str(adapter)], env
