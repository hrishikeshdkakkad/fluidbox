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
blender -b -P scene.py -- hero /tmp/hero /tmp/shapes.npz --scale 91 --samples 28
blender -b -P scene.py -- hero /tmp/hero-m /tmp/shapes.npz --portrait --frames 1,3,5   # every odd frame to 95
blender -b -P scene.py -- swarm /tmp/swarm /tmp/shapes.npz --samples 28
uv run --with pillow python encode.py /tmp/hero ../public/hero 1600 80
uv run --with pillow python encode.py /tmp/hero-m ../public/hero-m 860 80
uv run --with pillow python encode.py /tmp/swarm ../public/swarm 1440 64
```

`--rubber` in `site.css` is the lit colour of the floor in the renders. Change one and the other has to follow.

## Deploy

Production is https://cloud.fluidzero.ai (the site) and https://platform.fluidzero.ai (the docs), both from Vercel project `fluidbox-cloud-site`. The older platform site is still in project `fluidbox-cloud-dashboard`; moving the domain back restores it.

Sign-ups are files in the private Blob store `fluidbox-waitlist`, one for each address. Nothing sends invitations yet.

The labels on the boxes come from `public/labels/`, written by `scene.py --no-render --notes FILE`. Render and notes have to come from the same scene. After a new render, raise `PICTURES` in `site.js` and every `?v=`; a test checks that they agree.

```bash
vercel deploy --target=preview   # look at it first
vercel deploy --prod             # goes live at once
```
