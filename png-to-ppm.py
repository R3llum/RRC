#!/usr/bin/env python3
"""Turns PNG and BMP pictures into PPM, which the tests can read without a library: IN OUT ..."""
import struct
import sys
import zlib

CHANNELS = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}


def paeth(left, up, corner):
    distances = [abs(up - corner), abs(left - corner), abs(left + up - 2 * corner)]
    return (left, up, corner)[distances.index(min(distances))]


def unfilter(kind, row, above, step):
    for i in range(len(row)):
        left = row[i - step] if i >= step else 0
        corner = above[i - step] if i >= step else 0
        up = above[i]
        guess = (0, left, up, (left + up) // 2, paeth(left, up, corner))[kind]
        row[i] = (row[i] + guess) & 0xFF


def read_bmp(data):
    start, _, width, height = struct.unpack_from("<IIii", data, 10)
    stride = (width * 3 + 3) & ~3
    pixels = bytearray()
    for y in reversed(range(height)):
        row = data[start + y * stride : start + y * stride + width * 3]
        for x in range(width):
            pixels += row[3 * x : 3 * x + 3][::-1]
    return width, height, pixels


def read_png(data):
    position, packed, palette = 8, b"", b""
    width, height, depth, color, _, _, interlace = struct.unpack_from(">IIBBBBB", data, 16)
    if interlace or (depth != 8 and color != 3):
        sys.exit("this kind of PNG is not supported")
    while position < len(data):
        length, kind = struct.unpack_from(">I4s", data, position)
        body = data[position + 8 : position + 8 + length]
        if kind == b"PLTE":
            palette = body
        elif kind == b"IDAT":
            packed += body
        position += 12 + length
    channels = CHANNELS[color]
    raw, stride = zlib.decompress(packed), (width * channels * depth + 7) // 8
    above, pixels = bytearray(stride), bytearray()
    for y in range(height):
        start = y * (stride + 1)
        row = bytearray(raw[start + 1 : start + 1 + stride])
        unfilter(raw[start], row, above, max(1, channels * depth // 8))
        for x in range(width):
            if color == 3:
                shift = 8 - depth * (x % (8 // depth) + 1)
                index = row[x * depth // 8] >> shift & (1 << depth) - 1
                pixels += palette[3 * index : 3 * index + 3]
            elif color in (0, 4):
                pixels += bytes([row[x * channels]] * 3)
            else:
                pixels += row[x * channels : x * channels + 3]
        above = row
    return width, height, pixels


def convert(source, target):
    with open(source, "rb") as file:
        data = file.read()
    width, height, pixels = (read_bmp if data[:2] == b"BM" else read_png)(data)
    with open(target, "wb") as out:
        out.write(b"P6\n%d %d\n255\n" % (width, height) + pixels)


for source, target in zip(sys.argv[1::2], sys.argv[2::2]):
    convert(source, target)
