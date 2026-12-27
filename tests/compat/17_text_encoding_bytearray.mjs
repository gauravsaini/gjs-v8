// 17: TextEncoder & TextDecoder UTF-8 ASCII and multi-byte emoji round-trip
const encoder = new TextEncoder();
const decoder = new TextDecoder('utf-8');

const ascii = 'hello-gjs-v8';
const asciiBytes = encoder.encode(ascii);
const asciiRoundTrip = decoder.decode(asciiBytes);
print(`ascii=${asciiBytes instanceof Uint8Array},${asciiBytes.length},${asciiBytes[0]},${asciiBytes[asciiBytes.length - 1]},${asciiRoundTrip === ascii}`);

const multi = 'GNOME 🚀 café 日本語';
const multiBytes = encoder.encode(multi);
const multiRoundTrip = decoder.decode(multiBytes);
print(`multi=${multiBytes instanceof Uint8Array},${multiBytes.length},${multiRoundTrip === multi}`);

const rocket = new Uint8Array([0xF0, 0x9F, 0x9A, 0x80]);
print(`rocket=${decoder.decode(rocket)},bytes=${Array.from(encoder.encode('🚀')).join(',')}`);
