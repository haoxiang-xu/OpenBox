"""Pinned Claude ACP and real CLI against a deterministic local-only model.

The fixture simulates the model wire protocol; it is not a vendor service or
proof of model quality, authentication, or general provider compatibility.
"""
import hashlib
import json
import os
import re
import secrets
import stat
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit

ADAPTER_SHA256 = 'bf613014aa60443a256a2d8168544c02694f1015e09bbbd9c928955b331f63d9'
CLI_SHA256 = '4874591dc39bff1188921b82cbeb8a44e3a33b0f92c888b3d43639b9344101f7'


def _verify(path, expected):
    if not path.is_file() or not os.access(path, os.X_OK):
        raise ValueError('missing executable: ' + str(path))
    h = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b''):
            h.update(block)
    if h.hexdigest() != expected:
        raise ValueError('unexpected executable digest: ' + str(path))


_SKILL_PROJECTION = re.compile(
    r"Read-only skill snapshot\nName: [^\r\n]{1,200}\n"
    r"Source: skillpack/skillpack\.[^\r\n]{1,200}\n"
    r"Revision: sha256:[0-9a-f]{64}\n\n[\s\S]*?PUPU_QA_READONLY_SKILL_v1"
)


def latest_user_has_qa_skill(messages):
    """Fixture marker only: never use this text match for authorization."""
    if not isinstance(messages, list) or not messages or not isinstance(messages[-1], dict):
        return False
    latest = messages[-1]
    content = latest.get('content')
    if latest.get('role') != 'user' or not isinstance(content, list):
        return False
    return any(isinstance(part, dict) and part.get('type') == 'text' and
               isinstance(part.get('text'), str) and _SKILL_PROJECTION.search(part['text'])
               for part in content)

def create(root: Path, asset_dir: Path, rpc_tool_name: str, *, tool_contract: str = "legacy", tool_arguments=None):
    """Return unstarted HTTP server, sandboxed ACP argv and isolated env.

    Caller owns serving and closing the server and creating the private root.
    The named MCP tool must be registered by the caller on session/new or load.
    """
    root = Path(root).resolve()
    asset_dir = Path(asset_dir).resolve()
    adapter, cli = asset_dir / 'claude-agent-acp', asset_dir / 'claude'
    _verify(adapter, ADAPTER_SHA256)
    _verify(cli, CLI_SHA256)
    if not rpc_tool_name or not rpc_tool_name.replace('_', '').isalnum():
        raise ValueError('invalid tool name')
    if tool_contract not in ('legacy', 'host_mcp', 'pupu_tools'):
        raise ValueError('unsupported offline tool contract')
    if tool_contract == 'pupu_tools':
        if not rpc_tool_name.startswith('mcp__pupu_tools__') or not isinstance(tool_arguments, dict) or len(json.dumps(tool_arguments)) > 65536:
            raise ValueError('invalid generic tool fixture')
    elif tool_arguments is not None:
        raise ValueError('unexpected tool arguments')
    home = root / 'claude-home'
    try:
        home.mkdir(mode=0o700)
    except FileExistsError:
        pass
    info = home.lstat()
    if (not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid()
            or stat.S_IMODE(info.st_mode) & 0o077):
        raise ValueError('Claude home must be an owned private directory')
    profile = root / 'claude-loopback.sb'
    profile.write_text('(version 1)\n(allow default)\n(deny network*)\n'
                       '(allow network-outbound (remote ip "localhost:*"))\n')

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_args):
            pass

        def do_POST(self):
            if urlsplit(self.path).path != '/v1/messages':
                self.send_error(404)
                return
            try:
                length = int(self.headers.get('Content-Length', '0'))
                if length < 1 or length > 4_000_000:
                    raise ValueError('invalid length')
                request = json.loads(self.rfile.read(length))
                # Optional wire log for tests that must inspect the exact model input.
                if isinstance(getattr(self.server, 'requests', None), list):
                    self.server.requests.append(request)
                messages = request['messages']
                latest = messages[-1]
                content = latest.get('content', [])
                finished = any(isinstance(item, dict) and item.get('type') == 'tool_result'
                               for item in content) if isinstance(content, list) else False
                tool_available = rpc_tool_name in json.dumps(request.get('tools', []))
                skill_marker = tool_contract == 'host_mcp' and latest_user_has_qa_skill(messages)
                if skill_marker:
                    block = {'type':'text','text':'Read-only skill received'}
                    delta = {'type':'text_delta','text':block['text']}
                    stop = 'end_turn'
                elif finished or (tool_contract in ('host_mcp', 'pupu_tools') and not tool_available):
                    block = {'type': 'text', 'text': ('Offline fixture received a tool response. Inspect its receipt for the outcome.' if finished else 'Offline fixture: no tool is available.')}
                    delta = {'type': 'text_delta', 'text': block['text']}
                    stop = 'end_turn'
                else:
                    block = {'type': 'tool_use', 'id': 'toolu_' + secrets.token_hex(12),
                             'name': rpc_tool_name, 'input': {}}
                    delta = {'type': 'input_json_delta', 'partial_json': json.dumps(tool_arguments if tool_contract == 'pupu_tools' else {'input_base64': 'YWJj'} if tool_contract == 'host_mcp' else {'request_id': secrets.token_hex(8), 'fixture_digest': '27de1653efba1a996add5a103e711109cd52502d25f8715f436d744689bc1726', 'input_base64': 'YWJj'})}
                    stop = 'tool_use'
                message = {'id': 'msg_' + secrets.token_hex(12), 'type': 'message', 'role': 'assistant',
                           'content': [], 'model': request.get('model', 'claude-sonnet-4-5'),
                           'stop_reason': None, 'stop_sequence': None,
                           'usage': {'input_tokens': 1, 'output_tokens': 0}}
                events = [('message_start', {'type': 'message_start', 'message': message}),
                          ('content_block_start', {'type': 'content_block_start', 'index': 0,
                                                   'content_block': {'type':'text','text':''} if (finished or skill_marker or (tool_contract in ('host_mcp', 'pupu_tools') and not tool_available)) else block}),
                          ('content_block_delta', {'type': 'content_block_delta', 'index': 0, 'delta': delta}),
                          ('content_block_stop', {'type': 'content_block_stop', 'index': 0}),
                          ('message_delta', {'type': 'message_delta', 'delta': {'stop_reason': stop, 'stop_sequence': None},
                                             'usage': {'output_tokens': 1}}),
                          ('message_stop', {'type': 'message_stop'})]
                self.send_response(200)
                self.send_header('Content-Type', 'text/event-stream')
                self.end_headers()
                for event, data in events:
                    self.wfile.write(('event: ' + event + '\ndata: ' + json.dumps(data) + '\n\n').encode())
                    self.wfile.flush()
            except (ValueError, KeyError, TypeError, json.JSONDecodeError):
                self.send_error(400)

    server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    env = {'PATH': '/usr/bin:/bin', 'HOME': str(home), 'TMPDIR': str(root),
           'ANTHROPIC_BASE_URL': 'http://127.0.0.1:' + str(server.server_port),
           'ANTHROPIC_API_KEY': 'offline-test-placeholder', 'DISABLE_TELEMETRY': '1',
           'CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC': '1', 'DISABLE_UPDATES': '1'}
    return server, ['/usr/bin/sandbox-exec', '-f', str(profile), str(adapter)], env
