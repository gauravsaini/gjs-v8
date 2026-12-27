// 14: GIO async I/O with Gio._promisify, async/await on GLib.MainLoop, and TextDecoder
import GLib from 'gi://GLib';
import Gio from 'gi://Gio';

Gio._promisify(Gio.File.prototype, 'load_contents_async', 'load_contents_finish');

const loop = new GLib.MainLoop(null, false);
let resultLine = 'uninitialized';

(async () => {
    try {
        const file = Gio.File.new_for_path('/etc/hosts');
        const [contents, etag] = await file.load_contents_async(null);
        const isU8 = contents instanceof Uint8Array;
        const text = new TextDecoder('utf-8').decode(contents);
        const hasLocalhost = text.includes('localhost');
        const hasEtag = typeof etag === 'string' && etag.length > 0;
        resultLine = `async_ok=true,u8=${isU8},nonempty=${contents.length > 0},localhost=${hasLocalhost},etag=${hasEtag}`;
    } catch (e) {
        resultLine = `async_err=${e.message}`;
    } finally {
        loop.quit();
    }
})();

loop.run();
print(resultLine);
