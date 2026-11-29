"""Checks a Windows .exe carries every image of an .ico (#178).

    python exe-has-icon.py <exe> <ico>

A resource compiler copies each image of the .ico into the .exe as it is,
so finding them all means the icon went in.
"""

import struct
import sys

exe_path, ico_path = sys.argv[1], sys.argv[2]
with open(exe_path, "rb") as f:
    exe = f.read()
with open(ico_path, "rb") as f:
    ico = f.read()

_, kind, count = struct.unpack_from("<HHH", ico, 0)
if kind != 1 or count == 0:
    sys.exit(f"{ico_path} is not an icon")
for i in range(count):
    size, offset = struct.unpack_from("<II", ico, 6 + 16 * i + 8)
    if ico[offset : offset + size] not in exe:
        sys.exit(f"{exe_path} lacks image {i + 1} of {count} of {ico_path}")
print(f"{exe_path} carries all {count} images of its icon")
