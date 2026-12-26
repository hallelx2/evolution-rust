# ui

React + Vite + Tailwind Overseer UI. Build static assets with:

```bash
npm ci
npm run build
```

`crates/server` embeds `ui/dist` via `rust-embed` and serves the SPA from the
single release binary. Node is required only to rebuild the UI, not at deploy
time.
