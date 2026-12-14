"""Check the layout and integrity of the diagnostic ESP32-S3 images."""
import hashlib
import pathlib
import struct
import subprocess
import sys


def require(condition, description):
    if not condition:
        raise ValueError(description)


def verify(full, esptool):
    prefix = full.name.removesuffix("_full.bin")
    boot = full.with_name(prefix + "_bootloader.bin")
    partitions = full.with_name(prefix + "_particions.bin").read_bytes()
    app = full.with_name(prefix + "_app.bin")
    image = full.read_bytes()

    require(image[:boot.stat().st_size] == boot.read_bytes(), "Bootloader diferent a 0x0")
    require(image[0x8000:0x8000 + len(partitions)] == partitions, "Taula diferent a 0x8000")
    require(image[0x10000:] == app.read_bytes(), "Aplicació diferent a 0x10000")
    for component in (boot, app):
        data = component.read_bytes()
        chip = struct.unpack_from("<H", data, 12)[0]
        require(data[0] == 0xE9 and data[2] == 2 and data[3] >> 4 == 2 and chip == 9,
                f"Encapçalament inesperat: {component.name}")
        info = subprocess.check_output([esptool, "--chip", "esp32s3", "image-info", component], text=True)
        require(info.count("(valid)") >= 2 and "(invalid)" not in info,
                f"Checksum o resum incorrecte: {component.name}")

    entries = []
    for position in range(0, len(partitions), 32):
        row = partitions[position:position + 32]
        if row[:2] == b"\xeb\xeb":
            require(hashlib.md5(partitions[:position]).digest() == row[16:], "MD5 de la taula incorrecte")
            break
        magic, kind, subtype, offset, size, _, flags = struct.unpack("<HBBII16sI", row)
        require(magic == 0x50AA and flags == 0 and offset + size <= 4 * 1024**2,
                f"Partició invàlida a l'índex {position // 32}")
        entries.append((kind, subtype, offset, size))
    else:
        raise ValueError("La taula no té MD5")
    p9 = [(1, 2, 0x9000, 0x5000), (1, 1, 0xF000, 0x1000), (0, 0, 0x10000, 0x130000)]
    # v2: nvs i phy_init al mateix lloc (es conserva la configuració), app més gran,
    # dades (bústia) i coredump.
    v2 = [(1, 2, 0x9000, 0x5000), (1, 1, 0xF000, 0x1000), (0, 0, 0x10000, 0x1F0000),
          (1, 0x40, 0x200000, 0x1F0000), (1, 3, 0x3F0000, 0x10000)]
    require(entries in (p9, v2), "Mapa de particions inesperat")
    app_size = entries[2][3]
    require(app.stat().st_size <= app_size, "L'aplicació supera la seva partició")
    print(f"{prefix}: disposició, integritat i capacitat verificades")


if __name__ == "__main__":
    directory = pathlib.Path(sys.argv[1])
    images = sorted(directory.glob("GuaitaMesh_ThinkNodeM5_*_full.bin"))
    require(images, "Cap imatge combinada al directori")
    for image_path in images:
        verify(image_path, sys.argv[2] if len(sys.argv) > 2 else "esptool")
