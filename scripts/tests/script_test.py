#!/usr/bin/env python3
"""Load a tool by its path under scripts/, including names with hyphens."""
import importlib.util
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parents[1]
ROOT = SCRIPTS.parent


def load_script(relative):
    path = SCRIPTS / relative
    spec = importlib.util.spec_from_file_location(path.stem.replace('-', '_'), path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module
