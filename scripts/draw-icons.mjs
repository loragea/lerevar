// Draws every icon of the app from the SVGs in src/assets/icon/.
//
//   node scripts/draw-icons.mjs
//
// lerevar.svg serves 48 pixels and more. A picture that is merely made smaller
// blurs at 32 and 16 pixels, so those have drawings of their own, with fewer
// lines, laid on whole pixels.
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const icons = join(root, "src-tauri/icons");
const work = mkdtempSync(join(tmpdir(), "lerevar-icons-"));

function draw(svg, ...more) {
  const cli = join(root, "node_modules/@tauri-apps/cli/tauri.js");
  const source = join(root, "src/assets/icon", svg);
  execFileSync(process.execPath, [cli, "icon", source, ...more], { cwd: root });
}

function small(svg, size) {
  draw(svg, "--output", work, "--png", String(size));
  return readFileSync(join(work, `${size}x${size}.png`));
}

/** An .ico is a header, a table with a row for each picture, and the pictures. */
function withPictures(ico, replacements) {
  const pictures = Array.from({ length: ico.readUInt16LE(4) }, (_, n) => {
    const row = Buffer.from(ico.subarray(6 + n * 16, 22 + n * 16));
    const start = row.readUInt32LE(12);
    const png = ico.subarray(start, start + row.readUInt32LE(8));
    return { row, png: replacements[row[0]] ?? png };
  });
  let place = 6 + pictures.length * 16;
  for (const { row, png } of pictures) {
    row.writeUInt32LE(png.length, 8);
    row.writeUInt32LE(place, 12);
    place += png.length;
  }
  return Buffer.concat([
    ico.subarray(0, 6),
    ...pictures.map(({ row }) => row),
    ...pictures.map(({ png }) => png),
  ]);
}

try {
  draw("lerevar.svg", "--output", icons);
  // The app has no build for phones.
  for (const phone of ["android", "ios"])
    rmSync(join(icons, phone), { recursive: true, force: true });

  const at32 = small("lerevar-32.svg", 32);
  writeFileSync(join(icons, "32x32.png"), at32);
  writeFileSync(
    join(icons, "Square30x30Logo.png"),
    small("lerevar-32.svg", 30),
  );
  const ico = join(icons, "icon.ico");
  writeFileSync(
    ico,
    withPictures(readFileSync(ico), {
      16: small("lerevar-16.svg", 16),
      24: small("lerevar-32.svg", 24),
      32: at32,
    }),
  );
} finally {
  rmSync(work, { recursive: true, force: true });
}
