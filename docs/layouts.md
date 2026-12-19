# Layouts

Gary WM separates where new windows land from how each container displays its windows:

- **Dwindle** places each newly opened window by splitting the focused tile along its longer side.
- **Layout modes** control how a container displays its children: `tiles` (side by side) or `accordion` (stacked with peeking edges).

## Dwindle placement

Each new window splits the focused tile along its longer side. Closing a window returns its space to its sibling.

![Dwindle step 1](assets/figures/dwindle-1.svg)
![Dwindle step 2](assets/figures/dwindle-2.svg)
![Dwindle step 3](assets/figures/dwindle-3.svg)
![Dwindle step 4](assets/figures/dwindle-4.svg)

*Four windows opening one after another in dwindle order.*

```toml
default-layout = 'tiles'
```

`default-layout = 'dwindle'` is an alias for `'tiles'`.

## Tiles and accordion

Every container uses either `tiles` or `accordion`:

- **Tiles** divide the container's space among all children without overlap.
- **Accordion** gives the container to the focused window while neighboring windows peek out by up to `[accordion] padding` points on each side. Peeks shrink automatically in narrow containers to preserve usable content and honor learned minimum window sizes. Focusing a neighbor brings it to the front.

![Tiles mode](assets/figures/tiles.svg)
![Horizontal accordion](assets/figures/accordion-h.svg)
![Vertical accordion](assets/figures/accordion-v.svg)

*Three windows shown as tiles, as a horizontal accordion, and as a vertical accordion.*

Each container also has an axis: `horizontal`, `vertical`, or `auto` (follows the container's longer side). Run `layout vertical` or `layout horizontal` to flip one container's axis, or `rotate` (`rotate` / `rotate ccw`) to rotate the entire workspace layout by 90 degrees without collapsing nested splits.

## Switching layouts

| Command | Changes | Scope |
|---|---|---|
| `layout tiles\|accordion` | Container mode | Focused window's container |
| `layout horizontal\|vertical\|auto` | Container axis | Focused window's container |
| `layout floating\|tiling` | Tiling state | Focused window |
| `rotate [cw\|ccw]` | Rotates every container 90 degrees clockwise or counter-clockwise | Entire workspace |
| `flatten-workspace-tree` | Resets tree to configured defaults | Entire workspace |

Passing multiple mode names to `layout` cycles to the mode after the current one. For example, `layout tiles accordion` toggles between tiles and accordion, and `layout floating tiling` toggles floating.

See [Configuration](configuration.md) and [Commands](commands.md) for all layout keys and flags.
