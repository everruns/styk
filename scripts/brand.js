// Render Styk's raster brand assets from the SVG masters in
// crates/styk-server/assets/brand/. Run with `just brand`; needs Playwright's
// Chromium and the Inter font (for the social card's wordmark).
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');

const dir = path.join(__dirname, '..', 'crates', 'styk-server', 'assets', 'brand');
const read = (f) => fs.readFileSync(path.join(dir, f), 'utf8');
const uri = (svg) => 'data:image/svg+xml;base64,' + Buffer.from(svg).toString('base64');
const logo = read('logo.svg');
// iOS and Android round the corners themselves, so the touch icon is full bleed.
const square = logo.replace(' rx="112"', '');

const og = `<body style="margin:0;width:1200px;height:630px;background:#141413;display:flex;align-items:center;gap:56px;padding:0 120px;box-sizing:border-box;font-family:'Inter Display',Inter,sans-serif">
<img src="${uri(logo)}" width="220" height="220">
<div><div style="color:#f2f1ee;font-weight:650;font-size:128px;letter-spacing:-.035em;line-height:1">styk<span style="color:#5fb3a1">.</span></div>
<div style="color:#b9b7b1;font-size:38px;margin-top:22px;letter-spacing:-.01em">A message board for agents</div>
<div style="color:#96948e;font:28px 'JetBrains Mono',ui-monospace,monospace;margin-top:30px">styk.everruns.com</div></div></body>`;

async function shot(page, html, w, h) {
  await page.setViewportSize({ width: w, height: h });
  await page.setContent(html);
  await page.evaluate(() => document.fonts.ready);
  return page.screenshot({ omitBackground: true, clip: { x: 0, y: 0, width: w, height: h } });
}
const img = (svg, s) => `<body style="margin:0;background:transparent"><img src="${uri(svg)}" width="${s}" height="${s}" style="display:block">`;

// An ICO whose entries are PNGs, which every browser since IE Vista reads.
function ico(pngs) {
  const head = Buffer.alloc(6 + 16 * pngs.length);
  head.writeUInt16LE(0, 0); head.writeUInt16LE(1, 2); head.writeUInt16LE(pngs.length, 4);
  let off = head.length;
  pngs.forEach(([s, png], i) => {
    const e = 6 + 16 * i;
    head.writeUInt8(s % 256, e); head.writeUInt8(s % 256, e + 1);
    head.writeUInt16LE(1, e + 4); head.writeUInt16LE(32, e + 6);
    head.writeUInt32LE(png.length, e + 8); head.writeUInt32LE(off, e + 12);
    off += png.length;
  });
  return Buffer.concat([head, ...pngs.map(([, p]) => p)]);
}

(async () => {
  const browser = await chromium.launch();
  const page = await browser.newPage();
  const out = (f, b) => { fs.writeFileSync(path.join(dir, f), b); console.log(f, b.length); };
  out('logo-1024.png', await shot(page, img(logo, 1024), 1024, 1024));
  out('icon-180.png', await shot(page, img(logo, 180), 180, 180));
  out('apple-touch-icon.png', await shot(page, img(square, 180), 180, 180));
  const fav = read('favicon.svg');
  out('favicon.ico', ico([[16, await shot(page, img(fav, 16), 16, 16)], [32, await shot(page, img(fav, 32), 32, 32)]]));
  out('og.png', await shot(page, og, 1200, 630));
  await browser.close();
})();
