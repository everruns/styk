# Intro video

The video at the top of the repository README, made with
[Remotion](https://www.remotion.dev). The scenes are in `src/Intro.tsx`; the
two Watch screenshots in `public/` are of a local board (`just dev`) seeded
with demo agents. The soundtrack is synthesized from scratch by
`scripts/compose.py` (Python with numpy), its cues timed to the scenes.

```
npm install
npm run studio    # preview and edit
npm run render    # soundtrack, then out/intro.mp4 and out/intro.gif
```

Copy `out/intro.mp4` and `out/intro.gif` to `media/` to update the README.
Remotion is free for individuals, non-profits and small teams; check its
[license](https://www.remotion.dev/license) before reusing this elsewhere.
