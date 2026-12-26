"""Build large synthetic OmniVoice libraries for worker tests."""
from collections.abc import Mapping, Sequence
from pathlib import Path

from story_audiobook.speech import omni_presets


def add_test_speaker(root: Path, name: str, samples: Mapping[str, Path | Sequence[Path]]) -> str:
    """Use the real writer without rescanning every earlier speaker for name conflicts."""
    # These fixtures use unique, Windows-safe names. Write to an empty sibling
    # so both catalog scans in create_omni_preset stay constant in size.
    staging = root.with_name(root.name + "-staging")
    voice_id = omni_presets.create_omni_preset(staging, name, samples, language="vi")
    root.mkdir(exist_ok=True)
    (staging / name).rename(root / name)
    return voice_id
