# Invitation QR rendering

The CLI embeds `examples/qr.js` in generated games. QR data is rendered in the browser. No invitation goes to an external image service.

The bundle contains qrcode-generator 1.4.4 by Kazuhiko Arase under the MIT license reproduced at the top of the file. The upstream npm tarball has SHA-256 `ab6ed47d378877441deae95972e07b2716c26545a735a23aa6b9d442b33026ed`. To reproduce it from the repository root using esbuild 0.27.7, run the following in a shell with npm and esbuild available.

```sh
work=$(mktemp -d)
npm pack --ignore-scripts --pack-destination "$work" qrcode-generator@1.4.4
echo "ab6ed47d378877441deae95972e07b2716c26545a735a23aa6b9d442b33026ed  $work/qrcode-generator-1.4.4.tgz" | shasum -a 256 -c - || exit 1
tar -xzf "$work/qrcode-generator-1.4.4.tgz" -C "$work" package/qrcode.js
cat > "$work/qr-entry.js" <<'JS'
import encode from './package/qrcode.js'
globalThis.robioQr = (target, link) => {
  const qr = encode(0, 'M')
  qr.addData(link)
  qr.make()
  const n = qr.getModuleCount()
  const side = target.width = target.height = (n+8)*6
  const ctx = target.getContext('2d')
  ctx.fillStyle = 'white'
  ctx.fillRect(0,0,side,side)
  ctx.fillStyle = 'black'
  for (let y=0;y<n;y++) for (let x=0;x<n;x++)
    if (qr.isDark(y,x)) ctx.fillRect(24+x*6,24+y*6,6,6)
}
JS
sed -n '1,/^ \*\//p' examples/qr.js > "$work/qr.js"
esbuild "$work/qr-entry.js" --bundle --minify >> "$work/qr.js"
cmp examples/qr.js "$work/qr.js"
```
