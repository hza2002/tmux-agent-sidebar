# tmux-agent-sidebar website

Documentation site for [tmux-agent-sidebar](https://github.com/hza2002/tmux-agent-sidebar), built with [Astro Starlight](https://starlight.astro.build/).

## Local development

Use the Node.js version pinned in `.node-version`. Run these commands from `website/`.

```sh
npm ci
npm run dev
```

Open <http://localhost:4321/tmux-agent-sidebar/> to view.

## Build

```sh
npm run build     # generates dist/
npm run preview   # serves built site locally
```

Deployed to [GitHub Pages](https://hza2002.github.io/tmux-agent-sidebar/) by `.github/workflows/deploy-website.yml` on every push to `main` that touches `website/**` or the workflow file itself.
