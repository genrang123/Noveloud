"""Regenerate only Noveloud's brand lines with the original local speech models.

Use runtime/venv/Scripts/python.exe for vi and runtime/omnivoice/Scripts/python.exe
for en from the repository root. Raw takes and backups are retained under
intro-video/.scratch/noveloud; no other media changes.
"""

import argparse
import importlib
import os
from pathlib import Path
import random
import shutil
import subprocess
import sys

import numpy as np
import soundfile as sf

ROOT = Path(__file__).resolve().parents[2]
VIDEO = ROOT / "intro-video"
WORK = VIDEO / ".scratch" / "noveloud"
DURATION = 133 / 30


def generate(language: str) -> None:
    os.environ["HF_HUB_OFFLINE"] = "1"
    os.environ["TRANSFORMERS_OFFLINE"] = "1"
    os.environ["HF_HUB_CACHE"] = str(ROOT / "runtime/models")
    sys.path.insert(0, str(ROOT / "native/worker"))
    worker_module = importlib.import_module("tts_worker")
    worker_module._guard_namespace_triton()
    torch = importlib.import_module("torch")
    worker = worker_module.Worker()
    raw_dir = WORK / language
    raw_dir.mkdir(parents=True, exist_ok=True)
    raw_path = raw_dir / "brand.wav"
    if raw_path.exists():
        raise FileExistsError(f"Preserving existing raw take: {raw_path}")

    if language == "vi":
        worker._load_vieneu(ROOT / "runtime/models/VieNeu-v3-Turbo-Cuong", "cuda")
        random.seed(124)
        np.random.seed(124)
        torch.manual_seed(124)
        signal = worker.model.infer(
            "Với Noveloud, bạn có thể biến một cuốn sách thành truyện kể nhiều giọng.",
            voice="Cường",
        )
    else:
        worker._load_omnivoice(
            ROOT / "runtime/models/OmniVoice", "cuda", str(raw_dir / "voices")
        )
        reference_text = (
            "Every story begins with a voice. Listen to the waves rolling in, "
            "and imagine a lighthouse on a rocky shore."
        )
        options = {"language": "en", "postprocess_output": False, "fade_duration": 0}
        torch.manual_seed(244)
        (reference,) = worker.model.generate(
            text=reference_text, instruct="male, middle-aged, american accent", **options
        )
        prompt = worker.model.create_voice_clone_prompt(
            ref_audio=(
                torch.from_numpy(reference.flatten()).unsqueeze(0), worker.sample_rate
            ),
            ref_text=reference_text,
        )
        torch.manual_seed(512)
        (signal,) = worker.model.generate(
            text="Noveloud turns your books into stories you can hear.",
            duration=4.22,
            voice_clone_prompt=prompt,
            **options,
        )
    sf.write(raw_path, np.asarray(signal).flatten(), worker.sample_rate)
    master(language)


def master(language: str) -> None:
    raw_path = WORK / language / "brand.wav"
    signal, rate = sf.read(raw_path)
    active = np.flatnonzero(np.abs(signal) > 0.009)
    if not active.size:
        raise ValueError(f"No speech in {raw_path}")
    start = max(0, active[0] / rate - 0.14)
    end = active[-1] / rate
    speed = max(0.93, min(1.12, (end - start + 0.125) / DURATION))
    if (end - start) / speed > DURATION - 0.035:
        raise ValueError("Brand sentence exceeds its original timeline slot")
    gain = 0.116 / np.std(signal[round(start * rate):round((end + 0.1) * rate)])
    destination = VIDEO / "public" / ("en/brand.wav" if language == "en" else "brand.wav")
    backup = WORK / "originals" / language / "brand.wav"
    backup.parent.mkdir(parents=True, exist_ok=True)
    if not backup.exists():
        shutil.copy2(destination, backup)
    filters = (
        f"atrim=start={start}:end={end + 0.16},asetpts=PTS-STARTPTS,"
        f"highpass=f=75,volume={gain},atempo={speed},"
        "acompressor=threshold=0.25:ratio=2:attack=6:release=85:makeup=1.1,"
        f"alimiter=limit=0.8:level=0:latency=1,apad,atrim=duration={DURATION},"
        f"afade=t=out:st={DURATION - 0.035}:d=0.035"
    )
    subprocess.run(
        ["ffmpeg", "-v", "error", "-y", "-i", str(raw_path), "-af", filters,
         "-ar", "48000", str(destination)],
        check=True,
    )
    print(f"{language}: {raw_path} -> {destination}; {DURATION:.3f}s, tempo {speed:.3f}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("language", choices=("vi", "en"))
    parser.add_argument("--master-only", action="store_true")
    arguments = parser.parse_args()
    if arguments.master_only:
        master(arguments.language)
    else:
        generate(arguments.language)
