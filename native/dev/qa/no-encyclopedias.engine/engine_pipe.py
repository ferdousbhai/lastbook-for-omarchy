"""A stand-in engine for native/dev/qa/no-encyclopedias.jsonl: a library with no encyclopedia installed.
Never packaged."""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import standin  # noqa: E402

standin.use_real_engine()
import encyclopedia  # noqa: E402

encyclopedia.Encyclopedias.installed = lambda self: []
standin.run_real_engine()
