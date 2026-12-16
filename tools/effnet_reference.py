#!/usr/bin/env python3
"""Dev-only: build reference data for the Rust analysis crate with the official Essentia pipeline.

For each input file it writes into <out>/<stem>/:
  audio16k.f32     MonoLoader(sampleRate=16000, resampleQuality=4) output (raw little-endian f32)
  mel.f32          TensorflowInputMusiCNN frames, shape [frames, 96]  (standard FrameCutter defaults)
  emb_tf.f32       TensorflowPredictEffnetDiscogs(.pb) embeddings, shape [patches, 1280]  ← gold
  act_tf.f32       … style activations, shape [patches, 400]
  emb_onnx.f32     the same patches run through discogs-effnet-bsdynamic-1.onnx (sanity check)
  moods_tf.json    mood heads (.pb, TensorflowPredict2D) averaged over patches, positive class
and a manifest.json with shapes and checks.

Usage: .dev-data/venv/bin/python -I tools/effnet_reference.py <models_dir> <out_dir> <audio files...>
"""
import json
import os
import sys

import numpy as np

os.environ.setdefault("TF_CPP_MIN_LOG_LEVEL", "3")
import essentia  # noqa: E402

essentia.log.infoActive = False
essentia.log.warningActive = False
import essentia.standard as es  # noqa: E402
import onnxruntime as ort  # noqa: E402

HEADS = ["mood_happy", "mood_sad", "mood_relaxed", "mood_aggressive", "mood_party",
         "danceability", "mood_acoustic", "mood_electronic"]


def mel_frames(audio):
    fc = es.FrameCutter(frameSize=512, hopSize=256)  # defaults: zero-centred first frame
    tim = es.TensorflowInputMusiCNN()
    frames = []
    while True:
        f = fc(audio)
        if len(f) == 0:
            break
        frames.append(tim(f))
    return np.asarray(frames, dtype=np.float32)


def patches(mel, size=128, hop=62):
    n = 1 + (len(mel) - size) // hop if len(mel) >= size else 0
    return np.stack([mel[i * hop:i * hop + size] for i in range(n)]).astype(np.float32)


def main():
    models, out = sys.argv[1], sys.argv[2]
    files = sys.argv[3:]
    os.makedirs(out, exist_ok=True)
    tf_model = es.TensorflowPredictEffnetDiscogs(
        graphFilename=f"{models}/discogs-effnet-bs64-1.pb", output="PartitionedCall:1")
    tf_act = es.TensorflowPredictEffnetDiscogs(
        graphFilename=f"{models}/discogs-effnet-bs64-1.pb", output="PartitionedCall:0")
    heads_tf = {h: es.TensorflowPredict2D(graphFilename=f"{models}/{h}-discogs-effnet-1.pb",
                                          output="model/Softmax") for h in HEADS}
    sess = ort.InferenceSession(f"{models}/discogs-effnet-bsdynamic-1.onnx",
                                providers=["CPUExecutionProvider"])
    manifest = {}
    for path in files:
        stem = os.path.splitext(os.path.basename(path))[0]
        d = os.path.join(out, stem)
        os.makedirs(d, exist_ok=True)
        audio = es.MonoLoader(filename=path, sampleRate=16000, resampleQuality=4)()
        audio.astype("<f4").tofile(f"{d}/audio16k.f32")

        emb_tf = tf_model(audio).astype(np.float32)
        act_tf = tf_act(audio).astype(np.float32)
        emb_tf.astype("<f4").tofile(f"{d}/emb_tf.f32")
        act_tf.astype("<f4").tofile(f"{d}/act_tf.f32")

        mel = mel_frames(audio)
        mel.astype("<f4").tofile(f"{d}/mel.f32")
        p = patches(mel)
        act_onnx, emb_onnx = sess.run(["activations", "embeddings"], {"melspectrogram": p})
        emb_onnx.astype("<f4").tofile(f"{d}/emb_onnx.f32")

        moods = {h: float(np.mean(heads_tf[h](emb_tf)[:, 0])) for h in HEADS}
        json.dump(moods, open(f"{d}/moods_tf.json", "w"), indent=1)

        n = min(len(emb_tf), len(emb_onnx))
        a, b = emb_tf[:n], emb_onnx[:n]
        cos = float(np.mean(np.sum(a * b, 1) / (np.linalg.norm(a, axis=1) * np.linalg.norm(b, axis=1))))
        manifest[stem] = {
            "samples": int(len(audio)), "frames": int(len(mel)),
            "patches_tf": int(len(emb_tf)), "patches_onnx": int(len(emb_onnx)),
            "tf_vs_onnx_mean_patch_cosine": cos,
            "tf_vs_onnx_max_abs": float(np.max(np.abs(a - b))),
            "moods": moods,
        }
        print(f"{stem[:50]:50} frames={len(mel):6} patches tf/onnx={len(emb_tf)}/{len(emb_onnx)} "
              f"cos={cos:.6f} maxabs={manifest[stem]['tf_vs_onnx_max_abs']:.2e}", flush=True)
    json.dump(manifest, open(f"{out}/manifest.json", "w"), indent=1)


if __name__ == "__main__":
    main()
