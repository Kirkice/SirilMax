# SPDX-License-Identifier: GPL-3.0-or-later
"""Additional formats and unmodified shipped-workflow fixtures."""

from array import array
import hashlib
import math
from pathlib import Path
import struct
import subprocess
import sys

from parity_inventory import REVISION

FORMATS = ('bmp', 'png', 'tiff', 'jpeg', 'pgm', 'ppm')
JPEG_VARIANTS = {
    'gray': {'subsampling': 0},
    '444': {'subsampling': 0},
    '422': {'subsampling': 1},
    'progressive-420': {'subsampling': 2, 'progressive': True},
}
SER_FORMATS = {'mono8': (0, 8), 'mono16': (0, 16), 'rgb16': (100, 16), 'bgr8': (101, 8)}
SHIPPED = {
    'Mono_Preprocessing': [
        'process/bias_stacked', 'process/pp_flat_00001', 'process/pp_flat_stacked',
        'process/dark_stacked',
        *(f'process/pp_light_{i:05}' for i in range(1, 4)),
        *(f'process/r_pp_light_{i:05}' for i in range(1, 4)),
        'result',
    ],
    'OSC_Preprocessing': ['result'],
    'OSC_Extract_Ha': ['Ha_result'],
    'OSC_Extract_HaOIII': ['Ha_result', 'OIII_result'],
    'OSC_Preprocessing_WithDrizzle': ['result'],
}
# The pinned script writes both final FITS before attempting this load.
SHIPPED_EXPECTED_FAILURE = {'OSC_Extract_HaOIII': (79, 'OIII_result')}


def osc_stages(name):
    """Diagnostic FITS from calibration, extraction and registration."""
    if not name.startswith('OSC_'):
        return []
    prefixes = ['pp_light']
    if name.startswith('OSC_Extract_Ha'):
        prefixes += ['Ha_pp_light', 'r_Ha_pp_light']
        if name.endswith('HaOIII'):
            prefixes += ['OIII_pp_light', 'r_OIII_pp_light']
    else:
        prefixes += ['r_pp_light']
    return ['process/' + basename for basename in
            ['bias_stacked', 'pp_flat_00001', 'pp_flat_stacked', 'dark_stacked']
            + [f'{prefix}_{frame:05}' for prefix in prefixes
               for frame in (range(1, 4) if prefix == 'r_Ha_pp_light' else [1])]]


def format_fixture(path, extension, variant=None):
    from PIL import Image

    width, height = 19, 13
    rgba = bytes((i * 17 + i // width * 23) % 251 for i in range(width * height * 3))
    im = Image.frombytes('RGB', (width, height), rgba)
    filename = f'source.{extension}'
    if extension == 'pgm' or variant == 'gray':
        im = im.convert('L')
    if variant is not None:
        im.save(path / filename, format='JPEG', **JPEG_VARIANTS[variant])
    elif extension in ('pgm', 'ppm'):
        im.save(path / filename, format='PPM')
    else:
        im.save(path / filename)
    (path / 'stack.ssf').write_text(f'requires 0.99.11\nload {filename}\nsave imported.fit\n', encoding='utf-8')


def pic_fixture(path, channels):
    # The raster is signed little-endian, planar, and already in FITS order.
    width, height = 7, 5
    header = bytearray(290)
    struct.pack_into('<I', header, 0, 0x012231fc)
    struct.pack_into('<2H', header, 68, width, height)
    struct.pack_into('<6H', header, 80, 0, 0, width - 1, height - 1, 2, 3)
    struct.pack_into('<H', header, 92, channels)
    header[94:104] = b'2021-09-24'
    header[104:116] = b'23:45:12 UTC'
    pixels = [((i * 3137 + 631) & 65535) - 32768 for i in range(width * height * channels)]
    pixels[:4] = [0, -32768, 32767, -1]
    (path / 'source.pic').write_bytes(header + struct.pack(f'<{len(pixels)}h', *pixels))
    (path / 'stack.ssf').write_text('requires 0.99.11\nload source.pic\nsave imported.fit\n', encoding='utf-8')


CAMERA_SAMPLES = {
    'kodak.kdc': '37e290dbd0053f00e508d02a6b3a2a990432dad1eb74c40a52ca899f0f225ecc',
    'canon.cr2': 'add8183e643d98d5b07479d50bf5591838451d43449fd3399e2f146cf19beb8d',
    'example.heic': 'c6a1e7cba3ff88c6ddc41b4269081dedb76ab6e82e5bb1ffac98154aa1c6da56',
}


def camera_fixture(path, name, source):
    data = (source / name).read_bytes()
    if hashlib.sha256(data).hexdigest() != CAMERA_SAMPLES[name]:
        raise ValueError(f'camera fixture hash mismatch: {name}')
    (path / name).write_bytes(data)
    # The official HEIC sample contains multiple items. The pinned CLI's
    # single-image load enters a GTK dialog; convert is its headless path.
    script = 'convert camera\n' if name.endswith('.heic') else f'load {name}\nsave imported.fit\n'
    (path / 'stack.ssf').write_text('requires 0.99.11\n' + script, encoding='utf-8')


def conversion_fixture(path, write_fit):
    src = path / 'inputs'
    src.mkdir()
    for number in (2, 10):
        write_fit(src / f'capture{number}.fit', [('SIMPLE', 'T'), ('BITPIX', '8'), ('NAXIS', '2'),
                                               ('NAXIS1', '3'), ('NAXIS2', '2')],
                  bytes([number + 33, number + 17, number + 12, number + 55, number + 43, number]))
    (path / 'stack.ssf').write_text(
        'requires 0.99.11\ncd inputs\nconvert bias -start=7 -out=../process\ncd ../process\n'
        'stack bias sum -out=../converted_sum.fit\n', encoding='utf-8')


def ser_fixture(path, variant):
    color, bits = SER_FORMATS[variant]
    width, height, count = 27, 19, 3
    channels = 3 if color >= 100 else 1
    header = b'LUCAM-RECORDER' + struct.pack('<7I', 0, color, 0, width, height, bits, count)
    payload = [12 + (x * 7 + y * 11 + ch * 39 + frame * 21) % 200  # top-down interleaved
               for frame in range(count) for y in range(height) for x in range(width) for ch in range(channels)]
    if bits == 16:
        payload = struct.pack(f'<{len(payload)}H', *(v * 249 for v in payload))
    (path / 'capture.ser').write_bytes(header.ljust(178, b'\0') + bytes(payload))
    (path / 'capture.seq').write_text(f"S 'capture' 0 {count} {count} 0 0 3\nTS\nL {channels}\n" +
                                     ''.join(f'I {i} 1\n' for i in range(count)), encoding='utf-8')
    (path / 'stack.ssf').write_text('requires 0.99.11\nset32bits\nstack capture sum -out=integration.fit\n', encoding='utf-8')


def script_bytes(upstream, name):
    folder = '3rdparty/scripts/en' if name == 'OSC_Preprocessing_WithDrizzle' else 'scripts'
    return subprocess.check_output(['git', 'show', f'{REVISION}:{folder}/{name}.ssf'], cwd=upstream)


DARK_FIXTURES = {
    'mono-u16': (16, False, False, False),
    'mono-f32': (-32, False, False, False),
    'cfa-u16': (16, True, False, False),
    'cfa-equalized': (16, True, False, False),
    'cfa-equalized16': (16, True, True, False),
    'cfa-equalized-other-diagonal': (-32, True, False, False),
    'cfa-forced16': (16, True, True, False),
    'rgb-u16': (16, False, False, True),
    'xtrans-u16': (16, True, False, False),
}


def dark_fixture(path, name, write_fit):
    bitpix, cfa, force, rgb = DARK_FIXTURES[name]
    width, height, channels = 21, 17, 3 if rgb else 1
    area = width * height
    hot = (0, 8 * width + 9, 8 * width + 10, area - 1)
    cold = 6 * width + 6
    cards = [('SIMPLE', 'T'), ('BITPIX', str(bitpix)), ('NAXIS', str(2 if channels == 1 else 3)),
             ('NAXIS1', str(width)), ('NAXIS2', str(height))]
    if rgb:
        cards.append(('NAXIS3', str(channels)))
    if bitpix == 16:
        cards.extend([('BSCALE', '1'), ('BZERO', '32768')])
    if cfa:
        pattern = 'RGGB' if name != 'xtrans-u16' else 'GRGGBGBGBRGRGRGGBGGBGBRGRGRGGBGBGBRGR'
        cards.extend([('BAYERPAT', f"'{pattern}'"), ('ROWORDER', "'BOTTOM-UP'")])
    cards.extend([('PROGRAM', "'Siril'"), ('OBJECT', "'Dark map fixture'"), ('EXPTIME', '12')])

    def image(stem, samples):
        raw = (struct.pack(f'>{len(samples)}h', *(p - 32768 for p in samples)) if bitpix == 16 else
               struct.pack(f'>{len(samples)}f', *(p / 65535 for p in samples)))
        write_fit(path / (stem + '.fit'), cards, raw)

    dark = [1900 + (i * 17 + (i // area) * 37) % 91 for i in range(area * channels)]
    for idx in hot:
        dark[idx] = 40400 + idx % 181
    dark[cold] = 7
    image('master_dark', dark)
    image('master_bias', [700 + (i * 9) % 31 for i in range(area * channels)])
    flat = [35000 + (i * 51) % 7200 for i in range(area * channels)]
    if 'equalized' in name:
        scale = ([1., .7, .72, 1.3] if name.endswith('other-diagonal') else [.7, 1., 1.3, .72])
        flat = [round(pixel * scale[(i % width) % 2 + 2 * ((i // width) % 2)])
                for i, pixel in enumerate(flat)]
    image('master_flat', flat)
    for frame in (1, 2):
        pixels = [10000 + 25 * (i % width) + 31 * (i // width) + frame * 53
                  + ((i % width) % 2 + (i // width) % 2 * 2) * 1931
                  for i in range(area * channels)]
        for idx in hot:
            pixels[idx] = 49600 + idx % 29
        image(f'darklight_{frame:04}', pixels)
    (path / 'darklight_.seq').write_text(f"S 'darklight_' 1 2 2 4 0 3\nL {channels}\nI 1 1\nI 2 1\n",
                                        encoding='utf-8')
    options = '-cfa' if cfa else ''
    if 'equalized' in name:
        options += ' -equalize_cfa'
    mode = 'set16bits' if force else 'set32bits'
    (path / 'stack.ssf').write_text(
        f'requires 0.99.11\n{mode}\n'
        f'preprocess darklight_ -dark=master_dark -bias=master_bias -flat=master_flat {options}\n',
        encoding='utf-8')


def shipped_fixture(path, name, upstream, write_fit):
    # Ha extraction halves both axes before registration. Keep the extracted
    # 16-bit input above the pinned registration routine's whole-MiB threshold.
    width, height = 1536, 1408
    stamps = [(127, 203), (387, 171), (714, 157), (984, 103), (1231, 248),
              (251, 416), (527, 329), (849, 413), (1123, 468), (1369, 381),
              (138, 638), (382, 718), (659, 551), (994, 626), (1264, 730),
              (276, 889), (515, 936), (733, 812), (928, 1006), (1201, 1003),
              (159, 1149), (468, 1257), (789, 1172), (1095, 1275), (1366, 1155)]
    cfa = name != 'Mono_Preprocessing'
    for directory, level in [('biases', 550), ('flats', 28500), ('darks', 1150), ('lights', 3400)]:
        sub = path / directory
        sub.mkdir()
        for idx in range(3):
            rows = []
            for y in range(31):
                rows.append(array('H', (
                    level + (x * 11 + y * 19 + idx * (x % 7 + 3)) % (503 if directory == 'flats' else 45)
                    + (x // 8 if directory == 'lights' else 0)
                    + ((x % 2 + y % 2) * 120 if cfa and directory == 'flats' else 0)
                    for x in range(width)
                )))
            pixels = array('H')
            for y in range(height):
                pixels.extend(rows[y % 31])
            if directory == 'lights':
                for i, (cx, cy) in enumerate(stamps):
                    cx += 4 * idx
                    cy += 2 * idx
                    for y in range(cy - 13, cy + 14):
                        for x in range(cx - 13, cx + 14):
                            r2 = (x - cx) ** 2 + (y - cy) ** 2
                            pixels[y * width + x] += round((43000 - i * 830) * math.exp(-r2 / (14 + i % 5)))
            cards = [('SIMPLE', 'T'), ('BITPIX', '16'), ('NAXIS', '2'), ('NAXIS1', str(width)),
                     ('NAXIS2', str(height)), ('BSCALE', '1'), ('BZERO', '32768'),
                     ('OBJECT', "'Synthetic script field'"), ('EXPTIME', '10'),
                     ('DATE-OBS', f"'2021-09-24T00:0{idx}:00'"), ('PROGRAM', "'Siril'")]
            if cfa:
                cards.extend([('BAYERPAT', "'RGGB'"), ('ROWORDER', "'BOTTOM-UP'")])
            # FITS uses signed words plus BZERO; flip the high bit for storage.
            raw = bytearray(pixels.tobytes())
            high = 1 if sys.byteorder == 'little' else 0
            raw[high::2] = raw[high::2].translate(bytes(i ^ 128 for i in range(256)))
            if sys.byteorder == 'little':
                raw[0::2], raw[1::2] = raw[1::2], raw[0::2]
            write_fit(sub / f'frame_{idx + 1}.fit', cards, bytes(raw))
    (path / 'stack.ssf').write_bytes(script_bytes(upstream, name))
