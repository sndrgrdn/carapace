# Layouts

- **Dwindle** decides where a new window goes. It is the one workspace layout.
- A **layout mode** decides how one container shows its windows: `tiles` side
  by side, or an `accordion`. One per container, from `layout`.

## Dwindle

A new window splits the focused tile along its longer side. Close
it and the space goes back.

![Dwindle step 1](assets/figures/dwindle-1.svg)
![Dwindle step 2](assets/figures/dwindle-2.svg)
![Dwindle step 3](assets/figures/dwindle-3.svg)
![Dwindle step 4](assets/figures/dwindle-4.svg)

*Four windows open, one after the other. `tiles` is another name for it.*

```toml
default-layout = 'tiles'
```

`default-layout = 'dwindle'` means the same.

## Tiles and accordion

The two layout modes. Tiles share the container. An accordion gives it to the
focused window, with the others peeking out by up to `padding` points on each side.
Peeks shrink in narrow containers to leave usable content and respect recorded
window minima. Focus a neighbour and it comes to the front.

![Tiles mode](assets/figures/tiles.svg)
![Horizontal accordion](assets/figures/accordion-h.svg)
![Vertical accordion](assets/figures/accordion-v.svg)

*The same three windows as tiles, as an accordion, and as a vertical one.*

A container also has an axis: `horizontal`, `vertical`, or `auto`, the longer
side of its rectangle. `layout vertical` turns it.

## Switching

| Command | Changes | Of |
|---|---|---|
| `layout tiles\|accordion` | the mode | the focused window's container. |
| `layout horizontal\|vertical\|auto` | the axis | the same container. |
| `layout floating\|tiling` | tiled or not | the focused window. |
| `flatten-workspace-tree` | everything, back to the config | the workspace. |

Given several names, `layout` applies the one after the current, so
`layout tiles accordion` toggles. The keys, defaults and edge cases are in
[Configuration](configuration.md) and [Commands](commands.md).
