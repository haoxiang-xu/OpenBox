import { readFile } from 'node:fs/promises';
export async function resolve(specifier, context, next) {
  let r;
  try { r = await next(specifier, context); }
  catch (e) {
    if ((specifier.startsWith('./') || specifier.startsWith('../')) && !/\.[cm]?js$|\.json$/.test(specifier)) {
      try { r = await next(specifier + '.js', context); } catch { r = await next(specifier + '/index.js', context); }
    } else if (!specifier.startsWith('.') && !specifier.startsWith('/') && !specifier.startsWith('node:') && process.env.PUPU_NODE_MODULES_PARENT) {
      r = await next(specifier, { ...context, parentURL: process.env.PUPU_NODE_MODULES_PARENT });
    } else throw e;
  }
  return r;
}
export async function load(url, context, next) {
  if (url.endsWith('.json')) {
    return { format: 'module', shortCircuit: true, source: 'export default ' + await readFile(new URL(url), 'utf8') + ';' };
  }
  return next(url, context);
}
