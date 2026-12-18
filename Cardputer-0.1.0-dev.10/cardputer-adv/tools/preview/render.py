#!/usr/bin/env python3
"""Captures del GuaitaMesh del Cardputer ADV: PBM de l'emulador → PNG amb
els colors de la pantalla (paper i tinta) i un marc fosc.

Ús: python3 cardputer-adv/tools/preview/render.py SORTIDA
"""
import pathlib, subprocess, sys
from PIL import Image, ImageDraw, ImageOps

out = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else "captures").resolve()
out.mkdir(parents=True, exist_ok=True)
here = pathlib.Path(__file__).resolve().parent
host = next(line.split()[1] for line in subprocess.run(["rustc", "-vV"], capture_output=True, text=True,
            check=True).stdout.splitlines() if line.startswith("host:"))
subprocess.run(["cargo", "run", "--quiet", "--target", host, "--", str(out)], cwd=here, check=True)
for pbm in sorted(out.glob("*.pbm")):
    screen = Image.open(pbm).convert("L")
    screen = screen.resize((screen.width * 3, screen.height * 3), Image.NEAREST)
    paper = Image.new("RGB", screen.size, (232, 230, 222))
    ink = Image.new("RGB", screen.size, (30, 32, 38))
    panel = Image.composite(paper, ink, screen)
    framed = ImageOps.expand(panel, border=18, fill=(28, 30, 34))
    framed = ImageOps.expand(framed, border=4, fill=(70, 74, 82))
    framed.save(pbm.with_suffix(".png"))
    pbm.unlink()
    print(pbm.with_suffix(".png").name)
