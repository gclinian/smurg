# Assembles the frames of a take (the PNGs and times.json that `record` of demo-stage.mjs wrote) into an animated
# WebP: each frame stays as long as it stayed on screen, frames equal to the one before are merged into it, and the
# last one stays 4.5 seconds longer before the loop starts again. Needs Python 3 with Pillow.
#   python3 apps/site/scripts/demo-assemble.py <frames dir> <out.webp> <width> <quality>
#   the committed ones: ... frames public/shots/demo.webp 1600 80
import json, sys, os
from PIL import Image, ImageChops
src, out, width, quality = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
meta = json.load(open(os.path.join(src, 'times.json')))
times = meta['times']
names = sorted(n for n in os.listdir(src) if n.endswith('.png'))[:len(times)]
frames, durations = [], []
prev = None
for i, name in enumerate(names):
    im = Image.open(os.path.join(src, name)).convert('RGB')
    h = round(im.height * width / im.width)
    im = im.resize((width, h), Image.LANCZOS)
    d = (times[i + 1] - times[i]) if i + 1 < len(times) else 110
    if prev is not None and ImageChops.difference(prev, im).getbbox() is None:
        durations[-1] += d          # nothing changed: the frame before stays longer
        continue
    frames.append(im); durations.append(d); prev = im
durations[-1] += 4500               # the end stays before the loop starts again
durations = [max(40, int(d)) for d in durations]
frames[0].save(out, save_all=True, append_images=frames[1:], duration=durations, loop=0,
               quality=quality, method=6, minimize_size=True)
print(len(names), 'frames ->', len(frames), 'kept;', round(sum(durations) / 1000, 1), 's;', os.path.getsize(out) // 1024, 'KiB')
