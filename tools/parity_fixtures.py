# SPDX-License-Identifier: GPL-3.0-or-later
"""Additional formats and unmodified shipped-workflow fixtures."""

from array import array
import hashlib
import math
from pathlib import Path
import random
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


def _stats_plane(width, height, rng, scale, zero_ratio=0.0):
    values = []
    for y in range(height):
        for x in range(width):
            if zero_ratio and rng.random() < zero_ratio:
                values.append(0.0)
                continue
            v = 1000.0 + 40.0 * rng.gauss(0, 1) + 0.8 * x
            if (x - width // 2) ** 2 + (y - height // 2) ** 2 < 49:
                v += 40000.0
            values.append(max(0.0, v * scale))
    return values


def _stats_cards(bitpix, width, height, channels):
    cards = [('SIMPLE', 'T'), ('BITPIX', str(bitpix)), ('NAXIS', '3' if channels > 1 else '2'),
             ('NAXIS1', str(width)), ('NAXIS2', str(height))]
    if channels > 1:
        cards.append(('NAXIS3', str(channels)))
    if bitpix == 16:
        cards.extend([('BSCALE', '1'), ('BZERO', '32768')])
    return cards


def _stats_pixels(bitpix, values):
    if bitpix == 16:
        return struct.pack(f'>{len(values)}h', *[int(v) - 32768 for v in values])
    if bitpix == 8:
        return struct.pack(f'>{len(values)}B', *[int(v) for v in values])
    return struct.pack(f'>{len(values)}f', *values)


def stats_fixture(path, write_fit):
    """Images the `stat` command family reports on, plus its scripts."""
    rng = random.Random(20240607)
    width, height = 61, 47
    for name, bitpix, channels, scale, zero in (
            ('mono16', 16, 1, 1.0, 0.02),
            ('rgb16', 16, 3, 1.0, 0.0),
            ('float32', -32, 1, 1.0 / 65535.0, 0.0),
            ('byte8', 8, 1, 1.0 / 257.0, 0.0)):
        planes = [_stats_plane(width, height, rng, scale + (0.1 * channel if channels > 1 else 0.0),
                               zero_ratio=zero)
                  for channel in range(channels)]
        values = [min(255.0, v) if bitpix == 8 else v for plane in planes for v in plane]
        write_fit(path / f'{name}.fit', _stats_cards(bitpix, width, height, channels),
                  _stats_pixels(bitpix, values))
    # `histo` aborts the reference on `byte8`, so that case has its own script.
    script = '\n'.join([
        'requires 0.99.11', 'load mono16.fit', 'stat', 'bg', 'entropy', 'histo 0', 'cdg',
        'load rgb16.fit', 'stat', 'bg', 'entropy', 'histo 1', 'histo 2',
        'load float32.fit', 'stat', 'bg', 'bgnoise', 'entropy', 'histo 0', 'cdg',
        'load byte8.fit', 'stat', 'bg', 'entropy', 'cdg'])
    (path / 'stack.ssf').write_text(script + '\n', encoding='utf-8')
    (path / 'byte8.ssf').write_text(
        'requires 0.99.11' + '\n' + 'load byte8.fit' + '\n' + 'histo 0' + '\n', encoding='utf-8')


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


CFA_CASES = (
    # name, bitpix, width, height, extra cards
    ('rggb', 16, 16, 12, [('BAYERPAT', "'RGGB'")]),
    ('bggr', 16, 16, 12, [('BAYERPAT', "'BGGR'")]),
    ('grbg', 16, 16, 12, [('BAYERPAT', "'GRBG'")]),
    ('gbrg', 16, 16, 12, [('BAYERPAT', "'GBRG'")]),
    ('bottomup', 16, 16, 12, [('BAYERPAT', "'RGGB'"), ('ROWORDER', "'BOTTOM-UP'")]),
    ('topdown', 16, 16, 12, [('BAYERPAT', "'RGGB'"), ('ROWORDER', "'TOP-DOWN'")]),
    ('offsetx', 16, 16, 12, [('BAYERPAT', "'RGGB'"), ('XBAYROFF', '1')]),
    ('offsety', 16, 16, 12, [('BAYERPAT', "'RGGB'"), ('YBAYROFF', '1')]),
    ('offsetxy', 16, 16, 12, [('BAYERPAT', "'BGGR'"), ('XBAYROFF', '1'), ('YBAYROFF', '1')]),
    ('nopattern', 16, 16, 12, []),
    ('odd', 16, 17, 11, [('BAYERPAT', "'GBRG'")]),
    ('small', 16, 3, 3, [('BAYERPAT', "'RGGB'")]),
    ('float', -32, 16, 12, [('BAYERPAT', "'GRBG'")]),
    ('shortfloat', -32, 9, 7, [('BAYERPAT', "'RGGB'")]),
)

CFA_COMMANDS = ('split_cfa', 'extract_Green', 'extract_Ha', 'extract_HaOIII')


def cfa_fixture(path, write_fit):
    """CFA acquisitions used by `split_cfa` and the `extract_*`/`grey_flat` set.

    Every case has its own source stem so all outputs of one script run stay
    distinguishable; the two greens are deliberately unbalanced so `grey_flat`
    produces coefficients other than one.
    """
    rng = random.Random(20240611)
    lines = ['requires 0.99.11']
    for name, bitpix, width, height, extra in CFA_CASES:
        scale = 1.0 / 65535.0 if bitpix < 0 else 1.0
        values = []
        for y in range(height):
            for x in range(width):
                v = 4000 + (x * 37 + y * 91) % 900 + rng.randrange(0, 9)
                if (x % 2, y % 2) == (1, 0):
                    v = v * 1.08
                values.append(max(0.0, min(65535.0, v)) * scale)
        cards = [('SIMPLE', 'T'), ('BITPIX', str(bitpix)), ('NAXIS', '2'),
                 ('NAXIS1', str(width)), ('NAXIS2', str(height)),
                 ('XPIXSZ', '2.9'), ('YPIXSZ', '2.9'), ('XBINNING', '1'),
                 ('YBINNING', '1'), ('FILTER', "'Ha'"), ('OBJECT', "'CFA parity grid'")]
        if bitpix == 16:
            cards.extend([('BSCALE', '1'), ('BZERO', '32768')])
        cards.extend(extra)
        write_fit(path / f'{name}.fit', cards, _stats_pixels(bitpix, values))
        lines.extend([f'load {name}.fit', *CFA_COMMANDS, 'grey_flat', f'save grey_{name}'])
    (path / 'stack.ssf').write_text('\n'.join(lines) + '\n', encoding='utf-8')


SEQCFA_CASES = (
    # name, bitpix, width, height, extra cards
    ('uint16', 16, 18, 14, [('BAYERPAT', "'RGGB'")]),
    ('float32', -32, 17, 13, [('BAYERPAT', "'GRBG'")]),
)

SEQCFA_COMMANDS = ('seqsplit_cfa', 'seqextract_Green', 'seqextract_Ha', 'seqextract_HaOIII')


def seqcfa_fixture(path, write_fit):
    """CFA sequences for `seqsplit_cfa` and the `seqextract_*` command family.

    The products are named after the *source* frame numbers for the extraction
    commands and after the output index for `seqsplit_cfa`, so both frames of
    every case are included and the two numbering schemes are exercised at once.
    """
    rng = random.Random(20240702)
    lines = ['requires 0.99.11']
    for name, bitpix, width, height, extra in SEQCFA_CASES:
        scale = 1.0 / 65535.0 if bitpix < 0 else 1.0
        for frame in (1, 2):
            values = []
            for y in range(height):
                for x in range(width):
                    v = 5000 + (x * 53 + y * 137 + frame * 29) % 1200 + rng.randrange(0, 7)
                    if (x % 2, y % 2) == (0, 1):
                        v = v * 1.05
                    values.append(max(0.0, min(65535.0, v)) * scale)
            cards = [('SIMPLE', 'T'), ('BITPIX', str(bitpix)), ('NAXIS', '2'),
                     ('NAXIS1', str(width)), ('NAXIS2', str(height)),
                     ('XPIXSZ', '3.8'), ('YPIXSZ', '3.8'), ('XBINNING', '1'),
                     ('YBINNING', '1'), ('OBJECT', f"'CFA sequence {name}'")]
            if bitpix == 16:
                cards.extend([('BSCALE', '1'), ('BZERO', '32768')])
            cards.extend(extra)
            write_fit(path / f'{name}_cfa_{frame:05}.fit', cards, _stats_pixels(bitpix, values))
        (path / f'{name}_cfa_.seq').write_text(
            f"S '{name}_cfa_' 1 2 2 5 0 3\nL 1\nI 1 1\nI 2 1\n", encoding='utf-8')
        lines.extend([
            f'seqsplit_cfa {name}_cfa_',
            f'seqextract_Green {name}_cfa_ -prefix=G_{name}_',
            f'seqextract_Ha {name}_cfa_ -prefix=H_{name}_',
            f'seqextract_HaOIII {name}_cfa_',
        ])
    (path / 'stack.ssf').write_text('\n'.join(lines) + '\n', encoding='utf-8')


def seqcfa_error_fixture(path, write_fit):
    """A three-layer sequence: the CFA commands must refuse it."""
    width, height = 6, 5
    planes = [[(x * 31 + y * 17 + channel * 101) % 4096 for y in range(height) for x in range(width)]
              for channel in range(3)]
    cards = [('SIMPLE', 'T'), ('BITPIX', '16'), ('NAXIS', '3'), ('NAXIS1', str(width)),
             ('NAXIS2', str(height)), ('BSCALE', '1'), ('BZERO', '32768')]
    cards.insert(5, ('NAXIS3', '3'))
    for frame in (1, 2):
        pixels = struct.pack(f'>{len(planes[0]) * 3}h',
                             *[v + frame - 32768 for plane in planes for v in plane])
        write_fit(path / f'rgb_cfa_{frame:05}.fit', cards, pixels)
    (path / 'rgb_cfa_.seq').write_text(
        "S 'rgb_cfa_' 1 2 2 5 0 3\nL 3\nI 1 1\nI 2 1\n", encoding='utf-8')
    (path / 'stack.ssf').write_text(
        'requires 0.99.11\nseqsplit_cfa rgb_cfa_\n', encoding='utf-8')


SAVE_COMMANDS = ('savebmp', 'savepng', 'savejpg', 'savetif', 'savetif8', 'savetif32', 'savepnm')


def save_fixture(path, write_fit):
    """Sources with a padded BMP row, RGB planes and every source BITPIX."""
    width, height = 13, 9
    count = width * height
    rnd = random.Random(20240618)
    base = [rnd.randrange(0, 65536) for _ in range(count)]
    script = ['requires 0.99.11']
    sources = {
        # 16-bit mono: an odd width makes the BMP row padding non-zero.
        'mono16': ('16', 1, [v for v in base]),
        'rgb16': ('16', 3, [v for v in base] + [(v * 7 + 2101) % 65536 for v in base]
                  + [(v * 13 + 40009) % 65536 for v in base]),
        'float32': ('-32', 3, [v / 65535 for v in base]
                    + [((v * 7 + 2101) % 65536) / 65535 for v in base]
                    + [((v * 13 + 40009) % 65536) / 65535 for v in base]),
        # 8-bit mono: BITPIX 8 keeps the byte rescale rules at 1.0.
        'byte8': ('8', 1, [v % 256 for v in base]),
    }
    for name, (bitpix, channels, values) in sources.items():
        cards = [('SIMPLE', 'T'), ('BITPIX', bitpix), ('NAXIS', '3' if channels == 3 else '2'),
                 ('NAXIS1', str(width)), ('NAXIS2', str(height)),
                 ('OBJECT', f"'save fixture {name}'"), ('EXPTIME', '1.5')]
        if channels == 3:
            # NAXIS3 follows NAXIS2 in a FITS data description.
            cards.insert(5, ('NAXIS3', '3'))
        if bitpix == '16':
            cards += [('BSCALE', '1'), ('BZERO', '32768')]
            pixels = struct.pack(f'>{len(values)}h', *(v - 32768 for v in values))
        elif bitpix == '8':
            pixels = bytes(values)
        else:
            pixels = struct.pack(f'>{len(values)}f', *values)
        write_fit(path / f'{name}.fit', cards, pixels)
        script.append(f'load {name}.fit')
        for command in SAVE_COMMANDS:
            suffix = ' 87' if command == 'savejpg' else ''
            script.append(f'{command} {name}_{command}{suffix}')
    (path / 'stack.ssf').write_text('\n'.join(script) + '\n', encoding='utf-8')


WAVELET_CASES = (
    # name, bitpix, channels
    ('mono16', 16, 1),
    ('rgb16', 16, 3),
    ('float32', -32, 3),
)


def wavelet_fixture(path, write_fit):
    """Sources for `wavelet`, `extract` and `wrecons`.

    Every case gets its own subdirectory because `extract` always writes
    `layerNN.fit` into the current directory.  The size is large enough for
    three plans (`maxplan = log2(min(rx, ry)) - 2`) and odd both ways so the
    edge clamping of the à-trous smoothing is exercised on every border.
    """
    width, height = 64, 48

    def plane(channel, seed):
        return [(x * (13 + 6 * channel) + y * (7 + 2 * channel) + seed) % 4000 + 300
                for y in range(height) for x in range(width)]

    for name, bitpix, channels in WAVELET_CASES:
        values = [value for channel in range(channels) for value in plane(channel, 0)]
        if bitpix < 0:
            values = [value / 5000.0 for value in values]
        cards = [('SIMPLE', 'T'), ('BITPIX', str(bitpix)),
                 ('NAXIS', '3' if channels > 1 else '2'),
                 ('NAXIS1', str(width)), ('NAXIS2', str(height)),
                 ('OBJECT', f"'wavelet fixture {name}'"), ('EXPTIME', '2.5')]
        if channels > 1:
            cards.insert(5, ('NAXIS3', '3'))
        if bitpix == 16:
            cards += [('BSCALE', '1'), ('BZERO', '32768')]
            pixels = struct.pack(f'>{len(values)}h', *(value - 32768 for value in values))
        else:
            pixels = struct.pack(f'>{len(values)}f', *values)
        write_fit(path / f'{name}.fit', cards, pixels)
        (path / name).mkdir()

    script = [
        'requires 0.99.11',
        # B3-spline transform with a reconstruction that adds every plane back.
        'load mono16.fit', 'wavelet 3 2', 'wrecons 1 1 1', 'save wr_bs_mono16',
        # Linear transform, then a weighted reconstruction.
        'wavelet 3 1', 'wrecons 0.5 1.5 2 0.25', 'save wr_lin_mono16',
        'load rgb16.fit', 'wavelet 3 2', 'save w_bs_rgb16', 'wrecons 2 1 0.5 0.25',
        'save wr_bs_rgb16', 'wavelet 2 1', 'save w_lin_rgb16',
        'load float32.fit', 'wavelet 3 2', 'save w_bs_float32', 'wrecons 1 1 1',
        'save wr_bs_float32',
    ]
    for name, plans in (('mono16', 3), ('rgb16', 2), ('float32', 2)):
        script += [f'cd {name}', f'load ../{name}.fit', f'extract {plans}', 'cd ..']
    (path / 'stack.ssf').write_text('\n'.join(script) + '\n', encoding='utf-8')


SATU_CASES = (
    # name, bitpix, channels
    ('satu-mono16', 16, 1),
    ('satu-rgb16', 16, 3),
    ('satu-float32', -32, 3),
)


def satu_fixture(path, write_fit):
    """Sources for `satu`, the HSL saturation filter.

    The hues are spread over the whole wheel so the `h_min`/`h_max` window and
    the `h_min > h_max` red case both matter, and every case has pixels both
    above and below the `median + sigma` background level.
    """
    width, height = 23, 17
    for name, bitpix, channels in SATU_CASES:
        rng = random.Random(20240711 + channels)
        values = []
        for channel in range(channels):
            for index in range(width * height):
                # Three bands of lightness and a rotating hue mix.
                base = (index * (37 + 11 * channel) + 4000 * channel) % 65536
                value = base // 5 + rng.randrange(0, 9000)
                values.append(min(value, 65535))
        if bitpix < 0:
            values = [value / 65535.0 for value in values]
        cards = [('SIMPLE', 'T'), ('BITPIX', str(bitpix)),
                 ('NAXIS', '3' if channels > 1 else '2'),
                 ('NAXIS1', str(width)), ('NAXIS2', str(height)),
                 ('OBJECT', f"'satu fixture {name}'")]
        if channels > 1:
            cards.insert(5, ('NAXIS3', '3'))
        if bitpix == 16:
            cards += [('BSCALE', '1'), ('BZERO', '32768')]
            pixels = struct.pack(f'>{len(values)}h', *(value - 32768 for value in values))
        else:
            pixels = struct.pack(f'>{len(values)}f', *values)
        write_fit(path / f'{name}.fit', cards, pixels)

    script = ['requires 0.99.11']
    for name, _, _ in SATU_CASES:
        stem = name.replace('-', '_')
        for coeff, tag in ((0.8, 'p80'), (-0.6, 'm60'), (2.5, 'p250')):
            script += [f'load {name}.fit', f'satu {coeff}', f'save {stem}_{tag}']
    (path / 'stack.ssf').write_text('\n'.join(script) + '\n', encoding='utf-8')


GAUSS_CASES = (
    # name, bitpix, channels
    ('gauss-mono16', 16, 1),
    ('gauss-rgb16', 16, 3),
    ('gauss-float32', -32, 3),
)

GAUSS_COMMANDS = (
    ('g10', 'gauss 1.0'),
    ('g08', 'gauss 0.8'),
    ('g25', 'gauss 2.5'),
    ('u105', 'unsharp 1.0 0.5'),
    ('u2m', 'unsharp 2.0 -0.7'),
    ('u3', 'unsharp 3.0 1.2'),
)


def gauss_fixture(path, write_fit):
    """Sources for `gauss`/`unsharp`.

    The frames mix an impulse, flat plateaus and noise so that both the kernel
    taps and the reflect-101 borders matter, and the sizes are wide enough for
    every kernel of the fixture (up to 25 taps on `gauss 3.0`/`unsharp 3.0`).
    """
    width, height = 41, 27
    for name, bitpix, channels in GAUSS_CASES:
        rng = random.Random(20240817 + channels + (0 if bitpix > 0 else 7))
        values = []
        for channel in range(channels):
            for y in range(height):
                for x in range(width):
                    if (x, y) == (width // 2, height // 2):
                        value = 65535
                    elif 8 <= x < 14 and 6 <= y < 10:
                        value = 42000 + 1000 * channel
                    elif x < 4 or y < 3:
                        value = 300 + 40 * channel
                    else:
                        value = rng.randrange(0, 65536)
                    values.append(value)
        if bitpix < 0:
            values = [value / 65535.0 for value in values]
        cards = [('SIMPLE', 'T'), ('BITPIX', str(bitpix)),
                 ('NAXIS', '3' if channels > 1 else '2'),
                 ('NAXIS1', str(width)), ('NAXIS2', str(height)),
                 ('OBJECT', f"'gauss fixture {name}'")]
        if channels > 1:
            cards.insert(5, ('NAXIS3', '3'))
        if bitpix == 16:
            cards += [('BSCALE', '1'), ('BZERO', '32768')]
            pixels = struct.pack(f'>{len(values)}h', *(value - 32768 for value in values))
        else:
            pixels = struct.pack(f'>{len(values)}f', *values)
        write_fit(path / f'{name}.fit', cards, pixels)

    script = ['requires 0.99.11']
    for name, _, _ in GAUSS_CASES:
        stem = name.replace('-', '_')
        for tag, command in GAUSS_COMMANDS:
            script += [f'load {name}.fit', command, f'save {stem}_{tag}']
    (path / 'stack.ssf').write_text('\n'.join(script) + '\n', encoding='utf-8')


def cosmetic_fixture(path, bitpix, mode, write_fit):
    """Native list and automatic cosmetic correction, including sparse selection."""
    width = height = 40
    channels = 3 if mode == "rgb" else 1
    values = []
    for layer in range(channels):
        plane = [3000 + layer * 2500 + (x * 17 + y * 23) % 101
                 + (1000 * ((x % 2) + 2 * (y % 2)) if mode == "cfa" else 0)
                 for y in range(height) for x in range(width)]
        plane[20 * width + 20] = 60000
        plane[17 * width + 23] = 10
        values.extend(plane)
    cards = [("SIMPLE", "T"), ("BITPIX", str(bitpix)),
             ("NAXIS", "3" if channels == 3 else "2"),
             ("NAXIS1", str(width)), ("NAXIS2", str(height)), ("PROGRAM", "'Siril'")]
    if channels == 3:
        cards.insert(5, ("NAXIS3", "3"))
    if mode == "cfa":
        cards.append(("BAYERPAT", "'RGGB'"))
    if bitpix < 0:
        pixels = struct.pack(f">{len(values)}f", *(v / 65535 for v in values))
    else:
        cards.extend([("BSCALE", "1"), ("BZERO", "32768")])
        pixels = struct.pack(f">{len(values)}h", *(v - 32768 for v in values))
    write_fit(path / "source.fit", cards, pixels)
    for index in (1, 2, 3):
        write_fit(path / f"light_{index:04}.fit", cards, pixels)
    (path / "light_.seq").write_text(
        "S 'light_' 1 3 2 4 0 3\nL " + str(channels) + "\nI 1 1\nI 2 0\nI 3 1\n",
        encoding="ascii")
    (path / "defects.lst").write_text("P 20 19 H\nP 23 22 C\n", encoding="ascii")
    suffix = "_cfa" if mode == "cfa" else ""
    script = ["requires 0.99.11", "load source.fit"]
    products = ["listed", "automatic", "cosme_light_0001", "cosme_light_0003",
                "cc_light_0001", "cc_light_0003"]
    if mode == "mono":
        script += ["find_hot detected 3 3"]
        products.append("detected.lst")
    script += [f"cosme{suffix} defects", "save listed", "load source.fit",
               f"find_cosme{suffix} 3 3", "save automatic",
               f"seqcosme{suffix} light_ defects", f"seqfind_cosme{suffix} light_ 3 3"]
    (path / "stack.ssf").write_text("\n".join(script) + "\n", encoding="ascii")
    return products


def sequence_commands_fixture(path, bitpix, write_fit):
    """Exercise real links, ordered merge and directory-wide max stacking."""
    for number, name in enumerate(("a_1", "a_2", "b_1", "b_2"), 1):
        values = [number * 1000 + x * 7 + y * 11 for y in range(8) for x in range(8)]
        cards = [("SIMPLE", "T"), ("BITPIX", str(bitpix)), ("NAXIS", "2"),
                 ("NAXIS1", "8"), ("NAXIS2", "8"), ("PROGRAM", "'Siril'")]
        if bitpix < 0:
            pixels = struct.pack(">64f", *(v / 65535 for v in values))
        else:
            cards.extend([("BSCALE", "1"), ("BZERO", "32768")])
            pixels = struct.pack(">64h", *(v - 32768 for v in values))
        write_fit(path / (name + ".fit"), cards, pixels)
    for name, selection in (("a_", 0), ("b_", 1)):
        (path / (name + ".seq")).write_text(
            f"S '{name}' 1 2 {1 + selection} 0 -1 3\nL 1\nI 1 1\nI 2 {selection}\n",
            encoding="ascii")
    (path / "stack.ssf").write_text(
        "requires 0.99.11\nlink copied -out=linked\nmerge a_ b_ joined\n"
        "load joined_00001.fit\nsave first\nload joined_00002.fit\nsave middle\n"
        "load joined_00004.fit\nsave last\nload linked/copied_00001.fit\nsave linked_first\n"
        "stackall max\n", encoding="ascii")


ADVANCED_COMMANDS = {
    'clahe': {'grid1': 'clahe 0.5 1', 'grid4': 'clahe 2 4',
              'grid7': 'clahe 40 7', 'grid9': 'clahe 2 9'},
    'rl': {'sigma04': 'rl 0.4 0 1', 'sigma08': 'rl 0.8 0 3',
           'sigma115': 'rl 1.15 0 3', 'sigma12': 'rl 1.2 0 3',
           'sigma2': 'rl 2 0 3', 'corner_minus': 'rl 1 -0.5 3',
           'corner_plus': 'rl 1 0.5 3', 'iterations8': 'rl 1 0 8'},
    'rgradient': {'inward': 'rgradient 35.25 31.75 1.5 0',
                  'angular': 'rgradient 35.25 31.75 0 15',
                  'combined': 'rgradient 35.25 31.75 0.75 -30',
                  'outside': 'rgradient 10000 31.75 1 15'},
}


def advanced_filter_fixture(path, family, bitpix, rgb, width, height, write_fit):
    channels = 3 if rgb else 1
    values = []
    for channel in range(channels):
        for y in range(height):
            for x in range(width):
                value = 0.08 + 0.045 * x / width + 0.04 * y / height
                value += 0.015 * math.sin(0.29 * x + 0.17 * y)
                value += ((x * 17 + y * 29) % 31) * 0.00015
                for xx, yy, peak, variance in [(width * .25, height * .35, .65, 4),
                                               (width * .68, height * .60, .4, 13),
                                               (width * .48, height * .25, .2, 20)]:
                    value += peak * math.exp(-((x - xx) ** 2 + (y - yy) ** 2) / (2 * variance))
                value = min(.99, value * (1 + .12 * channel))
                values.append(value if bitpix < 0 else round(value * (255 if bitpix == 8 else 65535)))
    cards = _stats_cards(bitpix, width, height, channels)
    cards += [('OBJECT', "'Advanced filter fixture'"), ('EXPTIME', '17'),
              ('DATE-OBS', "'2021-09-24T00:00:00.000'"), ('PROGRAM', "'Siril'")]
    write_fit(path / 'source.fit', cards, _stats_pixels(bitpix, values))
    script = ['requires 0.99.11']
    for name, command in ADVANCED_COMMANDS[family].items():
        script += ['load source.fit', command, 'save ' + name]
    (path / 'stack.ssf').write_text('\n'.join(script) + '\n', encoding='ascii')


def fft_fixture(path, bitpix, rgb, width, height, variant, write_fit):
    channels = 3 if rgb else 1
    values = []
    for channel in range(channels):
        for y in range(height):
            for x in range(width):
                value = (0 if variant == 'zero' else .25 if variant == 'constant' else
                         .15 + .07 * math.sin(x * 2 * math.pi / width)
                         + .03 * math.cos(y * 4 * math.pi / height)
                         + ((x * 5 + y * 7) % 13) * .001)
                value *= 1 + channel * .2
                values.append(value if bitpix < 0 else round(value * (255 if bitpix == 8 else 65535)))
    cards = _stats_cards(bitpix, width, height, channels)
    cards += [('OBJECT', "'Source metadata is not inherited by spectra'"), ('EXPTIME', '17')]
    write_fit(path / 'source.fit', cards, _stats_pixels(bitpix, values))
    (path / 'stack.ssf').write_text(
        'requires 0.99.11\nload source.fit\nfftd modulus phase\nsave displayed\n'
        'ffti modulus.fit phase.fit\nsave reconstructed\n', encoding='ascii')


# DDP is deliberately consumed by the interactive console oracle, not -s.
DDP_COMMANDS = (
    ('standard', 'ddp 12000 1.2 1.3'),
    ('wide', 'ddp 24000 0.75 2.7'),
    ('zero_level', 'ddp 0 1 1'),
    ('max_level', 'ddp 65535 1 0.7'),
    ('zero_coeff', 'ddp 12000 0 1.3'),
    ('negative_coeff', 'ddp 12000 -0.5 1.3'),
    ('zero_sigma', 'ddp 12000 1 0'),
    ('negative_sigma', 'ddp 12000 1 -1'),
    ('invalid_level', 'ddp 65536 1 1.3'),
    ('negative_level', 'ddp -1 1 1.3'),
)
LINEAR_COMMANDS = (
    ('full', '0 1'),
    ('window', '0.2 0.7'),
    ('reference_clip', '0.3 0.6'),
    ('empty', '0.96 0.99'),
    ('reversed', '0.8 0.2'),
    ('degenerate', '0 1'),
)
SEQMTF_PIPELINE = (
    'load source.fit',
    'seqmtf light_ 0.08 0.35 0.92',
    'save preserved',
    'seqmtf light_ 0.02 0.65 0.98 -prefix=custom_',
    'seqmtf mtf_light_ 0.03 0.6 0.97 -prefix=chain_',
    'stack mtf_light_ sum -out=default_sum.fit',
    'stack custom_light_ sum -out=custom_sum.fit',
    'stack chain_mtf_light_ sum -out=chain_sum.fit',
)
# select/unselect operate on a loaded GUI sequence and use zero-based indices:
# `unselect 1 1` excludes the middle frame. They are not scriptable in 0.99.11;
# fixtures encode that identical selection directly in the input descriptor.
SEQMTF_SELECTION_COMMANDS = ('unselect 1 1', 'select 1 1')
SEQMTF_UNSUPPORTED = ((-32, False, 'ser'), (-32, True, 'ser'))


def _toning_cards(bitpix, width, height, channels):
    return _stats_cards(bitpix, width, height, channels) + [
        ('OBJECT', "'Toning parity source'"), ('EXPTIME', '17'),
        ('XPIXSZ', '3.8'), ('YPIXSZ', '3.8'), ('XBINNING', '1'),
        ('YBINNING', '1'), ('DATE-OBS', "'2021-09-24T00:00:00.000'"),
        ('PROGRAM', "'Siril'")]


def _toning_values(bitpix, width, height, channels, frame=0):
    scale = 1 if bitpix < 0 else 255 if bitpix == 8 else 65535
    return [round(value * scale) if bitpix > 0 else value
            for channel in range(channels)
            for y in range(height) for x in range(width)
            for value in [0.04 + ((x * 37 + y * 61 + channel * 43 + frame * 29) % 811) / 1000]]


def ddp_fixture(path, bitpix, rgb, write_fit):
    """Return ordered FITS basenames; stack.ssf requires the console oracle."""
    width, height, channels = 41, 19, 3 if rgb else 1
    values = _toning_values(bitpix, width, height, channels)
    values[0] = 0
    values[-1] = 1 if bitpix < 0 else 255 if bitpix == 8 else 65535
    write_fit(path / 'source.fit', _toning_cards(bitpix, width, height, channels),
              _stats_pixels(bitpix, values))
    lines = ['requires 0.99.11']
    for name, command in DDP_COMMANDS:
        lines += ['load source.fit', command, f'save {name}']
    (path / 'stack.ssf').write_text('\n'.join(lines) + '\n', encoding='ascii')
    return [name for name, _ in DDP_COMMANDS]


def shadow_name(product, channel):
    """Native mono evidence for the approved independent-channel RGB fit."""
    return f'{product}_shadow_{channel}'


def linear_match_fixture(path, target_bitpix, reference_bitpix, rgb, write_fit):
    """Write native inputs, never expected pixels, including raw WORD references.

    Native linear_match itself force-float reads WORD references for float
    targets. Mono references have exactly the RGB reference metadata except
    NAXIS/NAXIS3. Shadow products precede *all* UB-affected RGB operations.
    """
    width, height, channels = 23, 17, 3 if rgb else 1
    size = width * height
    target = _toning_values(target_bitpix, width, height, channels)
    reference = []
    scale = 1 if reference_bitpix < 0 else 255 if reference_bitpix == 8 else 65535
    for channel in range(channels):
        for i in range(size):
            value = 0.1 + ((i * 73 + channel * 41) % 751) / 1000
            reference.append(value if reference_bitpix < 0 else round(value * scale))
    lines = ['requires 0.99.11']
    operations = []
    products = []
    for name, window in LINEAR_COMMANDS:
        source = target
        if name == 'degenerate':
            source = [0.25 if target_bitpix < 0 else
                      64 if target_bitpix == 8 else 16384] * (size * channels)
        source_name = f'{name}_source'
        ref_name = f'{name}_reference'
        for basename, bp, values in ((source_name, target_bitpix, source),
                                     (ref_name, reference_bitpix, reference)):
            write_fit(path / f'{basename}.fit', _toning_cards(bp, width, height, channels),
                      _stats_pixels(bp, values))
            if rgb:
                for channel in range(3):
                    write_fit(path / f'{basename}_c{channel}.fit',
                              _toning_cards(bp, width, height, 1),
                              _stats_pixels(bp, values[channel * size:(channel + 1) * size]))
        if rgb:
            for channel in range(3):
                shadow = shadow_name(name, channel)
                lines += [f'load {source_name}_c{channel}.fit',
                          f'linear_match {ref_name}_c{channel}.fit {window}',
                          f'save {shadow}']
                products.append(shadow)
        operations += [f'load {source_name}.fit',
                       f'linear_match {ref_name}.fit {window}', f'save {name}']
    lines += operations
    products += [name for name, _ in LINEAR_COMMANDS]
    (path / 'stack.ssf').write_text('\n'.join(lines) + '\n', encoding='ascii')
    return products


def seqmtf_fixture(path, bitpix, rgb, container, write_fit):
    """Return only single-image products; never feed multi-HDU FITS to read_fit.

    Source payloads and descriptors are inputs, not products. SER cannot carry
    FITS source metadata; generated SER-derived products must be checked against
    native metadata, not the regular/FITSEQ source cards.
    """
    if container not in ('regular', 'fitseq', 'ser'):
        raise ValueError(f'unknown sequence container: {container}')
    if (bitpix, rgb, container) in SEQMTF_UNSUPPORTED:
        raise ValueError(f'unsupported seqmtf fixture: {bitpix}, rgb={rgb}, {container}')
    width, height, channels = 17, 19, 3 if rgb else 1
    cards = _toning_cards(bitpix, width, height, channels)
    frames = [_toning_values(bitpix, width, height, channels, frame) for frame in range(3)]
    write_fit(path / 'source.fit', cards, _stats_pixels(bitpix, frames[0]))
    if container == 'regular':
        for index, values in enumerate(frames, 1):
            write_fit(path / f'light_{index:05}.fit', cards, _stats_pixels(bitpix, values))
    first, fixed, tag = (1, 5, '') if container == 'regular' else (0, 0, 'TF\n' if container == 'fitseq' else 'TS\n')
    if container == 'fitseq':
        # FITSEQ starts with an image primary HDU, followed by image extensions.
        chunks = [(path / 'source.fit').read_bytes()]
        for index in (2, 3):
            extension = [('XTENSION', "'IMAGE   '")] + cards[1:]
            structural_end = next(i for i, (key, _) in enumerate(extension)
                                  if key not in ('XTENSION', 'BITPIX', 'NAXIS',
                                                 'NAXIS1', 'NAXIS2', 'NAXIS3'))
            extension[structural_end:structural_end] = [('PCOUNT', '0'), ('GCOUNT', '1')]
            temporary = path / f'light_hdu_{index}.fit'
            write_fit(temporary, extension, _stats_pixels(bitpix, frames[index - 1]))
            chunks.append(temporary.read_bytes())
            temporary.unlink()
        (path / 'light_.fit').write_bytes(b''.join(chunks))
    elif container == 'ser':
        header = b'LUCAM-RECORDER' + struct.pack(
            '<7I', 0, 100 if rgb else 0, 0, width, height, bitpix, 3)
        # SER is top-down, interleaved; the corresponding FITS inputs are planar.
        samples = [values[channel * width * height + y * width + x]
                   for values in frames for y in range(height - 1, -1, -1)
                   for x in range(width) for channel in range(channels)]
        payload = bytes(samples) if bitpix == 8 else struct.pack(f'<{len(samples)}H', *samples)
        (path / 'light_.ser').write_bytes(header.ljust(178, b'\0') + payload)
    (path / 'light_.seq').write_text(
        f"S 'light_' {first} 3 2 {fixed} 0 3\n{tag}L {channels}\n" +
        ''.join(f'I {first + index} {int(index != 1)}\n' for index in range(3)),
        encoding='ascii')
    (path / 'stack.ssf').write_text(
        '\n'.join(('requires 0.99.11', 'set32bits') + SEQMTF_PIPELINE) + '\n',
        encoding='ascii')
    products = []
    if container == 'regular':
        products += [f'{prefix}light_{index:05}'
                     for prefix in ('mtf_', 'custom_', 'chain_mtf_') for index in (1, 3)]
    return ['preserved'] + products + ['default_sum', 'custom_sum', 'chain_sum']
