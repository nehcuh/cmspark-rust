"""Read the pinned Osaurus MXFP8 export with the stock Dexter policy.

Only the quantized backbone loader changes. The independently pinned runner
still handles images, temporal state, pointer, gesture and task status heads.
"""
import hashlib
from pathlib import Path
import stat

import predict

MODEL_ID = "Dexter-1-0.8B-MXFP8"
REVISION = "5fc06cd0a8b463a02b5b20e84f9e911200102f69"
# Compared with upstream LFS SHA-256 or git blob IDs at the pinned revision.
FILES = {
    **predict.SHA256,
    "pretrained_model/config.json": "0188e9442ad424c4a450caef6f594a8f9538e34beaaea82fa8e600c9c15faa58",
    "pretrained_model/model.safetensors": "665c29a726089d355da38ab0ff108a013a4e16518744c1169cf6b9bd2c248912",
}


def verify(root):
    if not root.is_absolute() or root.resolve(strict=True) != root:
        raise ValueError("invalid model path")
    # oMLX stores metadata at bundle level. Only these two data directories
    # are sent to the upstream loader. Do not import code from either one.
    for part in ("pretrained_model", "processor"):
        folder = root / part
        if folder.is_symlink() or {f"{part}/{p.name}" for p in folder.iterdir()} != {
                name for name in FILES if name.startswith(part + "/")}:
            raise ValueError("unexpected model files")
    for name, expected in FILES.items():
        path = root / name
        if not stat.S_ISREG(path.lstat().st_mode):
            raise ValueError("invalid model file")
        with path.open("rb") as file:
            if hashlib.file_digest(file, "sha256").hexdigest() != expected:
                raise ValueError("unrecognized model revision")


def load_weights(model, weights_file, dtype):
    import mlx.core as mx
    from mlx.utils import tree_flatten, tree_unflatten
    from dexter_mlx.backbone import convert_tensor, map_checkpoint_key

    # Expand each packed matrix in memory to the upstream compute dtype.
    # This also restores the embedding dtype used by both image and text
    # encoders. No checkpoint conversion, write or language head is needed.
    tensors = mx.load(str(weights_file))
    packed = {k for k, v in tensors.items() if v.dtype == mx.uint32}
    scales = {k.removesuffix(".scales") + ".weight" for k in tensors if k.endswith(".scales")}
    if packed != scales or len(packed) != 237:
        raise ValueError("invalid MXFP8 pairs")
    loaded = {}
    for key, value in tensors.items():
        if key.endswith(".scales"):
            continue
        name = map_checkpoint_key(key)
        if name is None:
            continue
        if key in packed:
            scale = tensors[key.removesuffix(".weight") + ".scales"]
            value = mx.dequantize(value, scale, group_size=32, bits=8, mode="mxfp8", dtype=dtype)
        loaded[name] = convert_tensor(name, value, dtype)
    expected = {k: tuple(v.shape) for k, v in tree_flatten(model.parameters())}
    expected["embed_tokens.weight"] = (248320, 1024)
    if expected != {k: tuple(v.shape) for k, v in loaded.items()}:
        raise ValueError("unexpected backbone shapes")
    model.update(tree_unflatten(list(loaded.items())))
    mx.eval(model.parameters())


def load(root: Path):
    verify(root)
    from dexter_server import mlx_runner
    # The pinned runner imports the loader by value. Limit the substitution
    # to startup, before accepting any HTTP connection, and restore on error.
    original = mlx_runner.load_backbone_weights
    try:
        mlx_runner.load_backbone_weights = load_weights
        return predict.load(root)
    finally:
        mlx_runner.load_backbone_weights = original
