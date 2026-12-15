"""Builds assets/app.ico from the app's own icon renderer.

    cargo run --release --features dev -- --render-app-icon target/icon
    python assets/make-icon.py target/icon
"""
import sys
from pathlib import Path

from PIL import Image

src = Path(sys.argv[1] if len(sys.argv) > 1 else "target/icon")
sizes = [16, 20, 24, 32, 40, 48, 64, 256]
images = [Image.frombytes("RGBA", (n, n), (src / f"app_{n}.rgba").read_bytes()) for n in sizes]
out = Path(__file__).with_name("app.ico")
images[-1].save(out, format="ICO", sizes=[(n, n) for n in sizes], append_images=images[:-1])
images[-1].save(out.with_name("app-256.png"))
print("wrote", out)
