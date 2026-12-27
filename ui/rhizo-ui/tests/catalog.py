"""The words of one language as the dashboard embeds them (MOD-09): the
language's own file plus every feature file in `src/locales/features/`,
merged as `build.rs` merges them. Browser tests read texts through this."""
import json
from pathlib import Path

LOCALES = Path(__file__).resolve().parents[1] / "src" / "locales"


def words(code: str) -> dict:
    out = json.loads((LOCALES / f"{code}.json").read_text(encoding="utf-8"))
    for feature in sorted((LOCALES / "features").glob("*.json")):
        for key, texts in json.loads(feature.read_text(encoding="utf-8")).items():
            out[key] = texts[code]
    return out
