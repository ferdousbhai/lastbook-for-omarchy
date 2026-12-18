"""A stand-in engine for native/dev/qa/start-failure.jsonl: slow to start, then unable to open the library.

The window must be on screen and answering while this sleeps, and must then say what this says. Never packaged."""
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import standin  # noqa: E402

time.sleep(4)
standin.send({'error': 'The stand-in engine has no library to open.'})
