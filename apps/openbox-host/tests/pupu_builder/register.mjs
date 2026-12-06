// Lets Node load PuPu's renderer modules as written (extensionless relative
// imports, JSON imports, bare packages from an installed PuPu node_modules).
import { register } from 'node:module';
register('./loader-hooks.mjs', import.meta.url);
