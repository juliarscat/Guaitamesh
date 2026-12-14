#!/usr/bin/env python3
"""Genera src/bin/thinknode_m5_graphics/fonts.rs a partir de les fonts X11
misc-fixed (domini públic: «Public domain terminal emulator font. Share and
enjoy.»). Inclou els caràcters 0x20–0xFF (ASCII i Latin-1: à, ç, é, ·, ï, ü…).

Ús: python3 tools/font-gen/gen.py /usr/share/fonts/X11/misc > src/bin/thinknode_m5_graphics/fonts.rs
"""
import gzip, io, sys, pathlib
from PIL import PcfFontFile, Image

base = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else "/usr/share/fonts/X11/misc")
FONTS = [("SMALL", "6x10-ISO8859-1.pcf.gz"), ("MEDIUM", "7x13-ISO8859-1.pcf.gz"), ("LARGE", "8x13B-ISO8859-1.pcf.gz")]

print("//! Tipus de lletra generats per `tools/font-gen/gen.py` a partir de les fonts")
print("//! X11 misc-fixed (domini públic). No editar a mà.")
print("//! Cada glif: una fila per byte, el bit 7 és la columna esquerra. Caràcters 0x20–0xFF.")
print()
print("pub struct Font { pub width: usize, pub height: usize, pub glyphs: &'static [u8] }")
print()
print("impl Font {")
print("    /// Files del glif d'un caràcter (Latin-1). Els que no hi són es mostren com a '?'.")
print("    pub fn glyph(&self, c: char) -> &'static [u8] {")
print("        let code = c as u32;")
print("        let code = if (0x20..=0xff).contains(&code) && code != 0x7f { code } else { u32::from(b'?') };")
print("        let start = (code as usize - 0x20) * self.height;")
print("        &self.glyphs[start..start + self.height]")
print("    }")
print("}")
for name, file in FONTS:
    with gzip.open(base / file) as handle:
        font = PcfFontFile.PcfFontFile(io.BytesIO(handle.read()))
    font.compile()
    rows_all = []
    width = height = None
    for code in range(0x20, 0x100):
        glyph = font.glyph[code]
        if glyph is None:
            glyph = font.glyph[ord("?")]
        (dx, dy), (x0, y0, x1, y1), (bx0, by0, bx1, by1), image = glyph
        if width is None:
            width = dx
            # Alçada de la cel·la: ascent + descent de la font.
            height = font.info.get("FONT_ASCENT", 0) + font.info.get("FONT_DESCENT", 0) if hasattr(font, "info") else None
        rows_all.append((glyph, code))
    # Alçada a partir de les mètriques de tots els glifs.
    ascent = max(-g[1][1] for g, _ in rows_all)
    descent = max(g[1][3] for g, _ in rows_all)
    height = ascent + descent
    data = []
    for (dx, dy), (x0, y0, x1, y1), _, image in (g for g, _ in rows_all):
        cell = Image.new("1", (8, height), 0)
        if image is not None and image.size[0] and image.size[1]:
            cell.paste(image, (x0, ascent + y0))
        for row in range(height):
            byte = 0
            for col in range(8):
                if cell.getpixel((col, row)):
                    byte |= 0x80 >> col
            data.append(byte)
    print()
    print(f"pub static {name}: Font = Font {{ width: {width}, height: {height}, glyphs: &[")
    for index in range(0, len(data), 16):
        print("    " + ", ".join(f"0x{b:02x}" for b in data[index:index + 16]) + ",")
    print("]};")
