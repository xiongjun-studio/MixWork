"""Launch the bundled binary against a fresh journal for each startup sample."""
import os
import re
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

out = os.environ.get("MIXWORK_OUTPUT_DIR", "output/desktop-v0.20")
app = Path(__file__).resolve().parents[1] / out / "MixWork.app/Contents/MacOS/MixWork"
samples = []
for index in range(5):
    with tempfile.TemporaryDirectory(prefix="mixwork-profile-") as tmp:
        env = {k: v for k, v in os.environ.items() if not k.startswith("MIXWORK_")}
        env.update(MIXWORK_DIAGNOSTICS="1", MIXWORK_DATA=tmp)
        log = Path(tmp) / "startup.log"
        with log.open("w") as err, subprocess.Popen([app], env=env, stderr=err) as proc:
            try:
                start = time.monotonic()
                while time.monotonic() - start < 12 and proc.poll() is None:
                    match = re.search(rb"MixWork interactive (\d+) ms", log.read_bytes())
                    if match:
                        samples.append(int(match[1]))
                        print("Launch", index + 1, samples[-1], "ms", flush=True)
                        break
                    time.sleep(.02)
                else:
                    raise RuntimeError("The packaged app did not signal readiness")
            finally:
                if proc.poll() is None:
                    proc.terminate()
                try:
                    proc.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    proc.kill()
        deadline = time.monotonic() + 6
        while (Path(tmp) / "desktop-ipc-v20.json").exists():
            if time.monotonic() >= deadline:
                raise RuntimeError("Idle service still running after closing the last window")
            time.sleep(.05)
print("Median from Rust main to populated workspace", statistics.median(samples), "ms")

