"""Makes tiny.pt: a file laid out like torch.save output, without needing torch."""
import collections, io, pickle, struct, sys, types, zipfile

torch = types.ModuleType("torch")
utils = types.ModuleType("torch._utils")
sys.modules["torch"], sys.modules["torch._utils"] = torch, utils


def _rebuild_tensor_v2(*a):
    pass


_rebuild_tensor_v2.__module__ = "torch._utils"
utils._rebuild_tensor_v2 = _rebuild_tensor_v2


class FloatStorage:
    pass


class LongStorage:
    pass


for c in (FloatStorage, LongStorage):
    c.__module__ = "torch"
    setattr(torch, c.__name__, c)


class Storage:
    def __init__(self, kind, key, data):
        self.kind, self.key, self.data = kind, key, data


class T:
    def __init__(self, storage, offset, shape, stride=None):
        self.s, self.o, self.shape, self.stride = storage, offset, shape, stride

    def __reduce__(self):
        stride, acc = [], 1
        for d in reversed(self.shape):
            stride.insert(0, acc)
            acc *= d
        stride = self.stride or stride
        return (_rebuild_tensor_v2, (self.s, self.o, tuple(self.shape), tuple(stride), False, collections.OrderedDict()))


class P(pickle.Pickler):
    def persistent_id(self, obj):
        if isinstance(obj, Storage):
            return ("storage", obj.kind, obj.key, "cpu", len(obj.data))
        return None


emb = Storage(FloatStorage, "0", [0.5, -1.0, 2.25, 3.0])
tok = Storage(LongStorage, "1", [7, 6561, 0])
feat = Storage(FloatStorage, "2", [9.0, 1.0, 2.0, 3.0, 4.0])
obj = {
    "t3": {"speaker_emb": T(emb, 0, [1, 4]), "clap_emb": None, "cond_prompt_speech_tokens": T(tok, 0, [1, 3])},
    # feat_t is a transposed view of the same storage, as conds.pt's prompt_feat is.
    "gen": {"prompt_feat": T(feat, 1, [1, 2, 2]), "feat_t": T(feat, 1, [1, 2, 2], [4, 1, 2])},
}
buf = io.BytesIO()
P(buf, protocol=2).dump(obj)
out = io.BytesIO()
with zipfile.ZipFile(out, "w", zipfile.ZIP_STORED) as z:
    z.writestr("tiny/data.pkl", buf.getvalue())
    z.writestr("tiny/data/0", struct.pack("<4f", *emb.data))
    z.writestr("tiny/data/1", struct.pack("<3q", *tok.data))
    z.writestr("tiny/data/2", struct.pack("<5f", *feat.data))
    z.writestr("tiny/version", "3\n")
open(sys.argv[1] if len(sys.argv) > 1 else "tiny.pt", "wb").write(out.getvalue())
