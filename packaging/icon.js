// SPDX-License-Identifier: AGPL-3.0-or-later
// Draws unlist.svg as unlist.ico (Windows) and unlist.rgba (the icon of the window, 64 x 64).
// Needed only after the drawing has changed: node packaging/icon.js, with Playwright installed.
const fs = require("fs"), path = require("path"), { chromium } = require("playwright");
(async () => {
  const here = (name) => path.join(__dirname, name), svg = fs.readFileSync(here("unlist.svg"), "utf8");
  const browser = await chromium.launch(), page = await browser.newPage(), sizes = [16, 24, 32, 48, 64, 256];
  const drawn = await page.evaluate(async ([svg, sizes]) => {
    const image = new Image();
    image.src = "data:image/svg+xml," + encodeURIComponent(svg);
    await image.decode();
    return sizes.map((size) => {
      const canvas = Object.assign(document.createElement("canvas"), { width: size, height: size });
      const pen = canvas.getContext("2d");
      pen.drawImage(image, 0, 0, size, size);
      return [canvas.toDataURL("image/png").split(",")[1], [...pen.getImageData(0, 0, size, size).data]];
    });
  }, [svg, sizes]);
  await browser.close();
  const pictures = drawn.map(([png]) => Buffer.from(png, "base64"));
  const head = Buffer.alloc(6 + 16 * sizes.length);
  head.writeUInt16LE(1, 2), head.writeUInt16LE(sizes.length, 4);
  let at = head.length;
  sizes.forEach((size, n) => {
    const entry = 6 + 16 * n;
    head.writeUInt8(size % 256, entry), head.writeUInt8(size % 256, entry + 1);
    head.writeUInt16LE(1, entry + 4), head.writeUInt16LE(32, entry + 6);
    head.writeUInt32LE(pictures[n].length, entry + 8), head.writeUInt32LE(at, entry + 12);
    at += pictures[n].length;
  });
  fs.writeFileSync(here("unlist.ico"), Buffer.concat([head, ...pictures]));
  fs.writeFileSync(here("unlist.rgba"), Buffer.from(drawn[sizes.indexOf(64)][1]));
  fs.writeFileSync(process.argv[2] || "/dev/null", pictures[5]);
})();
