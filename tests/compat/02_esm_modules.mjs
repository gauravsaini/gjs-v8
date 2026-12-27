// 02: ES Module imports (default, named, re-export, singleton, import.meta.url, dynamic import)
import combine, { bump as bump1 } from './02_helper.mjs';
import { bump as bump2, LABEL, EXTRA } from './02_reexport.mjs';
import GLib from 'gi://GLib';

print(`combine=${combine('A', 'B')}`);
print(`singleton=${bump1()},${bump2()}`);
print(`labels=${LABEL},${EXTRA}`);
print(`meta_ends_ok=${import.meta.url.endsWith('/02_esm_modules.mjs')}`);

const loop = new GLib.MainLoop(null, false);
import('./02_helper.mjs').then(ns => {
    print(`dyn_singleton=${ns.bump()},${ns.LABEL}`);
    loop.quit();
});
loop.run();
