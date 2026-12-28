"""The words of one language as the dashboard embeds them (MOD-09): the
language's own file plus every feature file in `src/locales/features/` and
every feature directory's `src/features/<name>/messages.json`, merged as
`build.rs` merges them (`scripts/tests/test_ui_catalog.py` holds the two to the same
sources). Browser tests read texts through this."""
import json
from pathlib import Path

LOCALES = Path(__file__).resolve().parents[1] / "src" / "locales"
FEATURES = Path(__file__).resolve().parents[1] / "src" / "features"


def sources() -> list:
    """The feature files, in the order `build.rs` reads them."""
    return sorted([*(LOCALES / "features").glob("*.json"), *FEATURES.glob("*/messages.json")])


def words(code: str) -> dict:
    out = json.loads((LOCALES / f"{code}.json").read_text(encoding="utf-8"))
    for feature in sources():
        for key, texts in json.loads(feature.read_text(encoding="utf-8")).items():
            out[key] = texts[code]
    return out
