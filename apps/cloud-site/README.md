# FluidBox Cloud site and docs

Two pages from one Vercel project: the Cloud site, and the docs at `/docs`. `vercel.json` opens platform.fluidzero.ai on the docs. `public/` and `api/` are what ship.

| Part | Where |
| --- | --- |
| The page | `public/index.html`, `site.css`, `site.js` |
| The same facts for agents | `public/index.md`, `SKILL.md`, `llms.txt` |
| Markdown for `Accept: text/markdown` | `vercel.json` |
| The docs, all three versions | `docs/source.mjs`, then `npm run docs` |
| Signing up | `api/waitlist.js` |
| The 3D scenes | `blender/` |

`node --test test.mjs` checks links and frame counts, and fails if anything public says how the service is built.
The page sells one thing: a fleet that stretches. Keep infrastructure out of it, and out of the Markdown and the skill file too.

## Render the scenes

```bash
cd blender
uv run --with numpy --with scikit-image python shapes.py /tmp/shapes.npz
odd=$(seq -s, 1 2 95); odd=${odd%,}

# While things move: light frames
blender -b -P scene.py -- hero  /tmp/h /tmp/shapes.npz --scale 109 --samples 40
blender -b -P scene.py -- hero  /tmp/m /tmp/shapes.npz --samples 40 --portrait --frames $odd
blender -b -P scene.py -- swarm /tmp/w /tmp/shapes.npz --scale 120 --samples 40

# Where they rest: one Retina still for each stop in site.js
blender -b -P scene.py -- hero  /tmp/hs /tmp/shapes.npz --scale 182 --samples 72 --frames 0,17,30,41,51,60,95
blender -b -P scene.py -- hero  /tmp/ms /tmp/shapes.npz --scale 170 --samples 64 --portrait --frames 1,17,31,41,51,61,95
blender -b -P scene.py -- swarm /tmp/ws /tmp/shapes.npz --scale 200 --samples 64 --frames 0,47

encode() { uv run --with pillow python encode.py "$@"; }
encode /tmp/h ../public/hero 1920 56;   encode /tmp/hs ../public/hero 3200 80 still-
encode /tmp/m ../public/hero-m 860 58;  encode /tmp/ms ../public/hero-m 1462 70 still-
encode /tmp/w ../public/swarm 1920 52;  encode /tmp/ws ../public/swarm 3200 62 still-
```

Judge a render at 100% on a Retina screen, never from a thumbnail.

`--rubber` in `site.css` is the lit colour of the floor in the renders. Change one and the other has to follow.

## Deploy

Production is https://cloud.fluidzero.ai (the site) and https://platform.fluidzero.ai (the docs), both from Vercel project `fluidbox-cloud-site`. The older platform site is still in project `fluidbox-cloud-dashboard`; moving the domain back restores it.

Sign-ups are files in the private Blob store `fluidbox-waitlist`, one for each address. Nothing sends invitations yet.

The labels on the boxes come from `public/labels/`, written by `scene.py --no-render --notes FILE`. Render and notes have to come from the same scene. After a new render, raise `PICTURES` in `site.js` and every `?v=`; a test checks that they agree.

```bash
vercel deploy --target=preview   # look at it first
vercel deploy --prod             # goes live at once
```
