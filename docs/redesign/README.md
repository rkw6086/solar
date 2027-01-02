# UI redesign

Quiet is the default theme. Paper, Console, and the Galaxy palette families are selectable in Settings, each with dark, light, and system modes.

- [Current UI audit](audit.md)
- [Design options](options/README.md)
- [Group chat removal plan](group-chats-plan.md)
- `before/` — current UI with demo data
- `after/` — redesigned UI with demo data

Screenshots use demo Orbits (Polaris, Halo, Vega). No personal data.

Theme families are defined in `src/theme/families.json`. Each variant stores background, foreground, accent, and a darker/lighter details hint. Surfaces, borders, and muted text are derived from those tokens. A gradient background runs top to bottom; a gradient accent runs left to right, used as a subtle wash.
