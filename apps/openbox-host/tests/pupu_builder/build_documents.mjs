// Builds Builder Agent documents with PuPu's own renderer modules (the graph
// edits, value helpers and Kernel factory the Builder panels call). Prints one
// JSON object {variant: document}. The documents are then saved through PuPu's
// own store (save_documents.py), which validates them with the paired Unchain.
//   node --import ./register.mjs build_documents.mjs <recipes_page dir> <profile.json>
import { readFile } from 'node:fs/promises';
const [R, profilePath] = process.argv.slice(2);
const profile = JSON.parse(await readFile(profilePath, 'utf8'));
const g = await import(`${R}/skeleton_graph_edits.js`);
const io = await import(`${R}/skeleton_io.js`);
const k = await import(`${R}/kernel_config.js`);
const must = (r) => { if (!r.ok) throw new Error(JSON.stringify(r.problem)); return r.document; };

function base({ id, prompt, toolkits, outputTokens, jsonSchema, kernel = true, extraInputs = [], io: ioOverride }) {
  let doc = must(g.new_agent_document({ id, name: id }));
  doc = must(g.add_node(doc, { type: 'toolkit_pool' }));
  doc = must(g.connect_nodes(doc, { kind: 'attach', source_node_id: 'tools', source_port_id: 'attach_top', target_node_id: 'agent', target_port_id: 'attach_bot' }));
  const node = (nid) => doc.nodes.find((n) => n.id === nid);
  node('start').config.execution.outputs = [io.make_output_mapping({ name: 'text', kind: 'result', path: ['text'] }), ...extraInputs.map((n) => io.make_output_mapping({ name: n, kind: 'result', path: [n] }))];
  node('agent').config.execution.inputs = [io.make_binding({ name: 'text', value: io.ref_expression('start', ['text']), missing: 'error' }), ...extraInputs.map((n) => io.make_binding({ name: n, value: io.ref_expression('start', [n]), missing: n === 'context' ? 'error' : 'null' }))];
  node('agent').config.execution.outputs = [io.make_output_mapping({ name: 'message', kind: 'result', path: ['message'] })];
  node('end').config.execution.inputs = [io.make_binding({ name: 'message', value: io.ref_expression('agent', ['message']), missing: 'error' })];
  node('end').config.execution.outputs = [io.make_output_mapping({ name: 'message', kind: 'input', path: ['message'] })];
  if (ioOverride) ioOverride(node);
  if (kernel) {
    const kc = k.new_kernel_config(profile, { prompt });
    if (outputTokens) kc.output_tokens = outputTokens;
    if (jsonSchema) kc.json_schema = jsonSchema;
    node('agent').config.kernel = kc;
  }
  node('tools').config.toolkits = toolkits;
  return { doc, node, add: (cmd) => { doc = must(g.add_node(doc, cmd)); return doc; } };
}

// Real PuPu toolkit IDs only: `core` is PuPu's ID for Unchain's CoreToolkit
// (unchain_adapter.py toolkit map); `mcp.workspace.filesystem` is a PuPu MCP
// toolkit ID. OpenBox's Rust tool is PuPu's dev toolkit `openbox.dev` (S4).
const TOOLS = [{ id: 'core', enabled_tools: ['read', 'write'] }];
const PROMPT = 'You are a careful file assistant. Do exactly what the task asks. Task: {{#input.text#}}';
const out = {};
out.copy = base({ id: 'goose-dev-copy', prompt: PROMPT, toolkits: TOOLS, outputTokens: 512 }).doc;
out.foreign_toolkit = base({ id: 'goose-dev-foreign', prompt: PROMPT, toolkits: [{ id: 'mcp.workspace.filesystem', enabled_tools: ['write'] }], outputTokens: 512 }).doc;
// The PuPu dev toolkit for OpenBox's Rust tool (S4): `openbox.dev`.
out.rust_tool = base({ id: 'goose-dev-rust-tool', prompt: PROMPT, toolkits: [{ id: 'openbox.dev', enabled_tools: ['file_sha256'] }], outputTokens: 512 }).doc;
out.read_only = base({ id: 'goose-dev-read-only', prompt: PROMPT, toolkits: [{ id: 'core', enabled_tools: ['read'] }], outputTokens: 512 }).doc;
out.no_kernel = base({ id: 'goose-dev-no-kernel', prompt: PROMPT, toolkits: TOOLS, kernel: false }).doc;
out.tool_unavailable = base({ id: 'goose-dev-shell', prompt: PROMPT, toolkits: [{ id: 'core', enabled_tools: ['read', 'shell', 'lsp'] }], outputTokens: 512 }).doc;
out.context_required = base({ id: 'goose-dev-context', prompt: PROMPT, toolkits: TOOLS, outputTokens: 512, extraInputs: ['context'] }).doc;
out.attachments = base({ id: 'goose-dev-images', prompt: PROMPT, toolkits: TOOLS, outputTokens: 512, extraInputs: ['images'] }).doc;
out.json_schema = base({ id: 'goose-dev-schema', prompt: PROMPT, toolkits: TOOLS, outputTokens: 512, jsonSchema: { type: 'object', properties: { sha256: { type: 'string' } }, required: ['sha256'], additionalProperties: false } }).doc;
out.template_text = base({ id: 'goose-dev-template', prompt: 'Literal braces stay text: {{ not_a_var }} {% if x %}y{% endif %} Task: {{#input.text#}}', toolkits: TOOLS, outputTokens: 512 }).doc;
// Non-default output mappings, set with PuPu's own value helpers (the ones the
// Builder's Agent and End panels call).
out.end_renamed = base({ id: 'goose-dev-end-renamed', prompt: PROMPT, toolkits: TOOLS, outputTokens: 512,
  io: (node) => { node('end').config.execution.outputs = [io.make_output_mapping({ name: 'answer', kind: 'input', path: ['message'] })]; } }).doc;
out.end_two_outputs = base({ id: 'goose-dev-end-two', prompt: PROMPT, toolkits: TOOLS, outputTokens: 512,
  io: (node) => {
    node('agent').config.execution.outputs = [io.make_output_mapping({ name: 'reply', kind: 'result', path: ['message'] })];
    node('end').config.execution.inputs = [
      io.make_binding({ name: 'reply', value: io.ref_expression('agent', ['reply']), missing: 'error' }),
      io.make_binding({ name: 'task', value: io.ref_expression('start', ['text']), missing: 'error' }),
    ];
    node('end').config.execution.outputs = [
      io.make_output_mapping({ name: 'answer', kind: 'input', path: ['reply'] }),
      io.make_output_mapping({ name: 'task', kind: 'input', path: ['task'] }),
    ];
  } }).doc;
out.end_agent_field = base({ id: 'goose-dev-end-field', prompt: PROMPT, toolkits: TOOLS, outputTokens: 512,
  jsonSchema: { type: 'object', properties: { sha256: { type: 'string' } }, required: ['sha256'], additionalProperties: false },
  io: (node) => {
    node('agent').config.execution.outputs = [io.make_output_mapping({ name: 'sha256', kind: 'result', path: ['sha256'] })];
    node('end').config.execution.inputs = [io.make_binding({ name: 'sha256', value: io.ref_expression('agent', ['sha256']), missing: 'error' })];
    node('end').config.execution.outputs = [io.make_output_mapping({ name: 'sha256', kind: 'input', path: ['sha256'] })];
  } }).doc;
// Attach pools to the Agent; put an extra execution node into the flow
// (Agent -> X -> End) with PuPu's own edge commands.
for (const [variant, type] of [['subagent_pool', 'subagent_pool'], ['hooks_pool', 'hooks_pool']]) {
  const b = base({ id: `goose-dev-${variant.replace('_', '-')}`, prompt: PROMPT, toolkits: TOOLS, outputTokens: 512 });
  let d = b.add({ type });
  const added = d.nodes[d.nodes.length - 1].id;
  d = must(g.connect_nodes(d, { kind: 'attach', source_node_id: added, source_port_id: 'attach_top', target_node_id: 'agent', target_port_id: 'attach_bot' }));
  out[variant] = d;
}
for (const [variant, type] of [['code_node', 'code'], ['two_agents', 'agent']]) {
  const b = base({ id: `goose-dev-${variant.replace('_', '-')}`, prompt: PROMPT, toolkits: TOOLS, outputTokens: 512 });
  let d = b.add({ type });
  const added = d.nodes[d.nodes.length - 1].id;
  d = must(g.delete_edge(d, 'flow-agent-end'));
  d = must(g.connect_nodes(d, { kind: 'flow', source_node_id: 'agent', source_port_id: 'out', target_node_id: added, target_port_id: 'in' }));
  d = must(g.connect_nodes(d, { kind: 'flow', source_node_id: added, source_port_id: 'out', target_node_id: 'end', target_port_id: 'in' }));
  out[variant] = d;
}
process.stdout.write(JSON.stringify(out));
