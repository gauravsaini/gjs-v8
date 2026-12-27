// 16: Cairo ImageSurface & Context 2D drawing and PNG output
import Cairo from 'cairo';
import Gio from 'gi://Gio';

const outPath = '/tmp/gjs_v8_cairo_test.png';
const pngFile = Gio.File.new_for_path(outPath);
if (pngFile.query_exists(null)) {
    pngFile.delete(null);
}

const surface = new Cairo.ImageSurface(Cairo.Format.ARGB32, 32, 32);
const cr = new Cairo.Context(surface);

cr.setSourceRGB(1.0, 0.0, 0.0);
cr.rectangle(0, 0, 32, 32);
cr.fill();

surface.writeToPNG(outPath);

const w = surface.getWidth();
const h = surface.getHeight();
const stride = surface.getStride();
const existsBefore = pngFile.query_exists(null);

pngFile.delete(null);
const existsAfter = pngFile.query_exists(null);

print(`cairo_surface=${w}x${h},stride=${stride}`);
print(`cairo_png=${existsBefore},cleaned=${!existsAfter}`);
