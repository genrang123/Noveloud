"""Keep subtle video grain from forcing a full GIF repaint on every frame."""

from pathlib import Path
import sys

from PIL import Image, ImageChops, ImageSequence


def optimize(source: Path, destination: Path, frames_per_scene: int) -> None:
    frames = []
    durations = []
    previous = None
    with Image.open(source) as animation:
        palette = animation.copy()
        for i, frame in enumerate(ImageSequence.Iterator(animation)):
            current = frame.convert("RGB")
            # Always refresh the whole image on each scene cut. Compare against
            # the last displayed pixel so gradual fades still accumulate.
            if previous is not None and i % frames_per_scene:
                r, g, b = ImageChops.difference(current, previous).split()
                delta = ImageChops.lighter(ImageChops.lighter(r, g), b)
                current.paste(
                    previous, mask=delta.point(lambda v: 255 if v <= 17 else 0)
                )
            previous = current
            indexed = current.quantize(palette=palette, dither=Image.Dither.NONE)
            indexed.info.clear()
            frames.append(indexed)
            durations.append(frame.info["duration"])
    frames[0].save(
        destination,
        save_all=True,
        append_images=frames[1:],
        duration=durations,
        optimize=True,
        disposal=1,
        loop=0,
    )


if __name__ == "__main__":
    optimize(Path(sys.argv[1]), Path(sys.argv[2]), int(sys.argv[3]))
