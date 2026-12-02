# /// script
# requires-python = ">=3.11,<3.13"
# dependencies = ["torch", "transformers<5", "librosa", "numpy"]
# ///
# Scores how a music track feels, for the launch videos (src/launch/CREDITS.md).
# LAION CLAP matches 28 s of audio against three plain descriptions and prints
# how strongly the audio matches each one. The three numbers add up to 1.
#
#   uv run scripts/music-mood.py <audio-file>@<start-seconds> ...
#
# Start at the first beat of the groove, not in the intro. Reference scores on
# the three launch tracks, with the author's verdict on each:
#   128 BPM techno      mellow 0.04  hype 0.35  aggressive 0.62   "too aggressive"
#   124 BPM deep house  mellow 0.91  hype 0.04  aggressive 0.05   "too mellow"
#   126 BPM disco house mellow 0.15  hype 0.67  aggressive 0.18   in use
import sys

import librosa
import numpy as np
import torch
from transformers import ClapModel, ClapProcessor

DESCRIPTIONS = [
    "mellow, laid-back, chill background music",
    "energetic, exciting, upbeat hype music that builds anticipation",
    "aggressive, harsh, intense, pounding music",
]
RATE = 48000

model = ClapModel.from_pretrained("laion/clap-htsat-unfused").eval()
processor = ClapProcessor.from_pretrained("laion/clap-htsat-unfused")
text = processor(text=DESCRIPTIONS, return_tensors="pt", padding=True)

for arg in sys.argv[1:]:
    path, start = arg.rsplit("@", 1)
    audio, _ = librosa.load(path, sr=RATE, mono=True, offset=float(start), duration=28)
    # One loudness for every track: the videos are mastered to one level.
    audio = audio * (10 ** (-18 / 20) / np.sqrt((audio**2).mean()))
    clips = [audio[i * RATE * 9 : i * RATE * 9 + RATE * 10] for i in range(3)]
    features = processor(audios=clips, sampling_rate=RATE, return_tensors="pt")
    with torch.no_grad():
        result = model(
            input_ids=text["input_ids"],
            attention_mask=text["attention_mask"],
            input_features=features["input_features"],
            is_longer=features.get("is_longer"),
        )
    mellow, hype, aggressive = result.logits_per_audio.softmax(-1).mean(0).tolist()
    name = path.rsplit("/", 1)[-1]
    print(f"{name}@{start}  mellow {mellow:.2f}  hype {hype:.2f}  aggressive {aggressive:.2f}")
