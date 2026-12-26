#!/usr/bin/env python3
"""Makes whisp's speech model: the average of two whisper.cpp model files (docs/speech-model.md).

    python3 models/average.py STOCK.bin TUNED.bin 0.5 OUT.bin   # OUT = half of each, as q5_0

Needs numpy only and never changes its inputs. Both files must hold half-precision weights. The
two vocabularies differ in a few hundred places, and the average of two different words means
nothing, so those words come from TUNED alone.
"""
import os
import struct
import sys

import numpy as np

F32, F16, Q5 = 0, 1, 6
Q5_FILE = 2008  # ggml's number for "mostly q5_0", + 1000 * its quantization version (2)
WORDS = "decoder.token_embedding.weight"
# whisper.cpp keeps these as they are when it quantizes a model
KEEP = {"encoder.positional_embedding", "decoder.positional_embedding", "encoder.conv1.bias", "encoder.conv2.bias"}


class Model:
    def __init__(self, path):
        self.bytes = np.memmap(path, dtype=np.uint8, mode="r")
        if self.ints(0)[0] != 0x67676D6C:
            sys.exit(f"{path}: not a whisper.cpp model")
        self.shape = self.ints(4, 10)
        at = 48
        mels, bins = self.ints(at, 2)
        at += 8 + 4 * mels * bins
        count = self.ints(at)[0]
        at += 4
        self.vocabulary = []
        for _ in range(count):
            size = self.ints(at)[0]
            self.vocabulary.append(bytes(self.bytes[at + 4:at + 4 + size]))
            at += 4 + size
        self.header = bytearray(self.bytes[:at].tobytes())
        self.tensors = {}
        while at < len(self.bytes):
            rank, name_size, kind = self.ints(at, 3)
            dims = self.ints(at + 12, rank)
            at += 12 + 4 * rank
            name = bytes(self.bytes[at:at + name_size]).decode()
            at += name_size
            if kind not in (F32, F16):
                sys.exit(f"{path}: start from the half-precision file, not a quantized one")
            size = int(np.prod(dims)) * (4 if kind == F32 else 2)
            self.tensors[name] = (kind, dims, at, size)
            at += size
        if at != len(self.bytes):
            sys.exit(f"{path}: ends in the middle of a tensor")

    def ints(self, at, count=1):
        return struct.unpack(f"<{count}i", bytes(self.bytes[at:at + 4 * count]))

    def dims(self):
        return {name: t[1] for name, t in self.tensors.items()}

    def weights(self, name):
        kind, _, at, size = self.tensors[name]
        return np.asarray(self.bytes[at:at + size]).view("<f4" if kind == F32 else "<f2").astype(np.float32)


def q5_0(x):
    """ggml's q5_0: 32 weights share a scale, each in 5 bits (4 low ones together, then the high)."""
    x = x.reshape(-1, 32)
    peak = x[np.arange(len(x)), np.abs(x).argmax(1)][:, None]
    scale = peak / -16
    inverse = np.divide(1, scale, out=np.zeros_like(scale), where=scale != 0)
    q = np.minimum(31, (x * inverse + 16.5).astype(np.int8)).astype(np.uint32)
    high = ((q >> 4) << np.arange(32, dtype=np.uint32)).sum(1, dtype=np.uint32)
    low = ((q[:, :16] & 15) | ((q[:, 16:] & 15) << 4)).astype(np.uint8)
    return np.concatenate([scale.astype("<f2").view(np.uint8), high[:, None].astype("<u4").view(np.uint8), low], 1)


def average(stock, tuned, share, out):
    if stock.shape != tuned.shape or stock.dims() != tuned.dims():
        sys.exit("the two models are not of the same shape")
    other_words = [i for i, (a, b) in enumerate(zip(stock.vocabulary, tuned.vocabulary)) if a != b]
    header = tuned.header
    header[44:48] = struct.pack("<i", Q5_FILE)
    with open(out, "wb") as f:
        f.write(header)
        for name, (kind, dims, _, _) in stock.tensors.items():
            x = (1 - share) * stock.weights(name) + share * tuned.weights(name)
            if name == WORDS:
                rows = x.reshape(dims[1], dims[0])
                rows[other_words] = tuned.weights(name).reshape(rows.shape)[other_words]
            small = len(dims) == 2 and name not in KEEP and dims[0] % 32 == 0
            f.write(struct.pack(f"<{3 + len(dims)}i", len(dims), len(name), Q5 if small else kind, *dims) + name.encode())
            f.write((q5_0(x) if small else x.astype("<f4" if kind == F32 else "<f2")).tobytes())
    print(f"{out}: {share:.2f} of the tuned model, {len(other_words)} words from it alone")


if __name__ == "__main__":
    if len(sys.argv) != 5 or not 0 <= float(sys.argv[3]) <= 1:
        sys.exit(__doc__)
    if os.path.abspath(sys.argv[4]) in map(os.path.abspath, sys.argv[1:3]):
        sys.exit("write to another file: the inputs stay as they are")
    average(Model(sys.argv[1]), Model(sys.argv[2]), float(sys.argv[3]), sys.argv[4])
